//! PG17 integration test for `72 voice_sessions`, `73 voice_turns`, and
//! `03 system_settings(namespace = 'voice')` (`Spec 009`, Task 1.1).

use botseat_core::enums::VoiceSessionStatus;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{VoiceSession, VoiceTurn};
use botseat_db::{
    PgPoolFactory, VoiceRepo, decrypt_voice_secret, encrypt_voice_secret, run_migrations,
};
use chrono::{Duration, Utc};
use serde_json::json;

async fn setup_pool() -> sqlx::PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url)
        .await
        .expect("connect ephemeral PG17");
    run_migrations(&pool)
        .await
        .expect("run 83-table migrations");
    pool
}

#[tokio::test]
async fn voice_sessions_turns_concurrency_and_settings_roundtrip() {
    let pool = setup_pool().await;
    let repo = VoiceRepo::new(pool.clone());

    let channel_id = new_uuid_v7();
    let bot_id = new_uuid_v7();
    let owner_user_id = format!("owner-{}", new_uuid_v7());
    let owner_session_id = format!("sess-{}", new_uuid_v7());

    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'Voice DM', '{}'::jsonb, now(), now())",
    )
    .bind(channel_id)
    .execute(&pool)
    .await
    .expect("insert channel");

    let now = Utc::now();
    let future_exp = (now + Duration::minutes(30)).to_rfc3339();
    let past_exp = (now - Duration::minutes(5)).to_rfc3339();

    // Create 3 active non-expired sessions + 1 expired session
    let mut active_ids = Vec::new();
    for i in 0..4 {
        let sid = new_uuid_v7();
        let exp = if i < 3 { &future_exp } else { &past_exp };
        let s = VoiceSession {
            id: sid,
            owner_user_id: owner_user_id.clone(),
            channel_id,
            bot_id: Some(bot_id),
            participant_bot_ids: json!([bot_id]),
            mode: "classic".to_owned(),
            provider_id: "volcengine".to_owned(),
            provider_metadata: json!({
                "ownerSessionId": owner_session_id,
                "expiresAt": exp,
                "clientPlatform": "macos",
                "clientInstanceId": "mac-inst-12345678",
            }),
            status: VoiceSessionStatus::Created,
            started_at: None,
            ended_at: None,
            created_at: now,
            updated_at: now,
        };
        repo.create_session(&s).await.expect("create voice session");
        active_ids.push(sid);
    }

    // Expired session must NOT count toward the 3-session concurrency cap
    let count = repo
        .count_active_sessions(&owner_user_id, Some(&owner_session_id), now)
        .await
        .expect("count active sessions");
    assert_eq!(count, 3);

    // Transition session 0: created -> active -> ended
    let active = repo
        .update_session_status(active_ids[0], VoiceSessionStatus::Active, None)
        .await
        .expect("mark active")
        .expect("session exists");
    assert_eq!(active.status, VoiceSessionStatus::Active);
    assert!(active.started_at.is_some());

    // Create & idempotently update voice turn
    let turn_id = new_uuid_v7();
    let seq = repo.next_turn_sequence(active_ids[0]).await.expect("seq");
    assert_eq!(seq, 1);
    let turn = VoiceTurn {
        id: turn_id,
        session_id: active_ids[0],
        sequence: seq,
        generation: 1,
        speaker_bot_id: Some(bot_id),
        status: "listening".to_owned(),
        transcript_user: None,
        transcript_assistant: None,
        screen_control_meta: None,
        started_at: Some(now),
        completed_at: None,
        created_at: now,
    };
    repo.create_turn(&turn).await.expect("create turn");

    let updated_turn = repo
        .update_turn(
            turn_id,
            "completed",
            Some(2),
            Some(bot_id),
            Some("你好"),
            Some("你好，请问有什么需要帮忙？"),
            Some(&json!({ "steps": 1, "reasonCode": "done" })),
            true,
        )
        .await
        .expect("update turn")
        .expect("turn exists");
    assert_eq!(updated_turn.status, "completed");
    assert_eq!(updated_turn.generation, 2);
    assert!(updated_turn.completed_at.is_some());

    let turns = repo.list_turns(active_ids[0]).await.expect("list turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].transcript_user.as_deref(), Some("你好"));

    let ended = repo
        .update_session_status(
            active_ids[0],
            VoiceSessionStatus::Ended,
            Some("client_hangup"),
        )
        .await
        .expect("mark ended")
        .expect("session exists");
    assert_eq!(ended.status, VoiceSessionStatus::Ended);
    assert!(ended.ended_at.is_some());
    assert_eq!(ended.provider_metadata["closeReason"], "client_hangup");

    // Active count drops to 2
    let count_after = repo
        .count_active_sessions(&owner_user_id, Some(&owner_session_id), now)
        .await
        .expect("count after close");
    assert_eq!(count_after, 2);

    // `system_settings(namespace = 'voice')` encrypted key round-trip
    let auth_secret = b"test-voice-auth-secret-32-bytes!!!!";
    let enc = encrypt_voice_secret(auth_secret, "sk-voice-secret-key-9876").expect("encrypt");
    assert!(!enc.contains("sk-voice-secret-key-9876"));
    let dec = decrypt_voice_secret(auth_secret, &enc).expect("decrypt");
    assert_eq!(dec, "sk-voice-secret-key-9876");

    let ver1 = repo
        .save_voice_settings_raw(&json!({ "enabled": true, "volcengineKeyEnc": enc }))
        .await
        .expect("save settings v1");
    let ver2 = repo
        .save_voice_settings_raw(&json!({ "enabled": true, "realtimeMode": "auto" }))
        .await
        .expect("save settings v2");
    assert!(ver2 > ver1);
    let (loaded, ver) = repo
        .get_voice_settings_raw()
        .await
        .expect("load settings")
        .expect("settings exist");
    assert_eq!(ver, ver2);
    assert_eq!(loaded["realtimeMode"], "auto");
}
