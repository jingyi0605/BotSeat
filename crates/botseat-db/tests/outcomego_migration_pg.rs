//! Real PostgreSQL 17 integration test for Spec 020 OutcomeGo -> BotSeat migration fidelity:
//! - OutcomeGo `AssetRef.assetId` + `.blob` sidecar export -> canonical `<sha[0..2]>/<sha>` restore
//! - OutcomeGo `/home/box/.pi/agent/{auth.json,models.json,settings.json}` -> `inference_providers` + `system_settings(inference)`
//! - OutcomeGo `agent-data/transcription.json`, `VoiceSettings`, `ApnsSettings`, `WebToolProvider` secret re-encryption across key rotation
//! - `system_settings` camelCase parity (`features`, `notification_preferences`, `user_time_zone`, `user_location`, `image_generation`)
//! - Nullable FK handling (`ExternalChannelMapping.channelId`, `OutcomeEvidence.criterionId`, `AutomationWebhook.routineId`)
//! - `TD-002-1` (`Routine.deletedAt` skipped, `pausedAt` -> `enabled = false`)
//! - Post-0001 backfills (`bots.is_primary`, `library_entries.group_channel_id`, `users.avatar_sha256`)

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload, rand_core::RngCore};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::{PasswordAlgo, SettingsNamespace};
use botseat_core::ids::sha256_hex;
use botseat_db::archive::legacy_crypto::decrypt_jsonb_secret;
use botseat_db::{
    ExportOptions, IdentityRepo, ImportOptions, InferenceProviderRepo, ModelSettingsRepo,
    PgPoolFactory, PortableArchive, VoiceRepo, decrypt_voice_secret, hash_password_legacy_scrypt,
    run_migrations, verify_and_maybe_upgrade_password,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn encrypt_legacy_node_gcm(
    prefix: &str,
    secret: &[u8],
    plaintext: &str,
    aad: Option<&[u8]>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update(secret);
    let key = hasher.finalize();
    let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
    let mut iv = [0u8; 12];
    OsRng.fill_bytes(&mut iv);
    let nonce = Nonce::from_slice(&iv);
    let ct_and_tag = match aad {
        Some(a) => cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: a,
                },
            )
            .unwrap(),
        None => cipher.encrypt(nonce, plaintext.as_bytes()).unwrap(),
    };
    let split = ct_and_tag.len() - 16;
    let (ct, tag) = ct_and_tag.split_at(split);
    let mut wire = Vec::with_capacity(12 + 16 + ct.len());
    wire.extend_from_slice(&iv);
    wire.extend_from_slice(tag);
    wire.extend_from_slice(ct);
    STANDARD.encode(wire)
}

async fn create_isolated_db(prefix: &str) -> (String, PgPool) {
    let base_url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL required");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let db_name = format!(
        "botseat_test_spec020_{prefix}_{}",
        Uuid::new_v4().simple().to_string()[..8].to_lowercase()
    );
    sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
        .execute(&admin)
        .await
        .unwrap();
    let mut u = url::Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let url_str = u.to_string();
    let pool = PgPoolFactory::connect_test(&url_str).await.unwrap();
    (url_str, pool)
}

