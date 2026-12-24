//! Real-daemon blackbox E2E acceptance test for Spec 005.1:
//! - Bot right-sidebar settings, avatar upload/delete, model/toggle persistence
//! - Identity revisions, `identity-changed` chat timeline event (no fulltext leak), restore
//! - Memory CRUD with `reason`, `409` optimistic lock, live `memory.changed` / `memory.curation.changed`
//!   events, daily curation schedule/run, snapshot diff/restore, permanent erasure scrubbing
//! - Group right-sidebar settings (profile, avatar PUT/DELETE, members, coordination,
//!   `goalCriteria`-only update, notification mute, group routines CRUD/pause/resume/test/delete)

use std::io::Write;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use botseat_db::{PgPoolFactory, validate_test_database_url};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat-daemon")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        let _ = self.0.wait();
    }
}

async fn create_isolated_db_url() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_bb_s0051_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    parsed.to_string()
}

/// Minimal valid 1x1 transparent PNG bytes.
fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

async fn wait_daemon_ready(client: &reqwest::Client, base: &str) {
    for _ in 0..80 {
        if let Ok(resp) = client.get(format!("{base}/api/health")).send().await
            && resp.status().is_success()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    panic!("botseat-daemon did not become ready at {base}");
}

#[tokio::test]
async fn blackbox_spec005_1_bot_group_settings_and_memory_e2e() {
    let db_url = create_isolated_db_url().await;
    let asset_dir = TempDir::new().unwrap();

    // Seed owner credentials via CLI stdin
    let mut oc = Command::new(daemon_bin())
        .arg("owner-credentials")
        .env("DATABASE_URL", &db_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    oc.stdin
        .take()
        .unwrap()
        .write_all(
            json!({"operation": "setup", "username": "e2eowner", "password": "InitialPass123!"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(oc.wait().unwrap().success());

    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let _guard = ChildGuard(
        Command::new(daemon_bin())
            .arg("--role=all")
            .env("DATABASE_URL", &db_url)
            .env("BOTSEAT_DB_MODE", "external")
            .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
            .env("BOTSEAT_PORT", port.to_string())
            .env("BOTSEAT_ASSET_DIR", asset_dir.path())
            .env("BOTSEAT_CONTROL_TOKEN", "e2e-ctrl-secret")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let anon = reqwest::Client::new();
    wait_daemon_ready(&anon, &base).await;

    // Login over real HTTP and attach Bearer token via default headers
    let login_resp: Value = anon
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"username": "e2eowner", "password": "InitialPass123!"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login_resp["token"].as_str().expect("login token");
    let mut default_headers = reqwest::header::HeaderMap::new();
    default_headers.insert(
        reqwest::header::AUTHORIZATION,
        reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    let client = reqwest::Client::builder()
        .default_headers(default_headers)
        .build()
        .unwrap();

    // Create two bots so we can test both bot settings and multi-bot group coordination
    let create_b1: Value = client
        .post(format!("{base}/api/v0/bots"))
        .json(&json!({"name": "Atlas", "title": "Planner", "description": "Sprint planner"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot1_id = create_b1["bot"]["id"]
        .as_str()
        .or_else(|| create_b1["id"].as_str())
        .unwrap()
        .to_owned();

    let create_b2: Value = client
        .post(format!("{base}/api/v0/bots"))
        .json(&json!({"name": "Ledger", "title": "Reviewer"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot2_id = create_b2["bot"]["id"]
        .as_str()
        .or_else(|| create_b2["id"].as_str())
        .unwrap()
        .to_owned();

    // Capture initial event sequence cursor
    let bootstrap_0: Value = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let initial_seq = bootstrap_0["cursor"]
        .as_str()
        .or_else(|| bootstrap_0["latestEventSequence"].as_str())
        .unwrap_or("0")
        .to_owned();
    let bot1_entry = bootstrap_0["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"].as_str() == Some(bot1_id.as_str()))
        .expect("bot1 in client-bootstrap");
    let bot1_dm_channel_id = bot1_entry["dmChannelId"].as_str().unwrap().to_owned();
    assert!(bot1_entry.get("hasAvatar").is_some());
    assert!(bot1_entry.get("imageGenerationEnabled").is_some());

    // -------------------------------------------------------------------------
    // Flow A: Bot right-sidebar settings + custom avatar upload/delete
    // -------------------------------------------------------------------------
    let patched_bot: Value = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}"))
        .json(&json!({
            "name": "Atlas Pro",
            "title": "Lead Planner",
            "description": "Coordinates quarterly roadmap",
            "icon": "robot-v1-orbit-1234",
            "color": "sky",
            "voice": "zh_female_vv_uranus_bigtts",
            "imageGenerationEnabled": false,
            "notificationsEnabled": false,
            "model": { "providerId": "openai", "modelId": "gpt-5", "reasoning": "high" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let patched_bot_view = patched_bot.get("bot").unwrap_or(&patched_bot);
    assert_eq!(patched_bot_view["name"], "Atlas Pro");
    assert_eq!(patched_bot_view["voice"], "zh_female_vv_uranus_bigtts");
    assert_eq!(patched_bot_view["imageGenerationEnabled"], false);
    assert_eq!(patched_bot_view["notificationsEnabled"], false);
    assert_eq!(patched_bot_view["model"]["modelId"], "gpt-5");
    assert_eq!(patched_bot_view["effectiveModel"]["modelId"], "gpt-5");

    // Upload custom avatar PNG, read back, then remove
    let up_status = client
        .put(format!("{base}/api/v0/bots/{bot1_id}/avatar"))
        .header("content-type", "image/png")
        .body(tiny_png())
        .send()
        .await
        .unwrap()
        .status();
    assert!(up_status.is_success());

    let get_avatar = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/avatar"))
        .send()
        .await
        .unwrap();
    assert!(get_avatar.status().is_success());
    assert_eq!(
        get_avatar
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );

    let del_avatar: Value = client
        .delete(format!("{base}/api/v0/bots/{bot1_id}/avatar"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let del_avatar_view = del_avatar.get("bot").unwrap_or(&del_avatar);
    assert_eq!(del_avatar_view["hasAvatar"], false);

    // -------------------------------------------------------------------------
    // Flow B: Identity revisions, chat timeline `identity-changed`, restore
    // -------------------------------------------------------------------------
    let id_v1 = "SECRET_V1_IDENTITY_RULE: always return JSON summary.";
    let id_v2 = "SECRET_V2_IDENTITY_RULE: always return concise bullet list.";
    assert!(
        client
            .patch(format!("{base}/api/v0/bots/{bot1_id}"))
            .json(&json!({ "identityRecognition": id_v1 }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .patch(format!("{base}/api/v0/bots/{bot1_id}"))
            .json(&json!({ "identityRecognition": id_v2 }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    let revs_resp: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/identity/revisions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let revs = revs_resp["revisions"].as_array().unwrap();
    assert!(revs.len() >= 2);
    let rev_v1_id = revs
        .iter()
        .find(|r| r["content"].as_str() == Some(id_v1))
        .expect("rev v1 exists")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Verify DM channel history contains `identity-changed` event with previousRevisionId and NO secret fulltext
    let history: Value = client
        .get(format!(
            "{base}/api/v0/channels/{bot1_dm_channel_id}/history"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let messages = history["messages"].as_array().unwrap();
    let id_event_msg = messages
        .iter()
        .rev()
        .find(|m| m["metadata"]["event"].as_str() == Some("identity-changed"))
        .expect("identity-changed system message present in DM history");
    assert!(id_event_msg["metadata"]["revisionId"].as_str().is_some());
    assert_eq!(
        id_event_msg["metadata"]["previousRevisionId"].as_str(),
        Some(rev_v1_id.as_str())
    );
    assert!(!id_event_msg.to_string().contains("SECRET_V2_IDENTITY_RULE"));

    // Restore v1 and verify response includes `{ revision, bot }`
    let restored: Value = client
        .post(format!(
            "{base}/api/v0/bots/{bot1_id}/identity/revisions/{rev_v1_id}/restore"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restored["bot"]["instructions"], id_v1);
    assert!(restored["revision"]["id"].as_str().is_some());

    // -------------------------------------------------------------------------
    // Flow C: Memory CRUD, reason, 409 lock, curation, snapshots, permanent erase
    // -------------------------------------------------------------------------
    let added: Value = client
        .post(format!("{base}/api/v0/bots/{bot1_id}/memories"))
        .json(&json!({
            "fact": "Owner prefers weekly Friday release notes",
            "tier": "profile",
            "reason": "Confirmed during onboarding"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mem_id = added["memory"]["id"].as_str().unwrap().to_owned();
    let orig_hash = added["memory"]["fact_hash"]
        .as_str()
        .or_else(|| added["memory"]["factHash"].as_str())
        .unwrap()
        .to_owned();

    // Update memory with matching hash + reason -> succeeds
    let updated_mem_resp = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}/memories/{mem_id}"))
        .json(&json!({
            "fact": "Owner prefers weekly Thursday release notes",
            "tier": "profile",
            "expectedFactHash": orig_hash,
            "reason": "Moved release day"
        }))
        .send()
        .await
        .unwrap();
    assert!(updated_mem_resp.status().is_success());

    // Stale expectedFactHash -> 409 conflict
    let conflict_resp = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}/memories/{mem_id}"))
        .json(&json!({
            "fact": "Conflicting edit",
            "tier": "profile",
            "expectedFactHash": orig_hash
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_resp.status().as_u16(), 409);

    // Memory curation get/patch/run
    let cur_get: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/memory-curation"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cur_get["curation"]["timeZone"].as_str().is_some());

    let cur_patch: Value = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}/memory-curation"))
        .json(&json!({ "enabled": true, "time": "04:30" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cur_patch["curation"]["enabled"], true);
    assert_eq!(cur_patch["curation"]["scheduleTime"], "04:30");
    assert!(
        cur_patch["curation"]["nextRunAt"].as_str().is_some(),
        "enabled curation must schedule nextRunAt"
    );

    let cur_disable: Value = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}/memory-curation"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cur_disable["curation"]["enabled"], false);
    assert!(
        cur_disable["curation"]["nextRunAt"].is_null(),
        "disabling curation must clear nextRunAt"
    );

    let _cur_reenable: Value = client
        .patch(format!("{base}/api/v0/bots/{bot1_id}/memory-curation"))
        .json(&json!({ "enabled": true, "time": "04:30" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let cur_run: Value = client
        .post(format!("{base}/api/v0/bots/{bot1_id}/memory-curation/run"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cur_run.get("curation").is_some());

    // Snapshots list + detail + restore
    let snaps_resp: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/memory-snapshots"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snaps = snaps_resp["snapshots"].as_array().unwrap();
    assert!(snaps.len() >= 2);
    let snap_id = snaps[0]["id"].as_str().unwrap().to_owned();
    let snap_detail: Value = client
        .get(format!(
            "{base}/api/v0/bots/{bot1_id}/memory-snapshots/{snap_id}"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(snap_detail["snapshot"]["facts"].is_array());
    assert!(snap_detail["currentActiveFacts"].is_array());
    assert!(
        snap_detail["snapshot"]["changes"]
            .to_string()
            .contains("Moved release day")
            || snaps.iter().any(|s| s["changes"]
                .to_string()
                .contains("Confirmed during onboarding"))
    );

    // Add a temporary second fact, then restore to earlier snapshot `snap_id` and verify revert
    let temp_mem: Value = client
        .post(format!("{base}/api/v0/bots/{bot1_id}/memories"))
        .json(&json!({
            "fact": "Temporary sprint note before restore",
            "tier": "log",
            "reason": "Will be reverted by snapshot restore"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(temp_mem["memory"]["id"].as_str().is_some());

    let restore_snap_resp = client
        .post(format!(
            "{base}/api/v0/bots/{bot1_id}/memory-snapshots/{snap_id}/restore"
        ))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(restore_snap_resp.status().is_success());

    let after_restore_list: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/memories"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !after_restore_list["memories"]
            .to_string()
            .contains("Temporary sprint note before restore"),
        "snapshot restore must remove facts added after the restored snapshot"
    );
    assert!(
        after_restore_list["memories"]
            .to_string()
            .contains("weekly Thursday release notes"),
        "snapshot restore must keep facts present in the restored snapshot"
    );

    // Resolve current active id of the restored fact before permanent delete
    let active_mem_id = after_restore_list["memories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["fact"].as_str() == Some("Owner prefers weekly Thursday release notes"))
        .expect("restored fact present")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Permanent delete scrubs fact from ALL snapshots
    let del_mem_resp = client
        .delete(format!(
            "{base}/api/v0/bots/{bot1_id}/memories/{active_mem_id}"
        ))
        .send()
        .await
        .unwrap();
    assert!(del_mem_resp.status().is_success());

    let snaps_after_del: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/memory-snapshots"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for s in snaps_after_del["snapshots"].as_array().unwrap() {
        let sid = s["id"].as_str().unwrap();
        let detail: Value = client
            .get(format!(
                "{base}/api/v0/bots/{bot1_id}/memory-snapshots/{sid}"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            !detail["snapshot"]["facts"]
                .to_string()
                .contains("weekly Thursday release notes"),
            "permanently deleted fact must not remain in snapshot facts"
        );
    }

    // Add one more fact then verify DELETE /memories clears all active memories
    assert!(
        client
            .post(format!("{base}/api/v0/bots/{bot1_id}/memories"))
            .json(&json!({ "fact": "Fact to clear all", "tier": "profile" }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .delete(format!("{base}/api/v0/bots/{bot1_id}/memories"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let after_clear: Value = client
        .get(format!("{base}/api/v0/bots/{bot1_id}/memories"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_clear["memories"].as_array().unwrap().len(), 0);

    // Poll real-time product events and verify `memory.changed`, `bot.updated` & `channel.message.created` arrived
    let poll_resp: Value = client
        .get(format!(
            "{base}/api/v0/events/poll?after={initial_seq}&waitMs=0"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let topics: Vec<&str> = poll_resp["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["topic"].as_str())
        .collect();
    assert!(
        topics.contains(&"bot.updated"),
        "expected bot.updated in {topics:?}"
    );
    assert!(
        topics.contains(&"memory.changed"),
        "expected memory.changed in {topics:?}"
    );
    assert!(
        topics.contains(&"channel.message.created"),
        "expected channel.message.created for identity-changed in {topics:?}"
    );

    // -------------------------------------------------------------------------
    // Flow D: Group settings, avatar PUT/DELETE, members, coordination, mute, routine
    // -------------------------------------------------------------------------
    let group_created: Value = client
        .post(format!("{base}/api/v0/channels"))
        .json(&json!({
            "name": "Release Squad",
            "description": "Ship coordination",
            "memberBotIds": [bot1_id, bot2_id]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let group_id = group_created["channel"]["id"]
        .as_str()
        .or_else(|| group_created["id"].as_str())
        .unwrap()
        .to_owned();

    // Group avatar upload -> get -> delete
    assert!(
        client
            .put(format!("{base}/api/v0/channels/{group_id}/avatar"))
            .header("content-type", "image/png")
            .body(tiny_png())
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .get(format!("{base}/api/v0/channels/{group_id}/avatar"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    // Verify client-bootstrap emits versioned group avatarUrl (`?v=`) while avatar is set
    let bootstrap_with_avatar: Value = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_with_av = bootstrap_with_avatar["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_str() == Some(group_id.as_str()))
        .expect("group in bootstrap with avatar");
    assert_eq!(grp_with_av["hasAvatar"], true);
    assert!(
        grp_with_av["avatarUrl"]
            .as_str()
            .is_some_and(|u| u.contains("/avatar?v=")),
        "group avatarUrl must carry cache-busting ?v= query"
    );

    // Group members update: remove bot2 -> verify 1 member, then re-add bot2 -> verify 2 members
    let members_1: Value = client
        .put(format!("{base}/api/v0/channels/{group_id}/members"))
        .json(&json!({ "memberBotIds": [bot1_id] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(members_1["members"].as_array().unwrap().len(), 1);

    let members_2: Value = client
        .put(format!("{base}/api/v0/channels/{group_id}/members"))
        .json(&json!({ "memberBotIds": [bot1_id, bot2_id] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(members_2["members"].as_array().unwrap().len(), 2);
    let grp_avatar_del: Value = client
        .delete(format!("{base}/api/v0/channels/{group_id}/avatar"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grp_avatar_del["cleared"], true);
    assert_eq!(
        client
            .get(format!("{base}/api/v0/channels/{group_id}/avatar"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        404
    );

    // Group profile + coordination (coordinated + goal) + goalCriteria-only update
    assert!(
        client
            .patch(format!("{base}/api/v0/channels/{group_id}/profile"))
            .json(&json!({ "name": "Release Squad v2", "description": "Updated scope" }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .patch(format!("{base}/api/v0/channels/{group_id}/coordination"))
            .json(&json!({
                "groupMode": "coordinated",
                "coordinatorBotId": bot1_id,
                "wakePolicy": "chief_first",
                "goalTitle": "Ship v1.0",
                "goalCriteria": "Zero blockers"
            }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .patch(format!("{base}/api/v0/channels/{group_id}/coordination"))
            .json(&json!({ "goalCriteria": "Zero blockers + QA signoff" }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    let grp_tasks: Value = client
        .get(format!("{base}/api/v0/channels/{group_id}/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grp_tasks["goal"]["title"], "Ship v1.0");
    assert_eq!(grp_tasks["goal"]["criteria"], "Zero blockers + QA signoff");

    // Group notification mute
    assert!(
        client
            .patch(format!(
                "{base}/api/v0/channels/{group_id}/notification-mute"
            ))
            .json(&json!({ "muted": true }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );

    // Verify client-bootstrap reflects updated group coordination + mute fields
    let bootstrap_1: Value = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_entry = bootstrap_1["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_str() == Some(group_id.as_str()))
        .expect("group channel in bootstrap");
    assert_eq!(grp_entry["name"], "Release Squad v2");
    assert_eq!(grp_entry["groupMode"], "coordinated");
    assert_eq!(grp_entry["coordinatorBotId"], bot1_id);
    assert_eq!(grp_entry["wakePolicy"], "chief_first");
    assert_eq!(grp_entry["notificationsMuted"], true);
    assert_eq!(grp_entry["hasAvatar"], false);

    // Group routine full lifecycle: create -> patch -> pause -> resume -> test -> executions -> delete
    let rtn_created: Value = client
        .post(format!("{base}/api/v0/channels/{group_id}/routines"))
        .json(&json!({
            "name": "Daily triage",
            "prompt": "Summarize blockers",
            "scheduleKind": "cron",
            "cronExpressions": ["0 9 * * 1-5"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rtn_id = rtn_created["routine"]["id"]
        .as_str()
        .or_else(|| rtn_created["id"].as_str())
        .unwrap()
        .to_owned();

    assert!(
        client
            .patch(format!("{base}/api/v0/routines/{rtn_id}"))
            .json(&json!({ "name": "Daily triage v2" }))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .post(format!("{base}/api/v0/routines/{rtn_id}/pause"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .post(format!("{base}/api/v0/routines/{rtn_id}/resume"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .post(format!("{base}/api/v0/routines/{rtn_id}/test"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .get(format!("{base}/api/v0/routines/{rtn_id}/executions"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        client
            .delete(format!("{base}/api/v0/routines/{rtn_id}"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
}
