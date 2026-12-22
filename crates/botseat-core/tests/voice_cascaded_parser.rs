//! Unit tests for `CascadedStreamParser`, `build_live_voice_seed_context`,
//! emergency stop / instant commands, and `ComputerStreamInferenceRequest` validation (`FP-070`).

use botseat_core::voice::{
    CascadedParseEvent, CascadedStreamParser, ComputerStreamInferenceRequest, InstantScreenCommand,
    InstantScreenKey, LIVE_VOICE_MAX_HISTORY_CHARS, LIVE_VOICE_MAX_HISTORY_TURNS,
    LIVE_VOICE_MAX_SYSTEM_CHARS, LiveVoiceSeedInput, LiveVoiceSeedMessage, ScrollDirection,
    StreamInferenceImage, StreamInferenceMessage, build_live_voice_seed_context,
    emergency_stop_debounce_ms, match_emergency_stop_phrase, parse_instant_screen_command,
};

#[test]
fn cascaded_parser_streams_char_by_char_with_fences_shorthand_and_fault_tolerance() {
    let input = concat!(
        "```\n",
        "SAY: 好的，我先打开设置。然后点击网络！\n",
        "ACT: {\"tool\":\"host_screen\",\"action\":\"click\",\"controlIdx\":3,\"controlVersion\":2}\n",
        "ACT: {\"action\":\"scroll\",\"direction\":\"down\",\"amount\":5}\n",
        "ACT: {invalid json line should not break turn\n",
        "ACT: {\"tool\":\"forbidden_shell\",\"cmd\":\"rm -rf /\"}\n",
        "普通口语也能直接播报。\n",
        "DONE\n",
        "```\n"
    );

    // Feed 1 char at a time to verify true incremental streaming dispatch
    let mut parser = CascadedStreamParser::default();
    let mut events = Vec::new();
    for ch in input.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        events.extend(parser.push_delta(s));
    }
    events.extend(parser.finish());

    assert!(parser.saw_done());
    assert_eq!(events.len(), 6);
    assert_eq!(
        events[0],
        CascadedParseEvent::Speak("好的，我先打开设置。".to_owned())
    );
    assert_eq!(
        events[1],
        CascadedParseEvent::Speak("然后点击网络！".to_owned())
    );
    match &events[2] {
        CascadedParseEvent::Action(act) => {
            assert_eq!(act.tool, "host_screen");
            assert_eq!(act.args["action"], "click");
            assert_eq!(act.args["controlIdx"], 3);
        }
        other => panic!("expected Action, got {other:?}"),
    }
    match &events[3] {
        CascadedParseEvent::Action(act) => {
            assert_eq!(act.tool, "host_screen");
            assert_eq!(act.args["action"], "scroll");
        }
        other => panic!("expected shorthand host_screen Action, got {other:?}"),
    }
    assert_eq!(
        events[4],
        CascadedParseEvent::Speak("普通口语也能直接播报。".to_owned())
    );
    assert_eq!(events[5], CascadedParseEvent::Done);
}

