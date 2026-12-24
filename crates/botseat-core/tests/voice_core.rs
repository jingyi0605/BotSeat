//! Unit tests for `botseat-core::voice` (18B frames, VAD, preroll, text, group routing, engine negotiation).

use botseat_core::voice::{
    EnergyVad, EnergyVadConfig, PcmPreroll, RealtimeVoiceMode, SileroVadConfig,
    SileroVadStateMachine, VOICE_FRAME_HEADER_BYTES, VOICE_FRAME_MAGIC, VOICE_MAX_FRAME_BYTES,
    VOICE_MAX_OPUS_PACKET_BYTES, VadEndReason, VadEvent, VoiceFeature, VoiceFrame, VoiceFrameError,
    VoiceFrameKind, VoiceParticipant, VoiceProviderKind, intersect_features, is_addressed_turn,
    is_meaningful_transcript, is_social_utterance, opening_language, pick_greeting,
    pick_opening_with_seed, resolve_coordinated_voice_responders,
    resolve_effective_realtime_engine, resolve_relay_responders, resolve_voice_for_tts_route,
    resolve_voice_responders, split_tts_sentences, strip_voice_mentions, summarize_for_speech,
    unspoken_remainder, voice_turn_client_id,
};
use uuid::Uuid;

#[test]
fn voice_frame_roundtrip_and_boundary_validation() {
    let frame = VoiceFrame {
        kind: VoiceFrameKind::Output,
        generation: 7,
        sequence: 42,
        timestamp_ms: 12_340,
        payload: vec![0xAA, 0xBB, 0xCC, 0xDD],
    };
    let encoded = frame.encode().expect("encode valid frame");
    assert_eq!(encoded.len(), VOICE_FRAME_HEADER_BYTES + 4);
    assert_eq!(
        u16::from_be_bytes([encoded[0], encoded[1]]),
        VOICE_FRAME_MAGIC
    );
    let decoded = VoiceFrame::decode(&encoded).expect("decode valid frame");
    assert_eq!(decoded, frame);

    // Reject bad magic
    let mut bad_magic = encoded.clone();
    bad_magic[0] = 0x00;
    assert!(matches!(
        VoiceFrame::decode(&bad_magic),
        Err(VoiceFrameError::InvalidMagic(_))
    ));

    // Reject bad version
    let mut bad_ver = encoded.clone();
    bad_ver[2] = 2;
    assert_eq!(
        VoiceFrame::decode(&bad_ver),
        Err(VoiceFrameError::UnsupportedVersion(2))
    );

    // Reject bad kind
    let mut bad_kind = encoded.clone();
    bad_kind[3] = 9;
    assert_eq!(
        VoiceFrame::decode(&bad_kind),
        Err(VoiceFrameError::InvalidKind(9))
    );

    // Reject empty payload
    let empty = VoiceFrame {
        kind: VoiceFrameKind::Input,
        generation: 0,
        sequence: 1,
        timestamp_ms: 0,
        payload: Vec::new(),
    };
    assert_eq!(
        empty.encode(),
        Err(VoiceFrameError::InvalidPayloadLength(0))
    );

    // Reject payload > 1275 bytes
    let oversized = VoiceFrame {
        kind: VoiceFrameKind::Input,
        generation: 0,
        sequence: 1,
        timestamp_ms: 0,
        payload: vec![1u8; VOICE_MAX_OPUS_PACKET_BYTES + 1],
    };
    assert_eq!(
        oversized.encode(),
        Err(VoiceFrameError::InvalidPayloadLength(
            VOICE_MAX_OPUS_PACKET_BYTES + 1
        ))
    );

    // Reject total frame > 1500 bytes
    let huge = vec![0u8; VOICE_MAX_FRAME_BYTES + 1];
    assert_eq!(
        VoiceFrame::decode(&huge),
        Err(VoiceFrameError::TooLarge(VOICE_MAX_FRAME_BYTES + 1))
    );
}

