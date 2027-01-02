//! Real PG17 integration tests for Spec 022 Storage Management:
//! - `GET /api/storage/summary`
//! - `POST /api/storage/cleanup/bots`
//! - `POST /api/storage/cleanup/attachments`
//! - `POST /api/storage/cleanup/logs`

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::ids::new_uuid_v7;
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use uuid::Uuid;

async fn setup_bearer(app: &TestApp) -> String {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("storageuser".to_owned()),
            password: Some("StoragePass123!".to_owned()),
        },
    )
    .await
    .unwrap();
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "storageuser", "password": "StoragePass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    response_json(resp).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn json_req(method: Method, uri: &str, bearer: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get_req(uri: &str, bearer: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::empty())
        .unwrap()
}

async fn upload_asset(app: &TestApp, bearer: &str, bytes: &[u8], file_name: &str) -> String {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/assets",
            bearer,
            json!({
                "bytesBase64": encoded,
                "mimeType": "application/octet-stream",
                "fileName": file_name,
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    response_json(resp).await["sha256"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn create_bot(app: &TestApp, bearer: &str, name: &str) -> (Uuid, Uuid) {
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/bots",
            bearer,
            json!({ "name": name }),
        ))
        .await;
    assert!(
        resp.status() == StatusCode::CREATED || resp.status() == StatusCode::ACCEPTED,
        "unexpected create bot status: {}",
        resp.status()
    );
    let body = response_json(resp).await;
    let bot_id = Uuid::parse_str(
        body["bot"]["id"]
            .as_str()
            .or_else(|| body["id"].as_str())
            .unwrap(),
    )
    .unwrap();
    let channel_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM channels WHERE kind = 'bot_dm' AND metadata->>'botId' = $1 LIMIT 1",
    )
    .bind(bot_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    (bot_id, channel_id)
}

#[tokio::test]
async fn storage_summary_and_all_three_cleanups_work_end_to_end() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    // Seed disk directories to verify non-DB server component accounting.
    std::fs::create_dir_all(&app.state.config.plugin_media_root).unwrap();
    std::fs::write(
        app.state.config.plugin_media_root.join("wa-image.jpg"),
        vec![7u8; 4096],
    )
    .unwrap();
    std::fs::create_dir_all(&app.state.config.voice_models_dir).unwrap();
    std::fs::write(
        app.state.config.voice_models_dir.join("whisper.bin"),
        vec![1u8; 8192],
    )
    .unwrap();
    // Nested voice runtime dir must NOT be double-counted.
    std::fs::create_dir_all(&app.state.config.voice_runtime_dir).unwrap();
    std::fs::write(
        app.state.config.voice_runtime_dir.join("engine.bin"),
        vec![2u8; 2048],
    )
    .unwrap();
    std::fs::create_dir_all(&app.state.config.plugin_state_root).unwrap();
    std::fs::write(
        app.state.config.plugin_state_root.join("state.db"),
        vec![3u8; 1024],
    )
    .unwrap();
    std::fs::create_dir_all(&app.state.config.workspace_root).unwrap();
    std::fs::write(
        app.state.config.workspace_root.join("sandbox-file.txt"),
        vec![4u8; 3072],
    )
    .unwrap();
    std::fs::create_dir_all(app.state.config.asset_root.join(".tmp")).unwrap();
    let stale_tmp_path = app.state.config.asset_root.join(".tmp").join("stale.tmp");
    std::fs::write(&stale_tmp_path, vec![5u8; 512]).unwrap();
    // Backdate stale.tmp beyond the 10-minute grace window so cleanup reclaims it,
    // while keeping a fresh in-flight upload tmp file that MUST survive.
    let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&stale_tmp_path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    let fresh_tmp_path = app
        .state
        .config
        .asset_root
        .join(".tmp")
        .join("inflight.tmp");
    std::fs::write(&fresh_tmp_path, vec![6u8; 256]).unwrap();

    // Create two bots.
    let (bot1_id, ch1_id) = create_bot(&app, &bearer, "ResearchBot").await;
    let (bot2_id, ch2_id) = create_bot(&app, &bearer, "HelperBot").await;

    // Upload assets: chat attachment, orphan asset, pinned library asset, direct-upload asset
    // (also shared in chat), user avatar, bot avatar, channel avatar, and human receipt asset.
    let chat_sha = upload_asset(&app, &bearer, &vec![10u8; 2048], "chat-report.pdf").await;
    let orphan_sha = upload_asset(&app, &bearer, &vec![11u8; 1536], "orphan.bin").await;
    let pinned_sha = upload_asset(&app, &bearer, &vec![12u8; 1024], "pinned-doc.pdf").await;
    let avatar_sha = upload_asset(&app, &bearer, &vec![13u8; 512], "avatar.png").await;
    let bot_avatar_sha = upload_asset(&app, &bearer, &vec![14u8; 400], "bot-avatar.png").await;
    let chan_avatar_sha = upload_asset(&app, &bearer, &vec![15u8; 410], "chan-avatar.png").await;
    let receipt_sha = upload_asset(&app, &bearer, &vec![16u8; 420], "receipt.pdf").await;
    let direct_upload_sha = upload_asset(&app, &bearer, &vec![17u8; 430], "manual-doc.pdf").await;

    // Bind user avatar, bot avatar, channel avatar, pinned file, direct-upload file,
    // a trashed text note (MUST survive attachment cleanup), and an outcome human receipt.
    let owner_id: String = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET avatar_sha256 = $1 WHERE id = $2")
        .bind(&avatar_sha)
        .bind(&owner_id)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE bots SET preferences = jsonb_set(preferences, '{avatarAssetSha256}', to_jsonb($1::text)) WHERE id = $2")
        .bind(&bot_avatar_sha)
        .bind(bot1_id)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE channels SET avatar_path = $1 WHERE id = $2")
        .bind(&chan_avatar_sha)
        .bind(ch2_id)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query(
        r#"
        INSERT INTO library_entries (id, owner_id, kind, source_kind, origin, title, asset_sha256, file_name, mime_type, pinned)
        VALUES ($1, $2, 'file', 'direct_upload', 'user', 'Pinned Doc', $3, 'pinned-doc.pdf', 'application/pdf', true),
               ($4, $2, 'file', 'direct_upload', 'user', 'Manual Doc', $5, 'manual-doc.pdf', 'application/pdf', false)
        "#,
    )
    .bind(new_uuid_v7())
    .bind(&owner_id)
    .bind(&pinned_sha)
    .bind(new_uuid_v7())
    .bind(&direct_upload_sha)
    .execute(&app.pool)
    .await
    .unwrap();
    let trashed_note_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO library_entries (id, owner_id, kind, source_kind, origin, title, trashed_at)
        VALUES ($1, $2, 'note', 'manual_note', 'user', 'Trashed Note', now())
        "#,
    )
    .bind(trashed_note_id)
    .bind(&owner_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let active_outcome_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outcomes (id, owner_id, kind, status, title)
        VALUES ($1, $2, 'deliverable', 'in_progress', 'Active Outcome')
        "#,
    )
    .bind(active_outcome_id)
    .bind(&owner_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let contract_rev_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outcome_contract_revisions (id, outcome_id, revision, status, plan_mode, goal_statement)
        VALUES ($1, $2, 1, 'approved', 'standard', 'Deliver receipt')
        "#,
    )
    .bind(contract_rev_id)
    .bind(active_outcome_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let work_item_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outcome_work_items (id, outcome_id, contract_revision_id, ordinal, plan_key, executor_type, kind, title, status)
        VALUES ($1, $2, $3, 1, 'human-1', 'human', 'upload', 'Upload receipt', 'completed')
        "#,
    )
    .bind(work_item_id)
    .bind(active_outcome_id)
    .bind(contract_rev_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO outcome_human_receipts (id, work_item_id, outcome_id, sequence, submitted_by, asset_refs, status)
        VALUES ($1, $2, $3, 1, $4, $5, 'submitted')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(work_item_id)
    .bind(active_outcome_id)
    .bind(&owner_id)
    .bind(json!([format!("asset:{receipt_sha}")]))
    .execute(&app.pool)
    .await
    .unwrap();

    // Send a message with chat attachment, a shared direct-upload attachment, and an external
    // link attachment (lacking sha256/assetRef to verify no SQLx UnexpectedNullError).
    let send_resp = app
        .send(json_req(
            Method::POST,
            &format!("/api/channels/{ch1_id}/messages"),
            &bearer,
            json!({
                "content": "Please inspect this report",
                "metadata": {
                    "attachments": [
                        {
                            "sha256": chat_sha,
                            "fileName": "chat-report.pdf",
                            "mimeType": "application/pdf",
                            "byteSize": 2048
                        },
                        {
                            "sha256": direct_upload_sha,
                            "fileName": "manual-doc.pdf",
                            "mimeType": "application/pdf",
                            "byteSize": 430
                        },
                        {
                            "fileName": "external-link.url",
                            "url": "https://example.com"
                        }
                    ]
                }
            }),
        ))
        .await;
    assert!(
        send_resp.status() == StatusCode::CREATED || send_resp.status() == StatusCode::ACCEPTED,
        "unexpected send message status: {}",
        send_resp.status()
    );

    // Seed a finished run + memory fact for bot1, a hidden subagent/routine-session child bot
    // linked to bot1 via `subagents.child_bot_id` (whose runs MUST roll up into bot1 and MUST NOT
    // appear as a standalone bot row), and a memory fact for bot2.
    let run_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, channel_id, origin, status)
        VALUES ($1, $2, $3, 'channel', 'completed')
        "#,
    )
    .bind(run_id)
    .bind(bot1_id)
    .bind(ch1_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let child_bot_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode, preferences)
        VALUES ($1, $2, 'Routine Session Child Bot', 'active', 'completed', 'personal', 'active', 'default_shared', '{"hidden_from_sidebar": true}'::jsonb)
        "#,
    )
    .bind(child_bot_id)
    .bind(&owner_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO subagents (id, parent_bot_id, child_bot_id, parent_run_id, launch_call_id, subagent_type, prompt, status)
        VALUES ($1, $2, $3, $4, 'call-sub-1', 'executor', 'run scheduled scan', 'completed')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(bot1_id)
    .bind(child_bot_id)
    .bind(run_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let child_run_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, origin, status)
        VALUES ($1, $2, 'subagent', 'completed')
        "#,
    )
    .bind(child_run_id)
    .bind(child_bot_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO run_items (id, run_id, sequence, kind, status, payload)
        VALUES ($1, $2, 1, 'tool', 'completed', $3)
        "#,
    )
    .bind(new_uuid_v7())
    .bind(child_run_id)
    .bind(json!({ "output": "x".repeat(4096) }))
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO memory_facts (id, bot_id, owner_user_id, namespace, scope, tier, visibility_class, fact, fact_hash, logical_id, origin)
        VALUES ($1, $3, $2, 'default', 'agent', 'note', 'personal_private', 'User prefers concise summaries', 'hash1', 'log1', 'manual'),
               ($4, $5, $2, 'default', 'agent', 'note', 'personal_private', 'Helper remembers project name', 'hash2', 'log2', 'manual'),
               ($6, $7, $2, 'default', 'agent', 'note', 'personal_private', 'Child session learned scan checkpoint', 'hash3', 'log3', 'manual')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(&owner_id)
    .bind(bot1_id)
    .bind(new_uuid_v7())
    .bind(bot2_id)
    .bind(new_uuid_v7())
    .bind(child_bot_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // Seed historical log rows + active outcome.* evidence event + active job + running plugin invocation.
    sqlx::query(
        r#"
        INSERT INTO events (sequence, topic, entity_id, payload, created_at)
        VALUES (10001, 'test.old1', 'e1', '{}'::jsonb, now() - interval '20 days'),
               (10002, 'outcome.evidence', $1, '{}'::jsonb, now() - interval '15 days'),
               (10003, 'test.recent', 'e3', '{}'::jsonb, now())
        "#,
    )
    .bind(active_outcome_id.to_string())
    .execute(&app.pool)
    .await
    .unwrap();
    let active_job_id = new_uuid_v7();
    let finished_job_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO job_queue (id, queue_name, status, payload, updated_at)
        VALUES ($1, 'maintenance', 'queued', '{}'::jsonb, now() - interval '20 days'),
               ($2, 'maintenance', 'completed', '{}'::jsonb, now() - interval '20 days')
        "#,
    )
    .bind(active_job_id)
    .bind(finished_job_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO plugin_invocations (id, call_id, tool_name, status, created_at)
        VALUES ($1, 'call-running', 'demo.tool', 'running', now() - interval '20 days'),
               ($2, 'call-done', 'demo.tool', 'completed', now() - interval '20 days')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(new_uuid_v7())
    .execute(&app.pool)
    .await
    .unwrap();

    // 1. Verify GET /api/storage/summary.
    let resp = app.send(get_req("/api/storage/summary", &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let summary = response_json(resp).await;

    let categories = summary["categories"].as_array().unwrap();
    assert_eq!(categories.len(), 6);
    let cat_bytes = |id: &str| -> u64 {
        categories.iter().find(|c| c["id"] == id).unwrap()["bytes"]
            .as_u64()
            .unwrap()
    };
    // Verify PG database total equals exact sum of DB-backed categories (no double-counting).
    assert_eq!(
        cat_bytes("bot_data") + cat_bytes("logs") + cat_bytes("database_other"),
        summary["databaseTotalBytes"].as_u64().unwrap()
    );
    // Voice models (8192 + nested 2048 = 10240, deduplicated) + plugin_state (>= 1024 seeded).
    let models_cat = categories
        .iter()
        .find(|c| c["id"] == "models_and_plugins")
        .unwrap();
    let models_breakdown = models_cat["breakdown"].as_array().unwrap();
    let voice_bytes = models_breakdown
        .iter()
        .find(|b| b["key"] == "voice_models")
        .unwrap()["bytes"]
        .as_u64()
        .unwrap();
    let plugin_state_bytes = models_breakdown
        .iter()
        .find(|b| b["key"] == "plugin_state")
        .unwrap()["bytes"]
        .as_u64()
        .unwrap();
    assert_eq!(voice_bytes, 8192 + 2048);
    assert!(plugin_state_bytes >= 1024);
    assert_eq!(
        cat_bytes("models_and_plugins"),
        voice_bytes + plugin_state_bytes
    );
    assert_eq!(cat_bytes("sandbox_workspace"), 3072);
    assert_eq!(summary["attachmentsSummary"]["orphanAssetCount"], 1);
    assert_eq!(summary["attachmentsSummary"]["orphanAssetBytes"], 1536);
    assert_eq!(summary["attachmentsSummary"]["pluginMediaBytes"], 4096);
    assert_eq!(summary["attachmentsSummary"]["tempUploadBytes"], 512 + 256);

    let bots = summary["bots"].as_array().unwrap();
    // Hidden subagent / routine-session child bot MUST NOT appear as a standalone entry.
    assert!(
        bots.iter().all(|b| b["botId"] != child_bot_id.to_string()),
        "hidden child session bot must not be listed standalone"
    );
    let b1 = bots
        .iter()
        .find(|b| b["botId"] == bot1_id.to_string())
        .unwrap();
    assert_eq!(b1["messageCount"], 1);
    // Includes bot1's own run + the rolled-up child session run (>= 2) and child run_items payload (>= 4096 bytes).
    assert!(b1["runCount"].as_u64().unwrap() >= 2);
    assert!(b1["estimatedBytes"].as_u64().unwrap() >= 4096);
    assert_eq!(b1["memoryCount"], 2);
    assert_eq!(b1["attachmentCount"], 2);
    assert_eq!(b1["attachmentBytes"], 2048 + 430);

    // 2. Verify POST /api/storage/cleanup/attachments (orphans_only).
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/attachments",
            &bearer,
            json!({ "scope": "orphans_only" }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let orphan_clean = response_json(resp).await;
    assert_eq!(orphan_clean["deletedAssets"], 1);
    assert_eq!(orphan_clean["deletedTempFiles"], 1);
    assert!(!stale_tmp_path.exists());
    // Fresh in-flight upload temp file MUST survive the 10-minute grace window!
    assert!(fresh_tmp_path.exists());
    assert!(!app.state.assets.blob_path(&orphan_sha).exists());
    assert!(app.state.assets.blob_path(&chat_sha).exists());
    assert!(app.state.assets.blob_path(&pinned_sha).exists());
    assert!(app.state.assets.blob_path(&avatar_sha).exists());
    assert!(app.state.assets.blob_path(&bot_avatar_sha).exists());
    assert!(app.state.assets.blob_path(&chan_avatar_sha).exists());
    assert!(app.state.assets.blob_path(&receipt_sha).exists());
    assert!(app.state.assets.blob_path(&direct_upload_sha).exists());

    // 3. Verify POST /api/storage/cleanup/attachments (chat_attachments).
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/attachments",
            &bearer,
            json!({ "scope": "chat_attachments" }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let chat_clean = response_json(resp).await;
    assert_eq!(chat_clean["clearedMessageCount"], 1);
    assert_eq!(chat_clean["deletedAssets"], 1);
    assert_eq!(chat_clean["deletedPluginMediaFiles"], 1);
    assert!(!app.state.assets.blob_path(&chat_sha).exists());
    // Protected assets MUST remain untouched: pinned library, direct_upload library, avatars, receipt!
    assert!(app.state.assets.blob_path(&pinned_sha).exists());
    assert!(app.state.assets.blob_path(&direct_upload_sha).exists());
    assert!(app.state.assets.blob_path(&avatar_sha).exists());
    assert!(app.state.assets.blob_path(&bot_avatar_sha).exists());
    assert!(app.state.assets.blob_path(&chan_avatar_sha).exists());
    assert!(app.state.assets.blob_path(&receipt_sha).exists());
    // Trashed text note MUST NOT be deleted by attachment cleanup!
    let trashed_note_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM library_entries WHERE id = $1")
            .bind(trashed_note_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(trashed_note_left, 1);
    // Message text must still exist with attachmentsClearedAt marker.
    let msg_meta: Value =
        sqlx::query_scalar("SELECT metadata FROM channel_messages WHERE channel_id = $1 LIMIT 1")
            .bind(ch1_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(msg_meta.get("attachments").is_none());
    assert!(msg_meta.get("attachmentsClearedAt").is_some());

    // 4. Verify POST /api/storage/cleanup/bots (single bot, keep memories).
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/bots",
            &bearer,
            json!({ "botIds": [bot1_id], "includeMemories": false }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bot_clean = response_json(resp).await;
    assert_eq!(bot_clean["cleanedBotCount"], 1);
    assert_eq!(bot_clean["deletedMessages"], 1);
    // Both bot1's own run and its rolled-up child session bot's run must be deleted.
    assert!(bot_clean["deletedRuns"].as_u64().unwrap() >= 2);
    assert_eq!(bot_clean["deletedMemories"], 0);
    let child_runs_left: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE bot_id = $1")
        .bind(child_bot_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(child_runs_left, 0);
    // Memory fact of bot1 MUST remain when includeMemories=false.
    let b1_mem_left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_facts WHERE bot_id = $1 AND deleted_at IS NULL",
    )
    .bind(bot1_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(b1_mem_left, 1);

    // Verify two-step cleanup: after Step 4 (includeMemories=false), Step 5 (allBots=true,
    // includeMemories=true) MUST still reach child_bot_id via preserved lineage and clean all 3 memories.
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/bots",
            &bearer,
            json!({ "allBots": true, "includeMemories": true }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let all_bot_clean = response_json(resp).await;
    assert_eq!(all_bot_clean["cleanedBotCount"], 2);
    assert_eq!(all_bot_clean["deletedMemories"], 3);
    let child_mem_left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_facts WHERE bot_id = $1 AND deleted_at IS NULL",
    )
    .bind(child_bot_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(child_mem_left, 0);
    // Bot entities themselves MUST remain active (2 visible bots).
    let bot_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM bots WHERE owner_user_id = $1 AND COALESCE((preferences->>'hidden_from_sidebar')::boolean, false) = false",
    )
    .bind(&owner_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(bot_count, 2);

    // 6. Verify POST /api/storage/cleanup/logs (retainDays = 7, then retainDays = 0).
    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/logs",
            &bearer,
            json!({ "retainDays": 7 }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let log_clean = response_json(resp).await;
    assert!(log_clean["deletedEvents"].as_u64().unwrap() >= 1);
    assert!(log_clean["deletedJobs"].as_u64().unwrap() >= 1);
    assert_eq!(log_clean["deletedPluginLogs"], 1);

    // Active outcome.* evidence event MUST survive log cleanup.
    let outcome_ev_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE sequence = 10002")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(outcome_ev_left, 1);

    // Active queued job, running plugin invocation, and latest event watermark MUST survive.
    let active_jobs_left: i64 = sqlx::query_scalar("SELECT count(*) FROM job_queue WHERE id = $1")
        .bind(active_job_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(active_jobs_left, 1);

    let running_inv_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plugin_invocations WHERE status = 'running'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(running_inv_left, 1);

    let max_seq: Option<i64> = sqlx::query_scalar("SELECT max(sequence) FROM events")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert!(max_seq.unwrap_or(0) >= 10003);
}

#[tokio::test]
async fn sandbox_workspace_splits_runtime_and_cleans_only_artifacts() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    let ws_root = &app.state.config.workspace_root;
    let bot_uuid = new_uuid_v7().to_string();
    std::fs::create_dir_all(ws_root.join(&bot_uuid).join(".botseat-home")).unwrap();
    std::fs::write(
        ws_root
            .join(&bot_uuid)
            .join(".botseat-home")
            .join("env.conf"),
        vec![1u8; 4096],
    )
    .unwrap();
    std::fs::create_dir_all(ws_root.join(&bot_uuid).join("workspace")).unwrap();
    std::fs::write(
        ws_root
            .join(&bot_uuid)
            .join("workspace")
            .join("report.docx"),
        vec![2u8; 10_000],
    )
    .unwrap();
    std::fs::create_dir_all(ws_root.join(&bot_uuid).join(".botseat-tmp")).unwrap();
    std::fs::write(
        ws_root.join(&bot_uuid).join(".botseat-tmp").join("tmp.dat"),
        vec![3u8; 2_000],
    )
    .unwrap();
    std::fs::create_dir_all(ws_root.join("tools").join("workspace")).unwrap();
    std::fs::write(ws_root.join("tools").join("helper"), vec![4u8; 6_000]).unwrap();
    std::fs::write(
        ws_root.join("tools").join("workspace").join("keep.txt"),
        vec![4u8; 1_000],
    )
    .unwrap();
    std::fs::create_dir_all(ws_root.join("generated-images")).unwrap();
    std::fs::write(
        ws_root.join("generated-images").join("chart.png"),
        vec![5u8; 5_000],
    )
    .unwrap();

    let resp = app.send(get_req("/api/storage/summary", &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let summary = response_json(resp).await;
    assert_eq!(
        summary["sandboxSummary"]["runtimeBytes"],
        4096 + 6000 + 1000
    );
    assert_eq!(summary["sandboxSummary"]["runtimeFileCount"], 3);
    assert_eq!(
        summary["sandboxSummary"]["artifactBytes"],
        10_000 + 2_000 + 5_000
    );
    assert_eq!(summary["sandboxSummary"]["artifactFileCount"], 3);

    let resp = app
        .send(json_req(
            Method::POST,
            "/api/storage/cleanup/sandbox",
            &bearer,
            json!({ "olderThanDays": null }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let sb_clean = response_json(resp).await;
    assert_eq!(sb_clean["deletedFiles"], 3);
    assert_eq!(sb_clean["freedBytes"], 17_000);

    assert!(
        ws_root
            .join(&bot_uuid)
            .join(".botseat-home")
            .join("env.conf")
            .is_file()
    );
    assert!(ws_root.join("tools").join("helper").is_file());
    assert!(
        ws_root
            .join("tools")
            .join("workspace")
            .join("keep.txt")
            .is_file()
    );
    assert!(ws_root.join(&bot_uuid).join("workspace").is_dir());
    assert!(ws_root.join(&bot_uuid).join(".botseat-tmp").is_dir());

    let summary_after =
        response_json(app.send(get_req("/api/storage/summary", &bearer)).await).await;
    assert_eq!(
        summary_after["sandboxSummary"]["runtimeBytes"],
        4096 + 6000 + 1000
    );
    assert_eq!(summary_after["sandboxSummary"]["artifactBytes"], 0);
    assert_eq!(summary_after["sandboxSummary"]["artifactFileCount"], 0);
}

#[tokio::test]
async fn enterprise_sandbox_cleanup_is_readonly() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
    use common::ENTERPRISE_CAPS_HEADER;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-storage", Some(pem)).await;
    let ctx = HubProxyContext {
        enterprise_id: "ent-storage".to_owned(),
        member_id: "emp-storage-1".to_owned(),
        session_id: "sess-storage-1".to_owned(),
        auth_version: None,
        member_type: None,
        trace_id: None,
        issued_at: chrono::Utc::now().to_rfc3339(),
        username: Some("emp-storage-1".to_owned()),
        display_name: None,
        email: None,
        client_type: None,
    };
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let sb_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/storage/cleanup/sandbox")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "olderThanDays": null }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(sb_resp.status(), StatusCode::FORBIDDEN);

    let get_settings_resp = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/storage/settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_settings_resp.status(), StatusCode::OK);
    let settings_body = response_json(get_settings_resp).await;
    assert_eq!(settings_body["editable"], false);

    let put_settings_resp = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/storage/settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "trashRetentionDays": 7,
                        "archivedBotFilesRetentionDays": 7,
                        "logRetentionDays": 7,
                        "autoCleanOrphanAssets": true,
                        "chatAttachmentRetentionDays": null,
                        "sandboxArtifactRetentionDays": null
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(put_settings_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn storage_policy_settings_and_worker_auto_cleanup_work_end_to_end() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let owner_id: String = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
        .fetch_one(&app.pool)
        .await
        .unwrap();

    // 1. Verify GET /api/storage/settings defaults.
    let resp = app.send(get_req("/api/storage/settings", &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let initial = response_json(resp).await;
    assert_eq!(initial["editable"], true);
    assert_eq!(initial["settings"]["trashRetentionDays"], 30);
    assert_eq!(initial["settings"]["archivedBotFilesRetentionDays"], 7);
    assert_eq!(initial["settings"]["logRetentionDays"], 30);
    assert_eq!(initial["settings"]["autoCleanOrphanAssets"], true);
    assert!(initial["settings"]["chatAttachmentRetentionDays"].is_null());
    assert!(initial["settings"]["sandboxArtifactRetentionDays"].is_null());

    // Reject out-of-range retention days.
    let bad = app
        .send(json_req(
            Method::PUT,
            "/api/storage/settings",
            &bearer,
            json!({
                "trashRetentionDays": 4000,
                "archivedBotFilesRetentionDays": 7,
                "logRetentionDays": 30,
                "autoCleanOrphanAssets": true,
                "chatAttachmentRetentionDays": null,
                "sandboxArtifactRetentionDays": null
            }),
        ))
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // 2. Verify trashing a library file applies policy `trashRetentionDays` and PUT reconciles existing rows.
    let trash_sha = upload_asset(&app, &bearer, &vec![9u8; 2048], "old-doc.pdf").await;
    let entry_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO library_entries
            (id, owner_id, kind, source_kind, origin, title, asset_sha256, file_name, mime_type)
        VALUES ($1, $2, 'file', 'direct_upload', 'user', 'Old Doc', $3, 'old-doc.pdf', 'application/pdf')
        "#,
    )
    .bind(entry_id)
    .bind(&owner_id)
    .bind(&trash_sha)
    .execute(&app.pool)
    .await
    .unwrap();

    let resp = app
        .send(json_req(
            Method::POST,
            &format!("/api/library/entries/{entry_id}/trash"),
            &bearer,
            json!({}),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let trashed_json = response_json(resp).await;
    assert!(trashed_json["trashPurgeAt"].is_string());

    // Update policy to 7 days for trash + 14 days for logs + auto-clean orphans enabled.
    let resp = app
        .send(json_req(
            Method::PUT,
            "/api/storage/settings",
            &bearer,
            json!({
                "trashRetentionDays": 7,
                "archivedBotFilesRetentionDays": 14,
                "logRetentionDays": 14,
                "autoCleanOrphanAssets": true,
                "chatAttachmentRetentionDays": 30,
                "sandboxArtifactRetentionDays": 7
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated = response_json(resp).await;
    assert_eq!(updated["settings"]["trashRetentionDays"], 7);
    assert_eq!(updated["settings"]["archivedBotFilesRetentionDays"], 14);
    assert_eq!(updated["settings"]["logRetentionDays"], 14);

    // Backdate trashed_at + recomputed trash_purge_at and insert an old event + fresh/aged orphan assets.
    sqlx::query(
        "UPDATE library_entries SET trashed_at = now() - interval '10 days', trash_purge_at = now() - interval '3 days' WHERE id = $1",
    )
    .bind(entry_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let fresh_orphan_sha =
        upload_asset(&app, &bearer, &vec![3u8; 1024], "in-flight-upload.bin").await;
    let aged_orphan_sha = upload_asset(&app, &bearer, &vec![4u8; 1024], "auto-orphan.bin").await;
    sqlx::query(
        "UPDATE assets SET created_at = now() - interval '30 minutes', last_accessed_at = now() - interval '30 minutes' WHERE sha256 = $1",
    )
    .bind(&aged_orphan_sha)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO events (sequence, topic, payload, created_at) VALUES (20001, 'test.old', '{}'::jsonb, now() - interval '40 days'), (20002, 'test.new', '{}'::jsonb, now())",
    )
    .execute(&app.pool)
    .await
    .unwrap();

    let auto_report = botseat_worker::run_storage_auto_cleanup_once(
        &app.pool,
        &botseat_worker::StorageAutoCleanupPaths {
            asset_root: Some(app.state.config.asset_root.clone()),
            plugin_media_root: Some(app.state.config.plugin_media_root.clone()),
            workspace_root: Some(app.state.config.workspace_root.clone()),
            exclude_from_workspace: vec![
                app.state.config.plugin_state_root.clone(),
                app.state.config.voice_models_dir.clone(),
                app.state.config.voice_runtime_dir.clone(),
            ],
        },
        chrono::Utc::now(),
    )
    .await
    .unwrap();

    assert_eq!(auto_report.purged_library_entries, 1);
    assert!(auto_report.deleted_log_rows >= 1);
    assert!(auto_report.deleted_orphan_assets >= 1);
    assert!(!app.state.assets.blob_path(&trash_sha).exists());
    assert!(!app.state.assets.blob_path(&aged_orphan_sha).exists());
    // Fresh in-flight unreferenced upload (< 10 min grace window) MUST survive worker auto-GC.
    assert!(app.state.assets.blob_path(&fresh_orphan_sha).exists());
}
