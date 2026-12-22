//! PG17 integration tests for:
//! - Group voice relay coordination, root-message `metadata.voice` detection, addressed-turn
//!   fallback (`fallback:<runId>`), transactional `@mention` next-round lookahead creation,
//!   and REAL production HTTP `HttpGroupVoiceSettlementNotifier` callback (`P0-5`);
//! - Single-chat `HttpVoiceReplyReadyNotifier` callback on `user_turn` (`P0-3`);
//! - `voice_digest_silent` isolation via `apply_voice_digest_isolation`, independent lease scope,
//!   and zero user reply callback (`P1-2`) (`Spec 009`, Task 3.1 / `FP-069` + `FP-070`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{GroupMode, JobQueueName, JobStatus, VoiceSessionStatus};
use botseat_core::group::WakePolicy;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{JobRecord, VoiceSession};
use botseat_db::{PgPoolFactory, Spec005ChatRepo, Spec005GroupRepo, VoiceRepo, run_migrations};
use botseat_worker::runtime::JobHandler;
use botseat_worker::spec005::executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
use botseat_worker::spec005::relay::BotWakeQueueHandler;
use botseat_worker::voice::{
    HttpGroupVoiceSettlementNotifier, HttpVoiceReplyReadyNotifier,
    resolve_group_voice_round_context,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::Row;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

async fn setup_pool() -> sqlx::PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url)
        .await
        .expect("connect ephemeral PG17");
    run_migrations(&pool).await.expect("run migrations");
    pool
}

struct MockGroupVoiceExecutor {
    bot_a: Uuid,
    seen_payloads: Mutex<Vec<Value>>,
}

#[async_trait]
impl BotRunExecutor for MockGroupVoiceExecutor {
    async fn execute_bot_turn(
        &self,
        req: BotTurnRequest,
    ) -> Result<BotTurnOutcome, botseat_db::DbError> {
        self.seen_payloads.lock().await.push(req.payload.clone());
        if req.origin == "voice_digest_silent" {
            return Ok(BotTurnOutcome {
                result_summary: Some(json!({ "lastAgentMessage": "静默消化完成" })),
                partial: false,
            });
        }
        if req.origin == "user" {
            return Ok(BotTurnOutcome {
                result_summary: Some(json!({ "lastAgentMessage": "单聊语音真实HTTP回调回复。" })),
                partial: false,
            });
        }
        if req.bot_id == self.bot_a {
            // Bot A omits SendToUser intentionally -> tests addressed-turn fallback `fallback:<runId>`
            // AND mentions `@小红` -> triggers transactional lookahead relay round for Bot B!
            Ok(BotTurnOutcome {
                result_summary: Some(
                    json!({ "lastAgentMessage": "我的方案已经讲完，@小红 请补充你的想法。" }),
                ),
                partial: false,
            })
        } else {
            Ok(BotTurnOutcome {
                result_summary: Some(json!("好的，我同意这个方案。")),
                partial: false,
            })
        }
    }