#[tokio::test]
async fn outcomego_full_fidelity_migration_with_key_rotation_on_pg17() {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        return;
    }

    let (_src_url, src_pool) = create_isolated_db("src").await;
    let (_dst_url, dst_pool) = create_isolated_db("dst").await;
    run_migrations(&dst_pool).await.unwrap();

    let src_auth_secret = b"outcomego-source-auth-secret-0123456789".to_vec();
    let src_control_token = b"outcomego-source-control-token-abcdef01".to_vec();
    let dst_auth_secret = b"botseat-target-auth-secret-9876543210ff".to_vec();

    let tmp = tempfile::tempdir().unwrap();
    let src_assets = tmp.path().join("src_assets");
    let src_agent_data = tmp.path().join("src_agent_data");
    let src_pi_dir = tmp.path().join("src_pi_agent");
    let archive_dir = tmp.path().join("archive");
    let dst_assets = tmp.path().join("dst_assets");
    std::fs::create_dir_all(&src_assets).unwrap();
    std::fs::create_dir_all(&src_agent_data).unwrap();
    std::fs::create_dir_all(&src_pi_dir).unwrap();

    // Seed OutcomeGo `.blob` + `.json` assets (library file + chat attachment + user avatar).
    let doc_bytes = b"OutcomeGo PDF Deliverable Content".to_vec();
    let doc_sha = sha256_hex(&doc_bytes);
    std::fs::write(src_assets.join(format!("{doc_sha}.blob")), &doc_bytes).unwrap();
    std::fs::write(
        src_assets.join(format!("{doc_sha}.json")),
        serde_json::to_vec(&json!({
            "assetId": doc_sha,
            "byteSize": doc_bytes.len(),
            "mimeType": "application/pdf",
            "kind": "pdf",
        }))
        .unwrap(),
    )
    .unwrap();

    let chat_img_bytes = b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec();
    let chat_img_sha = sha256_hex(&chat_img_bytes);
    std::fs::write(
        src_assets.join(format!("{chat_img_sha}.blob")),
        &chat_img_bytes,
    )
    .unwrap();

    let avatar_bytes = b"avatar-image-bytes".to_vec();
    let avatar_sha = sha256_hex(&avatar_bytes);
    std::fs::write(src_assets.join(format!("{avatar_sha}.blob")), &avatar_bytes).unwrap();

    // Seed OutcomeGo `/home/box/.pi/agent/{auth.json, models.json, settings.json}`
    std::fs::write(
        src_pi_dir.join("auth.json"),
        serde_json::to_vec_pretty(&json!({
            "openai": { "type": "api_key", "key": "sk-legacy-openai-key" },
            "custom-vllm": { "type": "api_key", "key": "sk-vllm-token" }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        src_pi_dir.join("models.json"),
        serde_json::to_vec_pretty(&json!({
            "providers": {
                "custom-vllm": {
                    "name": "Local vLLM",
                    "baseUrl": "http://10.0.0.8:8000/v1",
                    "api": "openai-completions",
                    "models": [{ "id": "qwen3-32b", "name": "Qwen 3 32B" }]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        src_pi_dir.join("settings.json"),
        serde_json::to_vec_pretty(&json!({
            "defaultProvider": "openai",
            "defaultModel": "gpt-5",
            "defaultThinkingLevel": "medium"
        }))
        .unwrap(),
    )
    .unwrap();

    // Seed OutcomeGo `<agent-data>/transcription.json`
    let legacy_trans_enc = encrypt_legacy_node_gcm(
        "openteam-transcription-v1:",
        &src_auth_secret,
        "sk-legacy-whisper-key",
        None,
    );
    std::fs::write(
        src_agent_data.join("transcription.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "enabled": true,
            "provider": "openai",
            "baseUrl": "https://api.openai.com/v1",
            "model": "gpt-4o-mini-transcribe",
            "language": "zh",
            "encryptedApiKey": legacy_trans_enc
        }))
        .unwrap(),
    )
    .unwrap();

    // Create minimal real OutcomeGo `botseat_*` tables with exact Prisma camelCase column names.
    for ddl in [
        r#"CREATE TABLE public._prisma_migrations (id TEXT PRIMARY KEY)"#,
        r#"CREATE TABLE public.botseat_user (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL,
            image TEXT, username TEXT, "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_account (
            id TEXT PRIMARY KEY, "userId" TEXT NOT NULL, password TEXT
        )"#,
        r#"CREATE TABLE public.botseat_bot (
            id UUID PRIMARY KEY, name TEXT NOT NULL, title TEXT DEFAULT '', description TEXT DEFAULT '',
            instructions TEXT DEFAULT '', status TEXT DEFAULT 'active', "onboardingStatus" TEXT DEFAULT 'completed',
            "spaceType" TEXT DEFAULT 'personal', "enterpriseLifecycleStatus" TEXT DEFAULT 'active',
            "ownershipEpoch" INT DEFAULT 1, "environmentMode" TEXT DEFAULT 'default_shared',
            "defaultDirectory" TEXT DEFAULT '/workspace', "ownerUserId" TEXT,
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_channel (
            id UUID PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, "groupMode" TEXT DEFAULT 'relay',
            "notificationsMuted" BOOLEAN DEFAULT false, "mutedThroughNotificationSequence" BIGINT DEFAULT 0,
            "hiddenFromSidebar" BOOLEAN DEFAULT false,
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_channel_member (
            "channelId" UUID NOT NULL, "botId" UUID NOT NULL, ordinal INT DEFAULT 0,
            "createdAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_channel_message (
            id UUID PRIMARY KEY, sequence BIGSERIAL, "channelId" UUID NOT NULL,
            sender TEXT NOT NULL, "senderBotId" UUID, content TEXT DEFAULT '', metadata JSONB DEFAULT '{}'::jsonb,
            "createdAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_library_entry (
            id UUID PRIMARY KEY, "ownerId" TEXT, kind TEXT NOT NULL, "sourceKind" TEXT NOT NULL,
            origin TEXT NOT NULL, "dedupeKey" TEXT NOT NULL, title TEXT NOT NULL,
            "searchSnippet" TEXT DEFAULT '', "assetId" TEXT, "assetRef" JSONB,
            "fileName" TEXT, "mimeType" TEXT, "byteSize" INT, "channelId" UUID, "botId" UUID,
            "systemTags" TEXT[] DEFAULT '{}', tags TEXT[] DEFAULT '{}',
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_routine (
            id UUID PRIMARY KEY, "botId" UUID, slug TEXT NOT NULL, name TEXT NOT NULL, prompt TEXT NOT NULL,
            "scheduleKind" TEXT NOT NULL, "cronExpression" TEXT, "timezoneMode" TEXT DEFAULT 'user',
            timezone TEXT DEFAULT 'Asia/Shanghai', enabled BOOLEAN DEFAULT true, revision INT DEFAULT 1,
            "pausedAt" TIMESTAMPTZ, "deletedAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_automation_webhook (
            id UUID PRIMARY KEY, "routineId" UUID, source TEXT NOT NULL, "ownerKind" TEXT DEFAULT 'user',
            "ownerId" UUID NOT NULL, "signingSecret" TEXT NOT NULL, "apiToken" TEXT,
            "callbackUrl" TEXT NOT NULL, enabled BOOLEAN DEFAULT true, status TEXT DEFAULT 'active',
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_plugin_installation (
            id UUID PRIMARY KEY, "pluginKey" TEXT NOT NULL, version TEXT NOT NULL,
            name TEXT NOT NULL, publisher TEXT NOT NULL, manifest JSONB NOT NULL,
            status TEXT DEFAULT 'installed', "installedAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_plugin_connection (
            id UUID PRIMARY KEY, "installationId" UUID NOT NULL, "connectorKey" TEXT NOT NULL,
            name TEXT NOT NULL, alias TEXT DEFAULT 'default', transport TEXT DEFAULT 'stdio',
            "authType" TEXT DEFAULT 'none', status TEXT DEFAULT 'ready',
            configuration JSONB DEFAULT '{}'::jsonb, credentials JSONB DEFAULT '{}'::jsonb,
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_external_channel_mapping (
            id UUID PRIMARY KEY, "connectionId" UUID NOT NULL, "botId" UUID NOT NULL,
            "peerId" TEXT NOT NULL, platform TEXT NOT NULL, "channelId" UUID,
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_outcome (
            id UUID PRIMARY KEY, "ownerId" TEXT DEFAULT 'local', title TEXT NOT NULL,
            kind TEXT DEFAULT 'standard', status TEXT DEFAULT 'active',
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_outcome_contract_revision (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, revision INT NOT NULL,
            status TEXT DEFAULT 'approved', goal JSONB DEFAULT '[]'::jsonb,
            boundaries JSONB DEFAULT '{}'::jsonb, "executionBotId" UUID NOT NULL,
            "contentHash" TEXT DEFAULT 'h', "createdBy" TEXT DEFAULT 'owner',
            "createdAt" TIMESTAMPTZ DEFAULT now(), "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_outcome_acceptance_criterion (
            id UUID PRIMARY KEY, "contractRevisionId" UUID NOT NULL, ordinal INT NOT NULL,
            statement TEXT NOT NULL, required BOOLEAN DEFAULT true,
            "verificationMethod" TEXT DEFAULT 'human_review', "evidenceRequired" BOOLEAN DEFAULT true,
            "createdAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_outcome_evidence (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, "contractRevisionId" UUID NOT NULL,
            "criterionId" UUID, "sourceType" TEXT NOT NULL, "sourceRef" TEXT NOT NULL,
            "contentSummary" TEXT DEFAULT '', credibility TEXT DEFAULT 'agent_report',
            "capturedBy" TEXT DEFAULT 'bot', "capturedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_feature_settings (
            id TEXT PRIMARY KEY, "outcomesEnabled" BOOLEAN DEFAULT true, "streamBotReplies" BOOLEAN DEFAULT true,
            "environmentNote" TEXT, "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_notification_preferences (
            id TEXT PRIMARY KEY, "smartEnabled" BOOLEAN DEFAULT false, "botMessageLevel" TEXT DEFAULT 'final_only'
        )"#,
        r#"CREATE TABLE public.botseat_user_time_zone_settings (
            id TEXT PRIMARY KEY, detected TEXT, override TEXT, "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_user_location (
            "ownerKey" TEXT PRIMARY KEY, "sharingEnabled" BOOLEAN DEFAULT true,
            "sharingRevision" UUID NOT NULL, latitude DOUBLE PRECISION, longitude DOUBLE PRECISION,
            device TEXT, "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_web_search_settings (
            id TEXT PRIMARY KEY, providers JSONB DEFAULT '[]'::jsonb, strategy TEXT DEFAULT 'failover',
            cursor INT DEFAULT 0, "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_web_tool_provider (
            tool TEXT NOT NULL, provider TEXT NOT NULL, secret TEXT,
            "checkStatus" TEXT, "checkMessage" TEXT, "checkedAt" TIMESTAMPTZ,
            "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_voice_settings (
            id TEXT PRIMARY KEY, enabled BOOLEAN DEFAULT true, provider TEXT DEFAULT 'volcengine',
            "encryptedVolcengineApiKey" TEXT, "encryptedDeepgramApiKey" TEXT,
            "encryptedSttKey" TEXT, "encryptedTtsKey" TEXT, routing JSONB,
            "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
        r#"CREATE TABLE public.botseat_apns_settings (
            id TEXT PRIMARY KEY, "keyId" TEXT NOT NULL, "teamId" TEXT NOT NULL,
            topic TEXT NOT NULL, "encryptedPrivateKey" TEXT NOT NULL,
            "updatedAt" TIMESTAMPTZ DEFAULT now()
        )"#,
    ] {
        sqlx::query(ddl).execute(&src_pool).await.unwrap();
    }

    let owner_id = "user-og-1";
    let legacy_pw_hash = hash_password_legacy_scrypt("OutcomeGoPass!2026").unwrap();
    let bot1_id = Uuid::new_v4();
    let bot2_id = Uuid::new_v4();
    let group_ch_id = Uuid::new_v4();
    let plugin_inst_id = Uuid::new_v4();
    let plugin_conn_id = Uuid::new_v4();
    let outcome_id = Uuid::new_v4();
    let rev_id = Uuid::new_v4();
    let rev_no_crit_id = Uuid::new_v4();
    let crit_id = Uuid::new_v4();
    let active_routine_id = Uuid::new_v4();
    let paused_routine_id = Uuid::new_v4();
    let deleted_routine_id = Uuid::new_v4();

    sqlx::query("INSERT INTO public.botseat_user (id, name, email, image, username) VALUES ($1, 'Jackson', 'j@example.com', $2, 'jackson')")
        .bind(owner_id)
        .bind(format!("asset:{avatar_sha}"))
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO public.botseat_account (id, "userId", password) VALUES ('acc-1', $1, $2)"#,
    )
    .bind(owner_id)
    .bind(&legacy_pw_hash)
    .execute(&src_pool)
    .await
    .unwrap();

    sqlx::query(r#"INSERT INTO public.botseat_bot (id, name, "ownerUserId", "createdAt") VALUES ($1, 'FirstBot', $2, now() - interval '2 days')"#)
        .bind(bot1_id)
        .bind(owner_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_bot (id, name, "ownerUserId", "createdAt") VALUES ($1, 'SecondBot', $2, now() - interval '1 day')"#)
        .bind(bot2_id)
        .bind(owner_id)
        .execute(&src_pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO public.botseat_channel (id, kind, name) VALUES ($1, 'group', 'Product Team')",
    )
    .bind(group_ch_id)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_channel_member ("channelId", "botId", ordinal) VALUES ($1, $2, 0)"#)
        .bind(group_ch_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_channel_message (id, "channelId", sender, content, metadata) VALUES ($1, $2, 'user', 'See image', $3)"#)
        .bind(Uuid::new_v4())
        .bind(group_ch_id)
        .bind(json!({
            "attachments": [{
                "assetId": chat_img_sha,
                "fileName": "chart.png",
                "mimeType": "image/png",
                "byteSize": chat_img_bytes.len()
            }]
        }))
        .execute(&src_pool)
        .await
        .unwrap();

    // LibraryEntry in group channel using OutcomeGo `assetId` (not `sha256`!)
    sqlx::query(r#"INSERT INTO public.botseat_library_entry (id, "ownerId", kind, "sourceKind", origin, "dedupeKey", title, "assetId", "assetRef", "fileName", "mimeType", "byteSize", "channelId", "botId") VALUES ($1, $2, 'file', 'direct_upload', 'user', 'upload:1', 'Report.pdf', $3, $4, 'Report.pdf', 'application/pdf', $5, $6, $7)"#)
        .bind(Uuid::new_v4())
        .bind(owner_id)
        .bind(&doc_sha)
        .bind(json!({ "assetId": doc_sha, "fileName": "Report.pdf", "mimeType": "application/pdf", "byteSize": doc_bytes.len() }))
        .bind(doc_bytes.len() as i32)
        .bind(group_ch_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();

    // Routines: active + paused + soft-deleted (`TD-002-1`)
    sqlx::query(r#"INSERT INTO public.botseat_routine (id, "botId", slug, name, prompt, "scheduleKind", "cronExpression", enabled) VALUES ($1, $2, 'daily', 'Daily Brief', 'Summarize', 'cron', '0 9 * * *', true)"#)
        .bind(active_routine_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_routine (id, "botId", slug, name, prompt, "scheduleKind", "cronExpression", enabled, "pausedAt") VALUES ($1, $2, 'paused', 'Paused Job', 'Wait', 'cron', '0 10 * * *', true, now())"#)
        .bind(paused_routine_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_routine (id, "botId", slug, name, prompt, "scheduleKind", "cronExpression", enabled, "deletedAt") VALUES ($1, $2, 'deleted', 'Deleted Job', 'Gone', 'cron', '0 11 * * *', true, now())"#)
        .bind(deleted_routine_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();

    // AutomationWebhook: one orphan (`routineId = NULL`) + one referencing deleted routine + one valid
    sqlx::query(r#"INSERT INTO public.botseat_automation_webhook (id, "routineId", source, "ownerId", "signingSecret", "callbackUrl") VALUES ($1, NULL, 'generic', $2, 'sec-orphan', 'https://example.com/1')"#)
        .bind(Uuid::new_v4())
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_automation_webhook (id, "routineId", source, "ownerId", "signingSecret", "callbackUrl") VALUES ($1, $2, 'generic', $3, 'sec-del', 'https://example.com/2')"#)
        .bind(Uuid::new_v4())
        .bind(deleted_routine_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_automation_webhook (id, "routineId", source, "ownerId", "signingSecret", "callbackUrl") VALUES ($1, $2, 'generic', $3, 'sec-valid', 'https://example.com/3')"#)
        .bind(Uuid::new_v4())
        .bind(active_routine_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();

    // ExternalChannelMapping with `channelId = NULL` (OutcomeGo standard `bot_dm` mode)
    sqlx::query(r#"INSERT INTO public.botseat_plugin_installation (id, "pluginKey", version, name, publisher, manifest) VALUES ($1, 'feishu-bot', '1.0.0', 'Feishu', 'botseat', '{}'::jsonb)"#)
        .bind(plugin_inst_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_plugin_connection (id, "installationId", "connectorKey", name) VALUES ($1, $2, 'feishu', 'My Feishu')"#)
        .bind(plugin_conn_id)
        .bind(plugin_inst_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_external_channel_mapping (id, "connectionId", "botId", "peerId", platform, "channelId") VALUES ($1, $2, $3, 'ou_12345', 'feishu', NULL)"#)
        .bind(Uuid::new_v4())
        .bind(plugin_conn_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();

    // OutcomeEvidence with `criterionId = NULL`: one resolvable via revision's first criterion, one truly orphan
    sqlx::query(
        r#"INSERT INTO public.botseat_outcome (id, "ownerId", title) VALUES ($1, $2, 'Launch v1')"#,
    )
    .bind(outcome_id)
    .bind(owner_id)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_outcome_contract_revision (id, "outcomeId", revision, "executionBotId") VALUES ($1, $2, 1, $3)"#)
        .bind(rev_id)
        .bind(outcome_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_outcome_contract_revision (id, "outcomeId", revision, "executionBotId") VALUES ($1, $2, 2, $3)"#)
        .bind(rev_no_crit_id)
        .bind(outcome_id)
        .bind(bot1_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_outcome_acceptance_criterion (id, "contractRevisionId", ordinal, statement) VALUES ($1, $2, 1, 'All tests green')"#)
        .bind(crit_id)
        .bind(rev_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_outcome_evidence (id, "outcomeId", "contractRevisionId", "criterionId", "sourceType", "sourceRef") VALUES ($1, $2, $3, NULL, 'log', 'ci/1')"#)
        .bind(Uuid::new_v4())
        .bind(outcome_id)
        .bind(rev_id)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_outcome_evidence (id, "outcomeId", "contractRevisionId", "criterionId", "sourceType", "sourceRef") VALUES ($1, $2, $3, NULL, 'log', 'orphan/2')"#)
        .bind(Uuid::new_v4())
        .bind(outcome_id)
        .bind(rev_no_crit_id)
        .execute(&src_pool)
        .await
        .unwrap();

    // Settings tables with real OutcomeGo encrypted secrets & fields
    sqlx::query(r#"INSERT INTO public.botseat_feature_settings (id, "outcomesEnabled", "streamBotReplies", "environmentNote") VALUES ('global', true, false, 'Prod note')"#)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_notification_preferences (id, "smartEnabled", "botMessageLevel") VALUES ('global', false, 'final_only')"#)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_user_time_zone_settings (id, detected, override) VALUES ('global', 'UTC', 'Asia/Shanghai')"#)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_user_location ("ownerKey", "sharingEnabled", "sharingRevision", latitude, longitude, device) VALUES ($1, true, $2, 31.23, 121.47, 'MacBook')"#)
        .bind(owner_id)
        .bind(Uuid::new_v4())
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_web_search_settings (id, providers, strategy, cursor) VALUES ('global', '["brave"]'::jsonb, 'failover', 0)"#)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO public.botseat_web_tool_provider (tool, provider, secret, "checkStatus", "checkMessage", "checkedAt") VALUES ('search', 'brave', 'brave-live-secret-key', 'passed', 'ok', now())"#)
        .execute(&src_pool)
        .await
        .unwrap();

    let volc_enc = encrypt_legacy_node_gcm(
        "openteam-voice-settings-v1:",
        &src_auth_secret,
        "volc-api-key-1",
        None,
    );
    let gemini_enc = encrypt_legacy_node_gcm(
        "openteam-voice-settings-v1:",
        &src_auth_secret,
        "gem-api-key-2",
        None,
    );
    sqlx::query(r#"INSERT INTO public.botseat_voice_settings (id, enabled, provider, "encryptedVolcengineApiKey", routing) VALUES ('global', true, 'volcengine', $1, $2)"#)
        .bind(&volc_enc)
        .bind(json!({ "encryptedGeminiApiKey": gemini_enc }))
        .execute(&src_pool)
        .await
        .unwrap();

    let apns_aad = serde_json::to_vec(&json!([
        "global",
        "KEYID12345",
        "TEAMID6789",
        "dev.botseat.ios"
    ]))
    .unwrap();
    let apns_enc = format!(
        "enc:v1:{}",
        encrypt_legacy_node_gcm(
            "botseat-apns-v1:",
            &src_control_token,
            "APNS-PEM-KEY",
            Some(&apns_aad)
        )
    );
    sqlx::query(r#"INSERT INTO public.botseat_apns_settings (id, "keyId", "teamId", topic, "encryptedPrivateKey") VALUES ('global', 'KEYID12345', 'TEAMID6789', 'dev.botseat.ios', $1)"#)
        .bind(&apns_enc)
        .execute(&src_pool)
        .await
        .unwrap();

    // 1. Export from OutcomeGo source
    let exported = PortableArchive::export_from_legacy_v1(
        &src_pool,
        &archive_dir,
        &ExportOptions {
            auth_secret: src_auth_secret.clone(),
            control_token: Some(src_control_token.clone()),
            asset_root: Some(src_assets.clone()),
            agent_data_root: Some(src_agent_data.clone()),
            pi_agent_dir: Some(src_pi_dir.clone()),
            workspace_root: None,
            companion_volumes: vec![],
        },
    )
    .await
    .expect("export_from_legacy_v1 must succeed");
    assert_eq!(exported.manifest.assets.len(), 3); // pdf + chat png + user avatar

    // 2. Import into fresh BotSeat PG17 under a DIFFERENT auth secret (full key rotation!)
    let imported = PortableArchive::import_into(
        &dst_pool,
        &archive_dir,
        &ImportOptions {
            target_auth_secret: dst_auth_secret.clone(),
            source_auth_secret: Some(src_auth_secret.clone()),
            asset_root: dst_assets.clone(),
        },
    )
    .await
    .expect("import_into with rotated secret must succeed");
    assert_eq!(imported.assets_imported, 3);

    // 3. Verify canonical `<asset_root>/<sha[0..2]>/<sha256>` on disk matches `AssetStore::blob_path`!
    for (sha, bytes) in [
        (&doc_sha, &doc_bytes),
        (&chat_img_sha, &chat_img_bytes),
        (&avatar_sha, &avatar_bytes),
    ] {
        let on_disk = std::fs::read(dst_assets.join(&sha[0..2]).join(sha)).unwrap();
        assert_eq!(&on_disk, bytes);
    }

    // 4. Verify Better Auth scrypt login -> Argon2id upgrade + user avatar_sha256
    let user_row =
        sqlx::query("SELECT password_hash, password_algo, avatar_sha256 FROM users WHERE id = $1")
            .bind(owner_id)
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    assert_eq!(
        user_row
            .get::<Option<String>, _>("avatar_sha256")
            .as_deref(),
        Some(avatar_sha.as_str())
    );
    let pw_check = verify_and_maybe_upgrade_password(
        "OutcomeGoPass!2026",
        user_row.get::<String, _>("password_hash").as_str(),
        PasswordAlgo::Scrypt,
    )
    .unwrap();
    assert!(pw_check.valid);
    assert!(pw_check.upgraded_argon2id_hash.is_some());

    // 5. Verify primary bot backfill (`0003`) & group_channel_id (`0006`)
    let primary_bot: Uuid =
        sqlx::query_scalar("SELECT id FROM bots WHERE owner_user_id = $1 AND is_primary = TRUE")
            .bind(owner_id)
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    assert_eq!(primary_bot, bot1_id);

    let lib_group_id: Option<Uuid> =
        sqlx::query_scalar("SELECT group_channel_id FROM library_entries LIMIT 1")
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    assert_eq!(lib_group_id, Some(group_ch_id));

    // 6. Verify `TD-002-1` (deleted routine skipped, paused routine disabled) & webhooks
    let routine_rows = sqlx::query("SELECT id, enabled FROM routines ORDER BY slug ASC")
        .fetch_all(&dst_pool)
        .await
        .unwrap();
    assert_eq!(routine_rows.len(), 2);
    assert_eq!(routine_rows[0].get::<Uuid, _>("id"), active_routine_id);
    assert!(routine_rows[0].get::<bool, _>("enabled"));
    assert_eq!(routine_rows[1].get::<Uuid, _>("id"), paused_routine_id);
    assert!(!routine_rows[1].get::<bool, _>("enabled"));

    let wh_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM automation_webhooks")
        .fetch_one(&dst_pool)
        .await
        .unwrap();
    assert_eq!(wh_count, 1);

    // 7. Verify nullable FK resolutions (ExternalChannelMapping bound to bot_dm, resolvable OutcomeEvidence kept)
    let ext_ch: Uuid =
        sqlx::query_scalar("SELECT channel_id FROM external_channel_mappings LIMIT 1")
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    let ext_ch_kind: String = sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
        .bind(ext_ch)
        .fetch_one(&dst_pool)
        .await
        .unwrap();
    assert_eq!(ext_ch_kind, "bot_dm");

    let ev_crit: Vec<Uuid> = sqlx::query_scalar("SELECT criterion_id FROM outcome_evidence")
        .fetch_all(&dst_pool)
        .await
        .unwrap();
    assert_eq!(ev_crit, vec![crit_id]);

    // 8. Verify BotSeat repositories read migrated LLM providers, inference selection, transcription, web providers, voice, APNs, and account_preferences!
    let prov_repo = InferenceProviderRepo::new(dst_pool.clone());
    let openai = prov_repo.get("openai").await.unwrap().unwrap();
    let openai_creds = InferenceProviderRepo::decrypt_credentials_json(&dst_auth_secret, &openai)
        .unwrap()
        .unwrap();
    assert_eq!(openai_creds["apiKey"], "sk-legacy-openai-key");
    let vllm = prov_repo.get("custom-vllm").await.unwrap().unwrap();
    assert!(vllm.is_custom);
    assert_eq!(vllm.base_url, "http://10.0.0.8:8000/v1");

    let model_repo = ModelSettingsRepo::new(dst_pool.clone());
    let inf_sel = model_repo.get_inference_selection().await.unwrap().unwrap();
    assert_eq!(inf_sel.provider_id, "openai");
    assert_eq!(inf_sel.model_id, "gpt-5");

    let trans = model_repo
        .get_transcription_public(&dst_auth_secret)
        .await
        .unwrap();
    assert!(trans.enabled);
    assert_eq!(trans.provider, "openai");
    assert!(trans.has_api_key);

    let web_pub = model_repo.get_web_providers_public().await.unwrap();
    assert_eq!(web_pub.search.providers, vec!["brave"]);
    assert!(
        web_pub
            .search_providers
            .iter()
            .any(|p| p.provider == "brave" && p.has_api_key)
    );

    let voice_raw = VoiceRepo::new(dst_pool.clone())
        .get_voice_settings_raw()
        .await
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(
        decrypt_voice_secret(
            &dst_auth_secret,
            voice_raw["volcengine"]["encryptedApiKey"].as_str().unwrap(),
        )
        .unwrap(),
        "volc-api-key-1"
    );
    assert_eq!(
        decrypt_voice_secret(
            &dst_auth_secret,
            voice_raw["gemini"]["encryptedApiKey"].as_str().unwrap(),
        )
        .unwrap(),
        "gem-api-key-2"
    );

    let apns_raw = IdentityRepo::new(dst_pool.clone())
        .get_setting(SettingsNamespace::Apns)
        .await
        .unwrap()
        .unwrap()
        .value;
    assert_eq!(
        decrypt_jsonb_secret(
            &dst_auth_secret,
            apns_raw["privateKeyEnc"].as_str().unwrap(),
        )
        .unwrap(),
        "APNS-PEM-KEY"
    );

    let loc_raw = IdentityRepo::new(dst_pool.clone())
        .get_setting(SettingsNamespace::UserLocation)
        .await
        .unwrap()
        .unwrap()
        .value;
    assert_eq!(loc_raw[owner_id]["sharing"]["enabled"], true);
    assert_eq!(loc_raw[owner_id]["location"]["latitude"], 31.23);
    assert_eq!(loc_raw[owner_id]["location"]["device"], "MacBook");

    // Verify Migration 0013 `account_preferences` view reads camelCase system_settings cleanly!
    let acct_prefs: Value =
        sqlx::query_scalar("SELECT value FROM account_preferences WHERE user_id = $1")
            .bind(owner_id)
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    assert_eq!(acct_prefs["streamBotReplies"], false);
    assert_eq!(acct_prefs["smartEnabled"], false);
    assert_eq!(acct_prefs["botMessageLevel"], "final_only");
    assert_eq!(acct_prefs["overrideTimeZone"], "Asia/Shanghai");
    assert_eq!(acct_prefs["detectedTimeZone"], "UTC");
}