#[test]
fn seed_context_respects_hard_char_budgets_and_cleans_noise() {
    let mut recent = Vec::new();
    for i in 0..35 {
        recent.push(LiveVoiceSeedMessage {
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_owned(),
            text: format!(
                "Turn {i}: {} \n```rust\n{}\n```\ndata:image/png;base64,AAAA\n{{\"tool\":\"host_screen\",\"controlVersion\":1}}",
                "说明内容".repeat(40),
                "let x = 1;\n".repeat(30)
            ),
        });
    }
    // Consecutive same-role messages should merge
    recent.push(LiveVoiceSeedMessage {
        role: "user".to_owned(),
        text: "第二条连续用户消息".to_owned(),
    });
    recent.push(LiveVoiceSeedMessage {
        role: "user".to_owned(),
        text: "第三条连续用户消息".to_owned(),
    });

    let ctx = build_live_voice_seed_context(&LiveVoiceSeedInput {
        persona: "你是一个专业助手。".repeat(200),
        capabilities_summary: "支持搜索与日历。".repeat(80),
        memory_items: (0..25)
            .map(|i| format!("长期记忆条目 {i}：用户偏好简洁回答"))
            .collect(),
        rules: "保持礼貌。".repeat(120),
        recent_messages: recent,
        prefer_zh: true,
    });

    assert!(ctx.system_instruction.chars().count() <= LIVE_VOICE_MAX_SYSTEM_CHARS);
    assert!(ctx.turns.len() <= LIVE_VOICE_MAX_HISTORY_TURNS);
    let total_history: usize = ctx.turns.iter().map(|t| t.text.chars().count()).sum();
    assert!(total_history <= LIVE_VOICE_MAX_HISTORY_CHARS);
    assert!(
        ctx.turns
            .last()
            .unwrap()
            .text
            .contains("第三条连续用户消息")
    );
    assert!(
        ctx.turns
            .last()
            .unwrap()
            .text
            .contains("第二条连续用户消息")
    );
    // Noise cleaned
    for t in &ctx.turns {
        assert!(!t.text.contains("data:image/png;base64"));
        assert!(!t.text.contains("\"controlVersion\""));
    }
}

#[test]
fn emergency_stop_and_instant_commands_match_accurately() {
    assert!(match_emergency_stop_phrase("停"));
    assert!(match_emergency_stop_phrase("停一下！"));
    assert!(match_emergency_stop_phrase("别动"));
    assert!(match_emergency_stop_phrase("stop"));
    assert!(match_emergency_stop_phrase("Stop now."));
    // Long normal sentences must NOT false-trigger emergency stop
    assert!(!match_emergency_stop_phrase("帮我查一下附近哪里有停车场"));

    assert_eq!(emergency_stop_debounce_ms(true, true), 0);
    assert_eq!(emergency_stop_debounce_ms(false, true), 90);
    assert_eq!(emergency_stop_debounce_ms(false, false), 160);

    assert_eq!(
        parse_instant_screen_command("往上滑"),
        Some(InstantScreenCommand::Scroll {
            direction: ScrollDirection::Up,
            amount: 5
        })
    );
    assert_eq!(
        parse_instant_screen_command("scroll down"),
        Some(InstantScreenCommand::Scroll {
            direction: ScrollDirection::Down,
            amount: 5
        })
    );
    assert_eq!(
        parse_instant_screen_command("撤销"),
        Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Undo
        })
    );
    assert_eq!(
        parse_instant_screen_command("按回车"),
        Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Enter
        })
    );
    assert_eq!(
        parse_instant_screen_command("返回"),
        Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Back
        })
    );
    assert_eq!(parse_instant_screen_command("打开设置页面"), None);
}

#[test]
fn stream_infer_request_validation_enforces_limits() {
    let valid = ComputerStreamInferenceRequest {
        instructions: "Control screen".to_owned(),
        messages: vec![StreamInferenceMessage {
            role: "user".to_owned(),
            text: "Click OK".to_owned(),
            images: vec![StreamInferenceImage {
                mime_type: "image/jpeg".to_owned(),
                data_base64: "AAAA".to_owned(),
            }],
        }],
        model: None,
        reasoning: None,
        max_tokens: Some(512),
        timeout_ms: Some(10_000),
    };
    assert!(valid.validate().is_ok());

    // Reject > 2 images
    let mut too_many_imgs = valid.clone();
    too_many_imgs.messages[0].images = vec![
        StreamInferenceImage {
            mime_type: "image/jpeg".to_owned(),
            data_base64: "AA".to_owned(),
        };
        3
    ];
    assert!(too_many_imgs.validate().is_err());

    // Reject unsupported mime
    let mut bad_mime = valid.clone();
    bad_mime.messages[0].images[0].mime_type = "image/gif".to_owned();
    assert!(bad_mime.validate().is_err());

    // Reject out-of-range maxTokens
    let mut bad_tok = valid;
    bad_tok.max_tokens = Some(16);
    assert!(bad_tok.validate().is_err());
}