    async fn execute_subagent_turn(
        &self,
        _req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, botseat_db::DbError> {
        Ok(BotTurnOutcome {
            result_summary: None,
            partial: false,
        })
    }

    async fn execute_routine_turn(
        &self,
        _req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, botseat_db::DbError> {
        Ok(BotTurnOutcome {
            result_summary: None,
            partial: false,
        })
    }

    async fn execute_curation_turn(
        &self,
        _req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, botseat_db::DbError> {
        Ok(BotTurnOutcome {
            result_summary: None,
            partial: false,
        })
    }
}

#[tokio::test]
async fn group_voice_relay_addressed_fallback_and_lookahead_next_round() {
    let pool = setup_pool().await;
    let owner_id = format!("owner-{}", new_uuid_v7());
    sqlx::query("INSERT INTO users (id, username) VALUES ($1, $2)")
        .bind(&owner_id)
        .bind(&owner_id)
        .execute(&pool)
        .await
        .unwrap();
    let bot_a_id = new_uuid_v7();
    let bot_b_id = new_uuid_v7();
    for (bid, name) in [(bot_a_id, "小明"), (bot_b_id, "小红")] {
        sqlx::query(
            "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, $2, $3, 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
        )
        .bind(bid)
        .bind(&owner_id)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }

    let group_repo = Spec005GroupRepo::new(pool.clone());
    let (channel, _) = group_repo
        .create_group_channel(
            &owner_id,
            "语音讨论组",
            None,
            GroupMode::Relay,
            &[bot_a_id, bot_b_id],
            None,
            WakePolicy::AllTurns,
        )
        .await
        .expect("create group channel");

    let session_id = new_uuid_v7();
    let voice_repo = VoiceRepo::new(pool.clone());
    let now = Utc::now();
    voice_repo
        .create_session(&VoiceSession {
            id: session_id,
            owner_user_id: owner_id.clone(),
            channel_id: channel.id,
            bot_id: Some(bot_a_id),
            participant_bot_ids: json!([bot_a_id, bot_b_id]),
            mode: "group".to_owned(),
            provider_id: "volcengine".to_owned(),
            provider_metadata: json!({}),
            status: VoiceSessionStatus::Active,
            started_at: Some(now),
            ended_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Start a live HTTP callback receiver mimicking `botseat-server` internal voice endpoints
    let settled_calls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reply_calls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let sc = Arc::clone(&settled_calls);
    let rc = Arc::clone(&reply_calls);
    let cb_app = Router::new()
        .route(
            "/api/internal/voice/group-delivery-settled",
            post(move |Json(body): Json<Value>| {
                let sc = Arc::clone(&sc);
                async move {
                    sc.lock().await.push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        )
        .route(
            "/api/internal/voice/reply-ready",
            post(move |Json(body): Json<Value>| {
                let rc = Arc::clone(&rc);
                async move {
                    rc.lock().await.push(body);
                    Json(json!({ "ok": true, "spoken": true }))
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, cb_app).await;
    });
    let server_url = format!("http://{addr}");

    // User voice message with `metadata.voice`
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let user_msg = chat_repo
        .send_user_message_atomic(
            channel.id,
            "小明先说说",
            Some(&format!("voice:{session_id}:turn-1")),
            None,
            Some(json!({
                "voice": {
                    "sessionId": session_id,
                    "turnId": "turn-1",
                    "durationMs": 1200,
                    "provider": "volcengine"
                }
            })),
        )
        .await
        .unwrap();

    let (round1, _) = group_repo
        .create_round_with_deliveries(
            channel.id,
            user_msg.message.id,
            Some(user_msg.message.id),
            None,
            &[bot_a_id],
        )
        .await
        .unwrap();

    let exec = Arc::new(MockGroupVoiceExecutor {
        bot_a: bot_a_id,
        seen_payloads: Mutex::new(Vec::new()),
    });
    let handler = BotWakeQueueHandler::new(
        pool.clone(),
        "worker-voice-1".to_owned(),
        Some(exec.clone()),
    )
    .with_voice_settlement_notifier(Arc::new(HttpGroupVoiceSettlementNotifier::new(
        server_url.clone(),
        Some("ctrl-tok".to_owned()),
    )))
    .with_voice_reply_notifier(Arc::new(HttpVoiceReplyReadyNotifier::new(
        server_url,
        Some("ctrl-tok".to_owned()),
    )));

    let done = handler.process_channel_round(round1.id).await.unwrap();
    assert_eq!(done, 1);

    // 1. Verify voice_speech=true & enableSlowToolNarration=false injected into turn payload
    {
        let payloads = exec.seen_payloads.lock().await;
        assert_eq!(payloads[0]["voiceSpeech"], true);
        assert_eq!(payloads[0]["enableSlowToolNarration"], false);
    }

    // 2. Verify REAL HTTP `HttpGroupVoiceSettlementNotifier` posted `fallback:<runId>` to Server!
    {
        let settled = settled_calls.lock().await;
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0]["sessionId"], session_id.to_string());
        assert!(
            settled[0]["callId"]
                .as_str()
                .unwrap()
                .starts_with("fallback:")
        );
        assert_eq!(settled[0]["speakerBotId"], bot_a_id.to_string());
    }

    // 3. Verify transactional lookahead relay round (`round1.round_index + 1`) was created for Bot B
    //    AND is ALSO recognized as a voice round via `root_message_id`!
    let next_round_row = sqlx::query(
        "SELECT id, round_index, root_message_id FROM channel_rounds WHERE channel_id = $1 AND round_index = $2",
    )
    .bind(channel.id)
    .bind(round1.round_index + 1)
    .fetch_one(&pool)
    .await
    .expect("lookahead relay next round must exist");
    let round2_id: Uuid = next_round_row.try_get("id").unwrap();
    let root_id: Option<Uuid> = next_round_row.try_get("root_message_id").unwrap();
    assert_eq!(root_id, Some(user_msg.message.id));

    let vctx2 = resolve_group_voice_round_context(&pool, round2_id)
        .await
        .unwrap()
        .expect("relay child round MUST inherit voice context from root_message_id");
    assert_eq!(vctx2.session_id, session_id);
    assert_eq!(vctx2.responder_ids, vec![bot_b_id]);

    // 4. P0-3: Verify single-chat `user_turn` triggers REAL HTTP `HttpVoiceReplyReadyNotifier`!
    let _ = handler
        .process_direct_bot_turn(
            bot_a_id,
            channel.id,
            Some(user_msg.message.id),
            json!({
                "kind": "user_turn",
                "botId": bot_a_id,
                "channelId": channel.id,
                "voiceSessionId": session_id,
                "voiceTurnId": "turn-dm-1"
            }),
        )
        .await
        .unwrap();
    {
        let replies = reply_calls.lock().await;
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["sessionId"], session_id.to_string());
        assert_eq!(replies[0]["turnId"], "turn-dm-1");
        assert_eq!(replies[0]["text"], "单聊语音真实HTTP回调回复。");
    }

    // 5. P1-2: Verify `voice_digest_silent` calls `apply_voice_digest_isolation`, strips
    //    `SendToUser`/`host_screen`, uses an isolated lease scope, and NEVER fires reply-ready!
    let digest_job = JobRecord {
        id: new_uuid_v7(),
        queue_name: JobQueueName::BotWake,
        dedupe_key: Some(format!("voice-digest-test:{}", new_uuid_v7())),
        status: JobStatus::Running,
        priority: 1,
        payload: json!({
            "kind": "voice_digest_silent",
            "botId": bot_a_id,
            "channelId": channel.id,
            "sessionId": session_id,
            "candidateTools": ["SendToUser", "host_screen", "memory_write", "memory_search"]
        }),
        run_at: now,
        attempts: 1,
        max_attempts: 3,
        lease_token: Some(new_uuid_v7()),
        locked_by: Some("worker-voice-1".to_owned()),
        lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    handler.handle(&digest_job).await.unwrap();

    // Still strictly 1 reply-ready call (silent digest NEVER speaks or sends user messages)
    assert_eq!(reply_calls.lock().await.len(), 1);
    let last_payload = exec.seen_payloads.lock().await.last().cloned().unwrap();
    assert_eq!(last_payload["requestSource"], "voice-digest-silent");
    assert_eq!(last_payload["isDeliveryOwed"], false);
    assert_eq!(last_payload["disableHostScreen"], true);
    assert_eq!(
        last_payload["allowedTools"],
        json!(["memory_write", "memory_search"])
    );
}