#[test]
fn energy_vad_onset_syllable_gap_silence_and_max_duration() {
    let mut vad = EnergyVad::new(EnergyVadConfig::default().with_end_silence_ms(650));

    // 200ms voiced (10 frames), then 100ms syllable gap (5 silent frames), then 100ms voiced (5 frames) -> triggers Started!
    for _ in 0..10 {
        assert_eq!(vad.process_rms(2000.0, 20), None);
    }
    for _ in 0..5 {
        assert_eq!(vad.process_rms(100.0, 20), None);
    }
    for i in 0..5 {
        let ev = vad.process_rms(2000.0, 20);
        if i < 4 {
            assert_eq!(ev, None);
        } else {
            assert_eq!(ev, Some(VadEvent::Started));
        }
    }
    assert!(vad.is_in_speech());

    // 640ms silence (32 frames) still speaking; 660ms (33rd frame) ends turn by Silence
    for _ in 0..32 {
        assert_eq!(vad.process_rms(100.0, 20), Some(VadEvent::Speech));
    }
    assert_eq!(
        vad.process_rms(100.0, 20),
        Some(VadEvent::Ended {
            reason: VadEndReason::Silence
        })
    );
    assert!(!vad.is_in_speech());

    // Gap > 100ms resets onset accumulation
    for _ in 0..10 {
        assert_eq!(vad.process_rms(2000.0, 20), None);
    }
    for _ in 0..6 {
        assert_eq!(vad.process_rms(100.0, 20), None);
    }
    for _ in 0..10 {
        assert_eq!(vad.process_rms(2000.0, 20), None);
    }
    assert!(!vad.is_in_speech());

    // 60s max turn limit
    let mut vad2 = EnergyVad::new(EnergyVadConfig::default());
    for _ in 0..15 {
        vad2.process_rms(2000.0, 20);
    }
    assert!(vad2.is_in_speech());
    let mut ended_reason = None;
    for _ in 0..3000 {
        if let Some(VadEvent::Ended { reason }) = vad2.process_rms(2000.0, 20) {
            ended_reason = Some(reason);
            break;
        }
    }
    assert_eq!(ended_reason, Some(VadEndReason::MaxDuration));
}

#[test]
fn silero_vad_windows_and_mid_turn_energy_fallback() {
    let mut silero = SileroVadStateMachine::new(SileroVadConfig::default());
    // 320 samples (20ms @ 16kHz) x 2 = 640 -> yields 1 window of 512, keeps 128 remainder
    let w1 = silero.push_samples_or_fallback(&[1000i16; 320]).unwrap();
    assert!(w1.is_empty());
    let w2 = silero.push_samples_or_fallback(&[1000i16; 320]).unwrap();
    assert_eq!(w2.len(), 1);

    // 3 consecutive windows >= 0.5 trigger Started
    assert_eq!(silero.process_probability(0.8), None);
    assert_eq!(silero.process_probability(0.7), None);
    assert_eq!(silero.process_probability(0.9), Some(VadEvent::Started));
    assert!(silero.is_in_speech());

    // Simulate runtime error mid-turn -> degrades cleanly to Energy VAD and finishes turn on silence
    silero.degrade_to_energy("inference_error");
    assert!(silero.is_permanently_degraded());
    assert_eq!(silero.fallback_reason(), Some("inference_error"));
    assert!(silero.is_in_speech());

    let mut ended = None;
    for _ in 0..40 {
        let events = silero
            .push_samples_or_fallback(&[0i16; 320])
            .expect_err("degraded state delegates directly to Energy VAD");
        for ev in events {
            if let VadEvent::Ended { reason } = ev {
                ended = Some(reason);
            }
        }
        if ended.is_some() {
            break;
        }
    }
    assert_eq!(ended, Some(VadEndReason::Silence));
}

#[test]
fn preroll_is_bounded_and_ordered() {
    let mut preroll = PcmPreroll::default_600ms();
    assert_eq!(preroll.max_frames(), 30);
    for i in 0..40i16 {
        preroll.push(&[i; 4]);
    }
    assert_eq!(preroll.len(), 30);
    let drained = preroll.drain_ordered();
    assert_eq!(drained.len(), 30);
    assert_eq!(drained[0][0], 10);
    assert_eq!(drained[29][0], 39);
    assert!(preroll.is_empty());
}

