//! Spec 010.3 PG17 integration test (`botseat-worker`):
//! End-to-end native IMAP `poll_new_mail` -> `Spec010BackgroundCoordinator` ->
//! `PluginEventPoller` (`type = "email"` trigger + DMARC `requireAuthPass` + dedup + JSON cursor) ->
//! `AutomationQueueHandler` -> `BotRunExecutor::execute_routine_turn` waking the Bot with `<email_received>`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, JobQueueName, PasswordAlgo, PluginConnectionStatus,
    RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, Routine, RoutineRevision, User};
use botseat_db::{
    AutomationRepo, BotRepo, DbError, IdentityRepo, JobQueueRepo, PgPoolFactory, Spec010PluginRepo,
    run_migrations, validate_test_database_url,
};
use botseat_worker::JobHandler;
use botseat_worker::plugins::Spec010BackgroundCoordinator;
use botseat_worker::spec005::routines::AutomationQueueHandler;
use botseat_worker::spec005::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec0103-worker-secret-32-bytes!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_w103_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

#[derive(Debug)]
struct MockInboxState {
    uid_validity: u32,
    next_uid: u32,
    messages: Vec<(u32, Vec<u8>)>,
}

impl MockInboxState {
    fn push(&mut self, raw: Vec<u8>) -> u32 {
        let uid = self.next_uid;
        self.next_uid += 1;
        self.messages.push((uid, raw));
        uid
    }
}

async fn spawn_imap_inbox(st: Arc<Mutex<MockInboxState>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = Arc::clone(&st);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let _ = w.write_all(b"* OK Ready\r\n").await;
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    let mut p = trimmed.splitn(3, ' ');
                    let tag = p.next().unwrap_or("");
                    let cmd = p.next().unwrap_or("").to_ascii_uppercase();
                    let rest = p.next().unwrap_or("");
                    match cmd.as_str() {
                        "LOGIN" => {
                            let _ = w.write_all(format!("{tag} OK LOGIN\r\n").as_bytes()).await;
                        }
                        "STATUS" => {
                            let (cnt, uv, un) = {
                                let g = st.lock().unwrap();
                                (g.messages.len(), g.uid_validity, g.next_uid)
                            };
                            let _ = w
                                .write_all(
                                    format!(
                                        "* STATUS \"INBOX\" (MESSAGES {cnt} UIDNEXT {un} UIDVALIDITY {uv})\r\n{tag} OK STATUS\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                        }
                        "EXAMINE" | "SELECT" => {
                            let (cnt, uv, un) = {
                                let g = st.lock().unwrap();
                                (g.messages.len(), g.uid_validity, g.next_uid)
                            };
                            let _ = w
                                .write_all(
                                    format!(
                                        "* {cnt} EXISTS\r\n* OK [UIDVALIDITY {uv}]\r\n* OK [UIDNEXT {un}]\r\n{tag} OK EXAMINE\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                        }
                        "UID" => {
                            let set = rest.split_whitespace().nth(1).unwrap_or("1:*");
                            let start: u32 = set
                                .split(':')
                                .next()
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(1);
                            let msgs: Vec<(u32, Vec<u8>)> = st
                                .lock()
                                .unwrap()
                                .messages
                                .iter()
                                .filter(|(u, _)| *u >= start)
                                .cloned()
                                .collect();
                            for (i, (uid, raw)) in msgs.iter().enumerate() {
                                let hdr = format!(
                                    "* {} FETCH (UID {uid} INTERNALDATE \"24-Dec-2026 09:00:00 +0000\" BODY[HEADER.FIELDS (AUTHENTICATION-RESULTS AUTO-SUBMITTED LIST-ID MESSAGE-ID IN-REPLY-TO REFERENCES FROM TO CC REPLY-TO SUBJECT)] {{{}}}\r\n",
                                    i + 1,
                                    raw.len()
                                );
                                let _ = w.write_all(hdr.as_bytes()).await;
                                let _ = w.write_all(raw).await;
                                let _ = w.write_all(b")\r\n").await;
                            }
                            let _ = w
                                .write_all(format!("{tag} OK UID FETCH\r\n").as_bytes())
                                .await;
                        }
                        "LOGOUT" => {
                            let _ = w
                                .write_all(format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes())
                                .await;
                            break;
                        }
                        _ => {
                            let _ = w.write_all(format!("{tag} OK\r\n").as_bytes()).await;
                        }
                    }
                }
            });
        }
    });
    port
}