#[test]
fn text_utilities_cover_fillers_mentions_remainder_and_splitting() {
    assert!(!is_meaningful_transcript(""));
    assert!(!is_meaningful_transcript("嗯嗯"));
    assert!(!is_meaningful_transcript("uh... hmm"));
    assert!(is_meaningful_transcript("好"));
    assert!(is_meaningful_transcript("停"));
    assert!(is_meaningful_transcript("1"));
    assert!(is_meaningful_transcript("帮我查一下天气"));

    assert_eq!(
        strip_voice_mentions("@小助手 @Bob 你好，请帮我看下", &["小助手", "Bob"]),
        "你好，请帮我看下"
    );

    assert_eq!(
        unspoken_remainder("第一句。第二句。第三句。", "第一句。第二句。"),
        Some("第三句。".to_owned())
    );
    assert_eq!(unspoken_remainder("第一句。", "第一句。"), None);

    let long = "这是一段非常非常长的中文语音合成测试文本，".repeat(15);
    let chunks = split_tts_sentences(&long, 160);
    assert!(chunks.len() >= 2);
    for c in &chunks {
        assert!(c.chars().count() <= 160);
    }

    let summary = summarize_for_speech("```rust\nfn x(){}\n```\n完成构建，共修复 3 个问题。", 400);
    assert_eq!(summary, "完成构建，共修复 3 个问题。");

    let sid = Uuid::now_v7();
    assert_eq!(voice_turn_client_id(sid, "t1"), format!("voice:{sid}:t1"));
}

#[test]
fn group_routing_handles_collective_homophones_substring_and_relay_fallback() {
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    let c = Uuid::now_v7();
    let participants = vec![
        VoiceParticipant {
            bot_id: a,
            name: "小明".to_owned(),
            ordinal: 0,
        },
        VoiceParticipant {
            bot_id: b,
            name: "小".to_owned(),
            ordinal: 1,
        },
        VoiceParticipant {
            bot_id: c,
            name: "Alice".to_owned(),
            ordinal: 2,
        },
    ];

    // Collective Chinese & English
    assert_eq!(
        resolve_voice_responders("大家怎么看这个问题", &participants, a),
        vec![a, b, c]
    );
    assert_eq!(
        resolve_voice_responders("Hey everyone what do you think", &participants, a),
        vec![a, b, c]
    );

    // Homophone folding ("小名" -> "小明") + substring dedup (drops "小")
    assert_eq!(
        resolve_voice_responders("小名帮我看下接口", &participants, c),
        vec![a]
    );

    // ASCII word boundary
    assert_eq!(
        resolve_voice_responders("Alice please summarize", &participants, a),
        vec![c]
    );

    // Default fallback
    assert_eq!(
        resolve_voice_responders("今天天气不错", &participants, c),
        vec![c]
    );

    // Relay with explicit @mention
    assert_eq!(
        resolve_relay_responders("我觉得可以，@Alice 你来补充一下", a, &participants),
        vec![c]
    );

    // Sole-partner fallback when room has only 1 other participant and unmatched @xxx
    let pair = vec![participants[0].clone(), participants[2].clone()];
    assert_eq!(
        resolve_relay_responders("我讲完了，@同伴 接着说", a, &pair),
        vec![c]
    );

    assert!(is_addressed_turn(&[a], a, false));
    assert!(is_addressed_turn(&[a, c], c, true));
    assert!(!is_addressed_turn(&[a, c], b, true));
}

#[test]
fn realtime_engine_negotiation_and_feature_intersection_match_spec_matrix() {
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Auto,
            false,
            false,
            false,
            true,
            true,
            true
        ),
        ("gemini_live", true)
    );
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Auto,
            false,
            false,
            false,
            false,
            true,
            true
        ),
        ("cascaded", true)
    );
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Auto,
            false,
            false,
            true,
            true,
            true,
            true
        ),
        ("cascaded", true)
    );
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Live,
            false,
            false,
            true,
            true,
            true,
            true
        ),
        ("classic", false)
    );
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Classic,
            false,
            false,
            false,
            true,
            true,
            true
        ),
        ("classic", false)
    );
    // Enterprise and group NEVER enable live/cascaded screen control
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Auto,
            true,
            false,
            false,
            true,
            true,
            true
        ),
        ("classic", false)
    );
    assert_eq!(
        resolve_effective_realtime_engine(
            RealtimeVoiceMode::Auto,
            false,
            true,
            false,
            true,
            true,
            true
        ),
        ("classic", false)
    );

    let negotiated = intersect_features(
        Some(&[VoiceFeature::PauseOutput, VoiceFeature::ScreenControl]),
        &[
            VoiceFeature::SplitSpeech,
            VoiceFeature::PauseOutput,
            VoiceFeature::PushToTalk,
        ],
    );
    assert_eq!(negotiated, vec![VoiceFeature::PauseOutput]);
}