struct RecordingExecutor {
    seen: Arc<Mutex<Vec<RoutineTurnRequest>>>,
}

#[async_trait]
impl BotRunExecutor for RecordingExecutor {
    async fn execute_bot_turn(&self, _req: BotTurnRequest) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }

    async fn execute_subagent_turn(
        &self,
        _req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }

    async fn execute_routine_turn(
        &self,
        req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        self.seen.lock().unwrap().push(req);
        Ok(BotTurnOutcome {
            result_summary: Some(json!("Handled incoming mail")),
            ..BotTurnOutcome::default()
        })
    }

    async fn execute_curation_turn(
        &self,
        _req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }
}

fn rfc2047_q_encode(text: &str) -> String {
    let mut out = String::from("=?UTF-8?Q?");
    for b in text.as_bytes() {
        out.push_str(&format!("={b:02X}"));
    }
    out.push_str("?=");
    out
}

#[tokio::test]
async fn spec010_3_new_mail_poll_dedup_triggers_routine_and_wakes_bot() {
    let pool = isolated_pg_pool().await;
    let now = Utc::now();

    // Seed owner, bot, and email-triggered routine
    let owner_id = new_uuid_v7().to_string();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("mailowner".to_owned()),
            display_name: Some("Mail Owner".to_owned()),
            email: Some("mailowner@wake.test".to_owned()),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "InboxBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    let routine_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    let r_repo = AutomationRepo::new(pool.clone());
    r_repo
        .insert_routine(&Routine {
            id: routine_id,
            bot_id: Some(bot_id),
            channel_id: None,
            executor_bot_id: Some(bot_id),
            slug: "watch-owner-inbox".to_owned(),
            name: "Watch owner inbox".to_owned(),
            prompt: "Summarize incoming boss email and draft reply.".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "iana".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "email",
                "inbox": "bot@wake.test",
                "from": ["boss@wake.test"],
                "requireAuthPass": true
            }),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            enabled: true,
            current_revision: 1,
            next_run_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    r_repo
        .insert_routine_revision(&RoutineRevision {
            id: rev_id,
            routine_id,
            revision: 1,
            snapshot: json!({ "prompt": "Summarize incoming boss email and draft reply." }),
            created_at: now,
        })
        .await
        .unwrap();

    // Seed mock IMAP with 1 pre-existing historical mail (MUST NOT fire on baseline poll)
    let inbox = Arc::new(Mutex::new(MockInboxState {
        uid_validity: 777,
        next_uid: 1,
        messages: Vec::new(),
    }));
    inbox.lock().unwrap().push(
        b"Authentication-Results: mx.wake.test; dmarc=pass header.from=wake.test\r\nFrom: boss@wake.test\r\nTo: bot@wake.test\r\nSubject: Old mail\r\nMessage-ID: <old@wake.test>\r\n\r\n"
            .to_vec(),
    );
    let imap_port = spawn_imap_inbox(Arc::clone(&inbox)).await;

    // Seed Ready built-in email connection with encrypted EMAIL_PASSWORD
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_id = new_uuid_v7();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: conn_id,
            plugin_key: "email".to_owned(),
            account_label: "Wake Inbox".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner_id,
                "values": {
                    "EMAIL_ADDRESS": "bot@wake.test",
                    "IMAP_SERVER": format!("imap://127.0.0.1:{imap_port}"),
                    "SMTP_SERVER": "smtp://127.0.0.1:2525",
                    "OWNER_ADDRESSES": "boss@wake.test"
                }
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    plugin_repo
        .set_connection_secrets(conn_id, AUTH_SECRET, &json!({ "EMAIL_PASSWORD": "pw-1" }))
        .await
        .unwrap();

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-w103", AUTH_SECRET.to_vec());

    // 1. Baseline pass records cursor, triggers 0 routines
    let pass1 = coord.run_periodic_pass().await.unwrap();
    assert_eq!(pass1.event_connections_polled, 1);
    assert_eq!(pass1.event_routines_triggered, 0);
    let job_repo = JobQueueRepo::new(pool.clone());
    assert!(
        job_repo
            .claim_batch(&[JobQueueName::Automation], "worker-w103", 60, 10)
            .await
            .unwrap()
            .is_empty(),
        "baseline poll must not trigger routines for pre-existing emails"
    );

    // 1b. Immediate second pass on the same coordinator must respect manifest 60s interval_seconds
    let throttled = coord.run_periodic_pass().await.unwrap();
    assert_eq!(
        throttled.event_connections_polled, 0,
        "immediate re-poll should be throttled by 60s interval_seconds"
    );

    // 2. Push 3 new mails: self-sent (skip), spoofed DMARC fail (blocked by requireAuthPass),
    //    and real owner DMARC pass with RFC 2047 UTF-8 Chinese display name & subject (fire!)
    inbox.lock().unwrap().push(
        b"Authentication-Results: mx.wake.test; dmarc=pass header.from=wake.test\r\nFrom: bot@wake.test\r\nTo: bot@wake.test\r\nSubject: Self loop\r\nMessage-ID: <self@wake.test>\r\n\r\n"
            .to_vec(),
    );
    inbox.lock().unwrap().push(
        b"Authentication-Results: mx.wake.test; dmarc=fail header.from=wake.test\r\nFrom: boss@wake.test\r\nTo: bot@wake.test\r\nSubject: Spoofed boss\r\nMessage-ID: <spoof@wake.test>\r\n\r\n"
            .to_vec(),
    );
    let encoded_boss = rfc2047_q_encode("老板");
    let encoded_subj = rfc2047_q_encode("紧急审批：Real urgent task");
    let real_mail = format!(
        "Authentication-Results: mx.wake.test; dmarc=pass header.from=wake.test\r\nFrom: {encoded_boss} <boss@wake.test>\r\nTo: bot@wake.test\r\nSubject: {encoded_subj}\r\nMessage-ID: <real@wake.test>\r\n\r\n"
    );
    inbox.lock().unwrap().push(real_mail.into_bytes());

    // 3. Second pass (simulating 60s elapsed via unthrottled coordinator) -> enqueues exactly 1 routine job
    let coord_now =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-w103", AUTH_SECRET.to_vec())
            .with_event_poll_interval_enforced(false);
    let pass2 = coord_now.run_periodic_pass().await.unwrap();
    assert_eq!(pass2.event_connections_polled, 1);
    assert_eq!(pass2.event_routines_triggered, 1);

    let claimed = job_repo
        .claim_batch(&[JobQueueName::Automation], "worker-w103", 60, 10)
        .await
        .unwrap();
    assert_eq!(
        claimed.len(),
        1,
        "only the verified owner email should trigger a job"
    );
    let job = claimed.into_iter().next().unwrap();
    assert_eq!(job.payload["kind"], "plugin_event_routine");
    let prompt_block = job.payload["promptBlock"].as_str().unwrap();
    assert!(prompt_block.contains("<email_received>"));
    assert!(
        prompt_block.contains("老板"),
        "RFC 2047 Chinese From display name should be decoded: {prompt_block}"
    );
    assert!(
        prompt_block.contains("紧急审批：Real urgent task"),
        "RFC 2047 Chinese Subject should be decoded: {prompt_block}"
    );

    // 4. Execute through AutomationQueueHandler -> wakes BotRunExecutor
    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler = AutomationQueueHandler::new(
        pool.clone(),
        Some(Arc::new(RecordingExecutor {
            seen: Arc::clone(&seen),
        })),
    );
    handler.handle(&job).await.unwrap();
    {
        let turns = seen.lock().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].routine_id, routine_id);
        assert_eq!(turns[0].bot_id, Some(bot_id));
    }

    // 5. Third pass with no new mail is idempotent -> 0 new jobs
    let pass3 = coord_now.run_periodic_pass().await.unwrap();
    assert_eq!(pass3.event_routines_triggered, 0);
    assert!(
        job_repo
            .claim_batch(&[JobQueueName::Automation], "worker-w103", 60, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
#[ignore = "live Gmail new-mail routine wakeup test; requires LIVE_EMAIL_ADDRESS, LIVE_EMAIL_PASSWORD, LIVE_EMAIL_BASELINE_UIDNEXT"]
async fn spec010_3_live_gmail_new_mail_routine_wake_pg() {
    let email_address =
        std::env::var("LIVE_EMAIL_ADDRESS").expect("LIVE_EMAIL_ADDRESS must be set");
    let email_password =
        std::env::var("LIVE_EMAIL_PASSWORD").expect("LIVE_EMAIL_PASSWORD must be set");
    let baseline_uid_next: u32 = std::env::var("LIVE_EMAIL_BASELINE_UIDNEXT")
        .expect("LIVE_EMAIL_BASELINE_UIDNEXT must be set")
        .parse()
        .expect("valid u32 uidNext");
    let uid_validity = std::env::var("LIVE_EMAIL_UID_VALIDITY").unwrap_or_else(|_| "1".to_owned());

    let pool = isolated_pg_pool().await;
    let now = Utc::now();

    let owner_id = new_uuid_v7().to_string();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("liveowner".to_owned()),
            display_name: Some("Live Owner".to_owned()),
            email: Some(email_address.clone()),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "LiveInboxBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    let routine_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    let r_repo = AutomationRepo::new(pool.clone());
    r_repo
        .insert_routine(&Routine {
            id: routine_id,
            bot_id: Some(bot_id),
            channel_id: None,
            executor_bot_id: Some(bot_id),
            slug: "live-watch-gmail".to_owned(),
            name: "Live watch Gmail".to_owned(),
            prompt: "Handle incoming real email.".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "iana".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "email",
                "inbox": email_address,
                "requireAuthPass": false
            }),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            enabled: true,
            current_revision: 1,
            next_run_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    r_repo
        .insert_routine_revision(&RoutineRevision {
            id: rev_id,
            routine_id,
            revision: 1,
            snapshot: json!({ "prompt": "Handle incoming real email." }),
            created_at: now,
        })
        .await
        .unwrap();

    // Seed baseline cursor recorded right before the user sent the real inbound email
    let baseline_cursor = json!({
        "mailbox": format!("{email_address}|imap.gmail.com"),
        "uidValidity": uid_validity,
        "uidNext": baseline_uid_next
    })
    .to_string();

    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_id = new_uuid_v7();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: conn_id,
            plugin_key: "email".to_owned(),
            account_label: "Live Gmail Wake".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner_id,
                "event_cursor": baseline_cursor,
                "values": {
                    "EMAIL_ADDRESS": email_address,
                    "EMAIL_USERNAME": "auto",
                    "IMAP_SERVER": "auto",
                    "SMTP_SERVER": "auto",
                    "OWNER_ADDRESSES": "none"
                }
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    plugin_repo
        .set_connection_secrets(
            conn_id,
            AUTH_SECRET,
            &json!({ "EMAIL_PASSWORD": email_password }),
        )
        .await
        .unwrap();

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-live-103", AUTH_SECRET.to_vec())
            .with_event_poll_interval_enforced(false);

    // 1. Poll live Gmail -> capture newly arrived real email & trigger routine
    let pass1 = coord.run_periodic_pass().await.unwrap();
    assert_eq!(pass1.event_connections_polled, 1);
    assert!(
        pass1.event_routines_triggered >= 1,
        "expected >= 1 real incoming email to trigger routine, got 0 (baseline uidNext={baseline_uid_next})"
    );

    let job_repo = JobQueueRepo::new(pool.clone());
    let claimed = job_repo
        .claim_batch(&[JobQueueName::Automation], "worker-live-103", 60, 10)
        .await
        .unwrap();
    assert!(!claimed.is_empty());
    let job = claimed.into_iter().next().unwrap();
    let prompt_block = job.payload["promptBlock"].as_str().unwrap().to_owned();
    assert!(prompt_block.contains("<email_received>"));
    println!("[LIVE-WAKE] 1/4 Captured real email event & enqueued routine job:\n{prompt_block}");

    // 2. Wake BotRunExecutor through AutomationQueueHandler
    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler = AutomationQueueHandler::new(
        pool.clone(),
        Some(Arc::new(RecordingExecutor {
            seen: Arc::clone(&seen),
        })),
    );
    handler.handle(&job).await.unwrap();
    {
        let turns = seen.lock().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].routine_id, routine_id);
        assert_eq!(turns[0].bot_id, Some(bot_id));
    }
    println!(
        "[LIVE-WAKE] 2/4 AutomationQueueHandler woke BotRunExecutor (bot_id={bot_id}, routine_id={routine_id})"
    );

    // 3. Deduplication / idempotency: immediate next pass must trigger 0 routines
    let pass2 = coord.run_periodic_pass().await.unwrap();
    assert_eq!(pass2.event_routines_triggered, 0);
    println!("[LIVE-WAKE] 3/4 Re-poll deduplicated cleanly (event_routines_triggered=0)");

    // 4. Read the captured real thread (verifying decoded Subject/body & attachment if present)
    let expected_subject = std::env::var("LIVE_EMAIL_EXPECTED_SUBJECT").ok();
    let owner_addr =
        std::env::var("LIVE_EMAIL_OWNER_ADDRESS").unwrap_or_else(|_| "none".to_owned());
    let thread_id = prompt_block
        .split("thread_id ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("")
        .to_owned();
    if let Some(ref subj) = expected_subject {
        assert!(
            prompt_block.contains(subj),
            "expected decoded Subject '{subj}' in <email_received>, got:\n{prompt_block}"
        );
    }
    if !thread_id.is_empty() {
        let rt = botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool(
            "email",
            "ReadEmailThread",
            &json!({ "thread_id": thread_id }),
            &json!({
                "EMAIL_ADDRESS": email_address,
                "EMAIL_USERNAME": "auto",
                "IMAP_SERVER": "auto",
                "SMTP_SERVER": "auto",
                "OWNER_ADDRESSES": owner_addr
            }),
            &json!({ "EMAIL_PASSWORD": email_password }),
        )
        .await
        .expect("live ReadEmailThread failed");
        let rt_txt = rt["content"].as_str().unwrap_or("");
        if let Some(ref subj) = expected_subject {
            assert!(
                rt_txt.contains(subj),
                "thread missing subject '{subj}':\n{rt_txt}"
            );
        }
        println!(
            "[LIVE-WAKE] 4a/4 ReadEmailThread on real incoming mail ({thread_id}) succeeded (len={})",
            rt_txt.len()
        );
        if let Some(att_pos) = rt_txt.find("attachment_id ") {
            let att_after = &rt_txt[att_pos + "attachment_id ".len()..];
            let att_id = att_after
                .split(':')
                .take(3)
                .collect::<Vec<_>>()
                .join(":")
                .trim_end_matches(|c: char| {
                    !c.is_ascii_alphanumeric() && c != ':' && c != '-' && c != '_'
                })
                .to_owned();
            let ra = botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool(
                "email",
                "ReadEmailAttachment",
                &json!({ "attachment_id": att_id }),
                &json!({
                    "EMAIL_ADDRESS": email_address,
                    "EMAIL_USERNAME": "auto",
                    "IMAP_SERVER": "auto",
                    "SMTP_SERVER": "auto",
                    "OWNER_ADDRESSES": owner_addr
                }),
                &json!({ "EMAIL_PASSWORD": email_password }),
            )
            .await
            .expect("live ReadEmailAttachment failed");
            println!(
                "[LIVE-WAKE] 4b/4 ReadEmailAttachment ({att_id}) succeeded: {}",
                ra["content"]
                    .as_str()
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("")
            );
        }
    }

    // 4c. Optional: verify real aligned DKIM/DMARC OWNER_SENDER banner on a configured thread
    if let (Ok(auth_tid), Ok(auth_owner)) = (
        std::env::var("LIVE_EMAIL_AUTH_THREAD_ID"),
        std::env::var("LIVE_EMAIL_AUTH_OWNER"),
    ) {
        let rt_auth = botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool(
            "email",
            "ReadEmailThread",
            &json!({ "thread_id": auth_tid, "max_messages": 1, "body_max_chars": 200 }),
            &json!({
                "EMAIL_ADDRESS": email_address,
                "EMAIL_USERNAME": "auto",
                "IMAP_SERVER": "auto",
                "SMTP_SERVER": "auto",
                "OWNER_ADDRESSES": auth_owner
            }),
            &json!({ "EMAIL_PASSWORD": email_password }),
        )
        .await
        .expect("live ReadEmailThread auth check failed");
        let rt_auth_txt = rt_auth["content"].as_str().unwrap_or("");
        assert!(
            rt_auth_txt.contains("Sender: your owner, authenticated from their account address."),
            "expected OWNER_SENDER on {auth_tid}, got:\n{rt_auth_txt}"
        );
        println!("[LIVE-WAKE] 4c/4 Verified real OWNER_SENDER banner on {auth_tid}");
    }
}

#[tokio::test]
async fn spec010_3_dingtalk_workspace_dws_tool_exposed_without_computer_container() {
    use botseat_core::enums::PluginInstallationStatus;
    use botseat_core::models::PluginInstallation;
    use botseat_worker::plugins::{DbPluginToolBridge, PluginToolBridge};

    let pool = isolated_pg_pool().await;
    let now = Utc::now();
    let owner_id = new_uuid_v7().to_string();
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    );

    // Before installation, dingtalk-workspace namespace is NOT exposed
    let before = bridge.dynamic_plugin_namespaces("").await.unwrap();
    assert!(
        !before.iter().any(|ns| ns.name == "dingtalk-workspace"),
        "dingtalk-workspace should not be exposed before install"
    );

    // Install dingtalk-workspace plugin (zero connections, zero computer container)
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    plugin_repo
        .upsert_installation(&PluginInstallation {
            id: new_uuid_v7(),
            plugin_key: "dingtalk-workspace".to_owned(),
            version: "1.1.0".to_owned(),
            source_id: None,
            status: PluginInstallationStatus::Installed,
            manifest: json!({ "key": "dingtalk-workspace" }),
            install_path: "plugins/dingtalk-workspace".to_owned(),
            sha256: "test-sha".to_owned(),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // After installation, Tier 3 namespace `dingtalk-workspace` exposes `dingtalk-workspace:dws`
    // with `requires_sandbox = false` so Bots work with ZERO computer container.
    let after = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let dt_ns = after
        .iter()
        .find(|ns| ns.name == "dingtalk-workspace")
        .expect("dingtalk-workspace namespace must be exposed when installed");
    assert_eq!(dt_ns.status, "ready");
    assert_eq!(dt_ns.tools.len(), 1);
    let dws_tool = &dt_ns.tools[0];
    assert_eq!(dws_tool.name, "dingtalk-workspace:dws");
    assert!(!dws_tool.requires_sandbox);
    assert!(dws_tool.untrusted_output);
}