#[test]
fn voice_catalog_sanitization_coordinated_routing_and_greeting_work() {
    // Volcengine strips foreign voices (e.g., Gemini "Aoede")
    assert_eq!(
        resolve_voice_for_tts_route(
            Some("Aoede"),
            VoiceProviderKind::Volcengine,
            "zh_female_vv_uranus_bigtts"
        ),
        "zh_female_vv_uranus_bigtts"
    );
    assert_eq!(
        resolve_voice_for_tts_route(
            Some("zh_male_rap_mars_bigtts"),
            VoiceProviderKind::Volcengine,
            "zh_female_vv_uranus_bigtts"
        ),
        "zh_male_rap_mars_bigtts"
    );

    // Gemini validates allowlist
    assert_eq!(
        resolve_voice_for_tts_route(Some("Kore"), VoiceProviderKind::Gemini, "Aoede"),
        "Kore"
    );
    assert_eq!(
        resolve_voice_for_tts_route(
            Some("zh_female_vv_uranus_bigtts"),
            VoiceProviderKind::Gemini,
            "Aoede"
        ),
        "Aoede"
    );

    // Managed Kokoro validates allowlist
    assert_eq!(
        resolve_voice_for_tts_route(Some("zf_001"), VoiceProviderKind::Managed, "zm_001"),
        "zf_001"
    );
    assert_eq!(
        resolve_voice_for_tts_route(Some("Aoede"), VoiceProviderKind::Managed, "zm_001"),
        "zm_001"
    );

    // Coordinated group routing
    let chief = Uuid::now_v7();
    let dev = Uuid::now_v7();
    let qa = Uuid::now_v7();
    let participants = vec![
        VoiceParticipant {
            bot_id: chief,
            name: "主机".to_owned(),
            ordinal: 0,
        },
        VoiceParticipant {
            bot_id: dev,
            name: "研发".to_owned(),
            ordinal: 1,
        },
        VoiceParticipant {
            bot_id: qa,
            name: "测试".to_owned(),
            ordinal: 2,
        },
    ];
    // Unaddressed turn under chief_first routes to coordinator
    assert_eq!(
        resolve_coordinated_voice_responders(
            "请评估这个上线方案",
            &participants,
            Some(chief),
            "chief_first",
            dev
        ),
        vec![chief]
    );
    // Explicit mention overrides chief_first
    assert_eq!(
        resolve_coordinated_voice_responders(
            "研发来介绍一下改动",
            &participants,
            Some(chief),
            "chief_first",
            chief
        ),
        vec![dev]
    );
    // Collective phrase wakes everyone
    assert_eq!(
        resolve_coordinated_voice_responders(
            "大家分别汇报一下进度",
            &participants,
            Some(chief),
            "chief_first",
            chief
        ),
        vec![chief, dev, qa]
    );
    // all_turns wakes everyone even without mention
    assert_eq!(
        resolve_coordinated_voice_responders(
            "继续讨论",
            &participants,
            Some(chief),
            "all_turns",
            chief
        ),
        vec![chief, dev, qa]
    );

    // Greeting helper (multi-variant zh/en for DM & group)
    assert!(!pick_greeting(Some("zh-CN"), false).is_empty());
    assert!(!pick_greeting(Some("zh-CN"), true).is_empty());
    assert!(!pick_greeting(Some("en-US"), false).is_empty());
    assert!(!pick_greeting(Some("en-US"), true).is_empty());

    // Social utterance detection & non-repeating opening phrases
    assert!(is_social_utterance("你好"));
    assert!(is_social_utterance("谢谢你！"));
    assert!(is_social_utterance("Hello there!"));
    assert!(!is_social_utterance("帮我查一下今天构建报错"));
    assert!(!is_social_utterance("Please check the server logs"));

    assert_eq!(opening_language("帮我查一下日志"), "zh");
    assert_eq!(opening_language("Check the logs please"), "en");

    let first_zh_work = pick_opening_with_seed("帮我查一下日志", None, 0);
    let second_zh_work = pick_opening_with_seed("帮我查一下日志", Some(first_zh_work), 0);
    assert!(!first_zh_work.is_empty());
    assert_ne!(
        first_zh_work, second_zh_work,
        "opening phrase must avoid repeating previous phrase"
    );

    let first_en_social = pick_opening_with_seed("Hello!", None, 1);
    let second_en_social = pick_opening_with_seed("Hello!", Some(first_en_social), 1);
    assert!(!first_en_social.is_empty());
    assert_ne!(first_en_social, second_en_social);
}
