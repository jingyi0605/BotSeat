//! Real PG17 E2E tests for Bot Deletion rules:
//! 1. Deleting a bot requires explicit second confirmation (`confirm=true`);
//! 2. Deleting a bot synchronously moves that bot's library files to Trash and schedules
//!    automatic permanent deletion after 7 days (restoring cancels auto-deletion; other bots' files remain untouched);
//! 3. Only manual deletion is allowed — bot tool calls (`DeleteAgent`/`DeleteBot`/`ArchiveBot`/etc.
//!    or `UpdateAgent` archive/delete flags) are strictly forbidden.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_core::library::BOT_DELETE_TRASH_RETENTION_DAYS;
use botseat_db::LibraryRepo;
use chrono::{DateTime, Duration, Utc};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app_no_auth() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn empty_req(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

fn internal_tool_req(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn upload_test_asset(app: &TestApp, file_name: &str, mime: &str, content: &[u8]) -> String {
    let resp = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/assets")
                .header("x-file-name", file_name)
                .header(header::CONTENT_TYPE, mime)
                .body(Body::from(content.to_vec()))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    body["sha256"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn bot_delete_requires_confirmation_forbids_tool_calls_and_trashes_files_for_7_days() {
    let app = personal_app_no_auth().await;

    // First bot created for this owner is automatically the Primary Bot and CANNOT be deleted
    let resp_primary = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Primary Bot" }),
        ))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let body_primary = response_json(resp_primary).await;
    assert_eq!(body_primary["bot"]["is_primary"], true);
    let primary_bot = Uuid::parse_str(body_primary["bot"]["id"].as_str().unwrap()).unwrap();

    // Confirmed DELETE and archive on Primary Bot MUST be rejected (`403 primary_bot_cannot_be_deleted`)
    let del_primary = app
        .send(json_req(
            "DELETE",
            &format!("/api/v0/bots/{primary_bot}"),
            json!({ "confirm": true }),
        ))
        .await;
    assert_eq!(del_primary.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(del_primary).await["error"]["code"],
        "primary_bot_cannot_be_deleted"
    );

    let archive_primary = app
        .send(empty_req(
            "POST",
            &format!("/api/v0/bots/{primary_bot}/archive"),
        ))
        .await;
    assert_eq!(archive_primary.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(archive_primary).await["error"]["code"],
        "primary_bot_cannot_be_deleted"
    );

    // Create Bot A (secondary target to delete) and Bot B (secondary control bot)
    let resp_a = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Delete Target Bot" }),
        ))
        .await;
    assert_eq!(resp_a.status(), StatusCode::CREATED);
    let body_a = response_json(resp_a).await;
    assert_eq!(body_a["bot"]["is_primary"], false);
    let bot_a = Uuid::parse_str(body_a["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_a = Uuid::parse_str(body_a["dmChannelId"].as_str().unwrap()).unwrap();

    let resp_b = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Survivor Bot" }),
        ))
        .await;
    assert_eq!(resp_b.status(), StatusCode::CREATED);
    let body_b = response_json(resp_b).await;
    assert_eq!(body_b["bot"]["is_primary"], false);
    let bot_b = Uuid::parse_str(body_b["bot"]["id"].as_str().unwrap()).unwrap();

    // Non-primary bot CANNOT invoke `CreateAgent` (`403 primary_bot_required`)
    let create_by_secondary = app
        .send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": bot_b,
            "arguments": { "name": "Unauthorized Bot" }
        })))
        .await;
    assert_eq!(create_by_secondary.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(create_by_secondary).await["error"]["code"],
        "primary_bot_required"
    );

    // Upload 4 distinct assets:
    // 1) Direct library upload bound to Bot A (and pinned; will be restored before 7d deadline)
    let sha_a_upload =
        upload_test_asset(&app, "bot-a-report.pdf", "application/pdf", b"pdf-a-1").await;
    let up_a = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": bot_a,
                "attachments": [{ "sha256": sha_a_upload, "fileName": "bot-a-report.pdf", "mimeType": "application/pdf" }],
                "clientRequestId": "req-upload-a-1"
            }),
        ))
        .await;
    assert_eq!(up_a.status(), StatusCode::CREATED);
    let entry_a_upload = response_json(up_a).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1b) Second direct library upload bound to Bot A (will NOT be restored -> must purge asset after 7d)
    let sha_a_upload_purge = upload_test_asset(
        &app,
        "bot-a-temp-notes.txt",
        "text/plain",
        b"bot-a-temp-notes",
    )
    .await;
    let up_a_purge = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": bot_a,
                "attachments": [{ "sha256": sha_a_upload_purge, "fileName": "bot-a-temp-notes.txt", "mimeType": "text/plain" }],
                "clientRequestId": "req-upload-a-2"
            }),
        ))
        .await;
    assert_eq!(up_a_purge.status(), StatusCode::CREATED);

    // Pin Bot A's file to verify deletion unpins it when moving to Trash
    let pin_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/pin"),
            json!({ "pinned": true }),
        ))
        .await;
    assert_eq!(pin_resp.status(), StatusCode::OK);

    // Create a routine and test-run it on Bot A so `routine_executions` has FK rows referencing `routine_revisions`
    let create_routine = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_a}/routines"),
            json!({
                "name": "Daily Summary",
                "scheduleKind": "interval",
                "intervalSeconds": 3600,
                "prompt": "Summarize today"
            }),
        ))
        .await;
    assert_eq!(create_routine.status(), StatusCode::CREATED);
    let routine_id = response_json(create_routine).await["routine"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let test_routine = app
        .send(json_req(
            "POST",
            &format!("/api/v0/routines/{routine_id}/test"),
            json!({}),
        ))
        .await;
    assert!(
        test_routine.status() == StatusCode::ACCEPTED || test_routine.status() == StatusCode::OK
    );

    // 2) Chat attachment sent to Bot A's DM channel
    let sha_a_chat =
        upload_test_asset(&app, "bot-a-chat.csv", "text/csv", b"col1,col2\n1,2\n").await;
    let msg_a = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_a}/messages"),
            json!({
                "content": "Here is the CSV for Bot A",
                "clientId": "msg-a-att-1",
                "metadata": {
                    "attachments": [{
                        "sha256": sha_a_chat,
                        "fileName": "bot-a-chat.csv",
                        "mimeType": "text/csv",
                        "byteSize": 14
                    }]
                }
            }),
        ))
        .await;
    assert_eq!(msg_a.status(), StatusCode::ACCEPTED);

    // 3) Direct library upload bound to Bot B (must remain active)
    let sha_b_upload = upload_test_asset(&app, "bot-b-keep.txt", "text/plain", b"keep-b").await;
    let up_b = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": bot_b,
                "attachments": [{ "sha256": sha_b_upload, "fileName": "bot-b-keep.txt", "mimeType": "text/plain" }],
                "clientRequestId": "req-upload-b-1"
            }),
        ))
        .await;
    assert_eq!(up_b.status(), StatusCode::CREATED);
    let entry_b_id = response_json(up_b).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // --- Requirement 3: Bot tools CANNOT delete or archive bots ---
    for forbidden_tool in [
        "DeleteAgent",
        "DeleteBot",
        "RemoveAgent",
        "ArchiveBot",
        "delete_bot",
    ] {
        let tool_resp = app
            .send(internal_tool_req(json!({
                "toolName": forbidden_tool,
                "botId": bot_b,
                "arguments": { "botId": bot_a }
            })))
            .await;
        assert_eq!(
            tool_resp.status(),
            StatusCode::FORBIDDEN,
            "Tool {forbidden_tool} must be forbidden"
        );
        let err = response_json(tool_resp).await;
        assert_eq!(err["error"]["code"], "bot_delete_tool_forbidden");
    }

    // UpdateAgent with archive/delete flags is also forbidden
    let update_archive = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateAgent",
            "botId": bot_b,
            "arguments": { "botId": bot_a, "status": "archived" }
        })))
        .await;
    assert_eq!(update_archive.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(update_archive).await["error"]["code"],
        "bot_delete_tool_forbidden"
    );

    // --- Requirement 1: DELETE without explicit second confirmation is rejected ---
    let del_no_confirm = app
        .send(empty_req("DELETE", &format!("/api/v0/bots/{bot_a}")))
        .await;
    assert_eq!(del_no_confirm.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(del_no_confirm).await["error"]["code"],
        "delete_confirmation_required"
    );

    let del_false_confirm = app
        .send(json_req(
            "DELETE",
            &format!("/api/v0/bots/{bot_a}"),
            json!({ "confirm": false }),
        ))
        .await;
    assert_eq!(del_false_confirm.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(del_false_confirm).await["error"]["code"],
        "delete_confirmation_required"
    );

    // Bot A still exists before confirmation
    let still_there = app
        .send(empty_req("GET", &format!("/api/v0/bots/{bot_a}")))
        .await;
    assert_eq!(still_there.status(), StatusCode::OK);

    // --- Requirement 1 + 2: Confirmed manual deletion removes Bot A and synchronously archives its files ---
    let del_ok = app
        .send(json_req(
            "DELETE",
            &format!("/api/v0/bots/{bot_a}"),
            json!({ "confirm": true }),
        ))
        .await;
    assert_eq!(del_ok.status(), StatusCode::OK);
    let del_body = response_json(del_ok).await;
    assert_eq!(del_body["ok"], true);
    assert_eq!(del_body["archivedLibraryFiles"], 3);
    let purge_at_str = del_body["archivePurgeAt"].as_str().unwrap();
    let purge_at: DateTime<Utc> = DateTime::parse_from_rfc3339(purge_at_str)
        .unwrap()
        .with_timezone(&Utc);
    let delta_hours = (purge_at - Utc::now()).num_hours();
    assert!(
        (BOT_DELETE_TRASH_RETENTION_DAYS * 24 - 1..=BOT_DELETE_TRASH_RETENTION_DAYS * 24 + 1)
            .contains(&delta_hours),
        "Expected ~7 days purge window, got {delta_hours}h"
    );

    // Bot A is gone
    let gone = app
        .send(empty_req("GET", &format!("/api/v0/bots/{bot_a}")))
        .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    // Active library now contains ONLY Bot B's file
    let active_lib = app
        .send(empty_req("GET", "/api/v0/library/entries?scope=all"))
        .await;
    assert_eq!(active_lib.status(), StatusCode::OK);
    let active_json = response_json(active_lib).await;
    let active_items = active_json["items"].as_array().unwrap();
    assert_eq!(active_items.len(), 1);
    assert_eq!(active_items[0]["id"], entry_b_id);
    assert_eq!(active_json["scopeCounts"]["archived"], 3);
    assert_eq!(active_json["scopeCounts"]["trash"], 0);

    // Trash must remain empty (deleted bot's files go to "Archived", NOT "Trash")
    let trash_lib = app
        .send(empty_req("GET", "/api/v0/library/entries?scope=trash"))
        .await;
    assert_eq!(trash_lib.status(), StatusCode::OK);
    assert_eq!(
        response_json(trash_lib).await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Archived contains ALL 3 of Bot A's files, unpinned, with 7-day `archivePurgeAt`
    let archived_lib = app
        .send(empty_req("GET", "/api/v0/library/entries?scope=archived"))
        .await;
    assert_eq!(archived_lib.status(), StatusCode::OK);
    let archived_json = response_json(archived_lib).await;
    let archived_items = archived_json["items"].as_array().unwrap();
    assert_eq!(archived_items.len(), 3);
    for item in archived_items {
        assert_eq!(item["pinned"], false);
        assert!(item["trashedAt"].is_null());
        assert!(item["archivedAt"].as_str().is_some());
        assert!(item["archivePurgeAt"].as_str().is_some());
    }

    // --- Archived entries ONLY allow local download or forwarding to another bot ---
    // Reject tags edit, pin, trash, restore, manual delete, and link mutations with 409 library_entry_archived
    let archived_patch = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/library/entries/{entry_a_upload}"),
            json!({ "tags": ["retag"], "clientRequestId": "req-archived-patch" }),
        ))
        .await;
    assert_eq!(archived_patch.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_patch).await["error"]["code"],
        "library_entry_archived"
    );

    let archived_pin = app
        .send(json_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/pin"),
            json!({ "pinned": true }),
        ))
        .await;
    assert_eq!(archived_pin.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_pin).await["error"]["code"],
        "library_entry_archived"
    );

    let archived_trash = app
        .send(json_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/trash"),
            json!({}),
        ))
        .await;
    assert_eq!(archived_trash.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_trash).await["error"]["code"],
        "library_entry_archived"
    );

    let archived_restore = app
        .send(json_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/restore"),
            json!({}),
        ))
        .await;
    assert_eq!(archived_restore.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_restore).await["error"]["code"],
        "library_entry_archived"
    );

    let archived_delete = app
        .send(empty_req(
            "DELETE",
            &format!("/api/v0/library/entries/{entry_a_upload}"),
        ))
        .await;
    assert_eq!(archived_delete.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_delete).await["error"]["code"],
        "library_entry_archived"
    );

    let archived_open = app
        .send(empty_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/open"),
        ))
        .await;
    assert_eq!(archived_open.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(archived_open).await["error"]["code"],
        "library_entry_archived"
    );

    // Allowed action #1: Download archived file locally via /api/v0/assets/:sha256
    let download_resp = app
        .send(empty_req("GET", &format!("/api/v0/assets/{sha_a_upload}")))
        .await;
    assert_eq!(download_resp.status(), StatusCode::OK);
    let downloaded_bytes = axum::body::to_bytes(download_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(&downloaded_bytes[..], b"pdf-a-1");

    // Allowed action #2: Forward archived file to another active bot (Bot B)
    let forward_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/library/entries/{entry_a_upload}/forward"),
            json!({
                "targetBotId": bot_b,
                "note": "Please continue working on this report"
            }),
        ))
        .await;
    assert_eq!(forward_resp.status(), StatusCode::OK);
    let forward_body = response_json(forward_resp).await;
    assert_eq!(forward_body["ok"], true);
    assert_eq!(forward_body["targetBotId"], bot_b.to_string());
    assert!(forward_body["entry"]["archivedAt"].is_null());
    assert!(forward_body["entry"]["trashedAt"].is_null());
    assert_eq!(forward_body["entry"]["botId"], bot_b.to_string());

    // Auto-purge at +6 days must NOT delete any of the 3 archived entries yet
    let lib_repo = LibraryRepo::new(app.state.pool.clone());
    let before_deadline = lib_repo
        .purge_expired_trashed_entries(Utc::now() + Duration::days(6))
        .await
        .unwrap();
    assert_eq!(before_deadline.deleted_entries, 0);

    // Auto-purge after 7 days permanently deletes ALL 3 expired archived entries;
    // the 2 unforwarded assets are purged as orphans, while `sha_a_upload` is PRESERVED
    // because Bot B's active forwarded copy still references it!
    let after_deadline = lib_repo
        .purge_expired_trashed_entries(Utc::now() + Duration::days(7) + Duration::minutes(1))
        .await
        .unwrap();
    assert_eq!(after_deadline.deleted_entries, 3);
    assert_eq!(after_deadline.deleted_asset_paths.len(), 2);

    // Archived is now empty; active library has Bot B's original file + forwarded copy of `bot-a-report.pdf`
    let archived_after = app
        .send(empty_req("GET", "/api/v0/library/entries?scope=archived"))
        .await;
    assert_eq!(
        response_json(archived_after).await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let active_after = app
        .send(empty_req("GET", "/api/v0/library/entries?scope=all"))
        .await;
    assert_eq!(
        response_json(active_after).await["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Verify the 2 unforwarded orphan assets were deleted, while the forwarded asset remains intact
    for purged_sha in [&sha_a_chat, &sha_a_upload_purge] {
        let orphan_asset_exists: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM assets WHERE sha256 = $1")
                .bind(purged_sha)
                .fetch_optional(&app.state.pool)
                .await
                .unwrap();
        assert!(
            orphan_asset_exists.is_none(),
            "Expected orphan asset {purged_sha} to be purged"
        );
    }
    let forwarded_asset_exists: Option<String> =
        sqlx::query_scalar("SELECT sha256 FROM assets WHERE sha256 = $1")
            .bind(&sha_a_upload)
            .fetch_optional(&app.state.pool)
            .await
            .unwrap();
    assert!(
        forwarded_asset_exists.is_some(),
        "Forwarded asset must remain preserved after original archived entry expires"
    );
}

#[tokio::test]
async fn active_bot_count_excludes_deleted_archived_and_frozen_bots_and_cleans_agent_dm() {
    let app = personal_app_no_auth().await;

    // 1. Create primary bot ("雪兔")
    let resp_primary = app
        .send(json_req("POST", "/api/v0/bots", json!({ "name": "雪兔" })))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let primary_id = Uuid::parse_str(
        response_json(resp_primary).await["bot"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // 2. Primary bot creates 3 companions via `CreateAgent` (each provisions an `agent_dm` briefing channel)
    let create_1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": primary_id,
            "arguments": { "name": "青禾", "title": "AI 伙伴" }
        })))
        .await,
    )
    .await;
    assert_eq!(create_1["ok"], true);
    assert_eq!(create_1["activeBotCount"], 2);
    assert_eq!(create_1["activeBots"].as_array().unwrap().len(), 2);

    let create_2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": primary_id,
            "arguments": { "name": "票小满", "title": "发票助理" }
        })))
        .await,
    )
    .await;
    assert_eq!(create_2["ok"], true);
    assert_eq!(create_2["activeBotCount"], 3);
    let deleted_target_id = Uuid::parse_str(create_2["bot"]["id"].as_str().unwrap()).unwrap();

    let create_3 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": primary_id,
            "arguments": { "name": "归档测试", "title": "归档伙伴" }
        })))
        .await,
    )
    .await;
    assert_eq!(create_3["ok"], true);
    assert_eq!(create_3["activeBotCount"], 4);
    let archived_target_id = Uuid::parse_str(create_3["bot"]["id"].as_str().unwrap()).unwrap();

    let create_4 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": primary_id,
            "arguments": { "name": "冻结测试", "title": "冻结伙伴" }
        })))
        .await,
    )
    .await;
    assert_eq!(create_4["ok"], true);
    assert_eq!(create_4["activeBotCount"], 5);
    let frozen_target_id = Uuid::parse_str(create_4["bot"]["id"].as_str().unwrap()).unwrap();

    // 3. Manually delete "票小满", archive "归档测试", and freeze "冻结测试"
    let del_resp = app
        .send(json_req(
            "DELETE",
            &format!("/api/v0/bots/{deleted_target_id}"),
            json!({ "confirm": true }),
        ))
        .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    // Deleting a bot must also remove its orphaned `agent_dm` channel
    let remaining_deleted_agent_dm: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM channels WHERE kind = 'agent_dm' AND direct_key LIKE '%' || $1 || '%'",
    )
    .bind(deleted_target_id.to_string())
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_deleted_agent_dm, 0);

    let archive_resp = app
        .send(empty_req(
            "POST",
            &format!("/api/v0/bots/{archived_target_id}/archive"),
        ))
        .await;
    assert_eq!(archive_resp.status(), StatusCode::OK);

    sqlx::query("UPDATE bots SET enterprise_lifecycle = 'frozen' WHERE id = $1")
        .bind(frozen_target_id)
        .execute(&app.state.pool)
        .await
        .unwrap();

    // File "青禾" under a user-defined sidebar section so bots can read the grouping
    let qinghe_id = create_1["bot"]["id"].as_str().unwrap().to_owned();
    let layout_resp = app
        .send(json_req(
            "PATCH",
            "/api/v0/settings/sidebar",
            json!({
                "baseRevision": 0,
                "baseUpdatedAt": "1970-01-01T00:00:00.000Z",
                "pinnedIds": [],
                "sections": [
                    { "id": "sec-integration", "name": "系统集成", "collapsed": false },
                    { "id": "sec-empty", "name": "空分组", "collapsed": false }
                ],
                "sectionByChannel": { qinghe_id.clone(): "sec-integration" }
            }),
        ))
        .await;
    assert_eq!(layout_resp.status(), StatusCode::OK);

    // 4. Verify `GET /api/v0/bots`, `ListAgents`, `ListSections`, and next `CreateAgent` all report only active bots
    let list_http = response_json(app.send(empty_req("GET", "/api/v0/bots")).await).await;
    assert_eq!(list_http["activeCount"], 2);
    let http_names: Vec<&str> = list_http["bots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    assert_eq!(http_names, vec!["雪兔", "青禾"]);

    let list_agents = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ListAgents",
            "botId": primary_id,
            "arguments": {}
        })))
        .await,
    )
    .await;
    assert_eq!(list_agents["ok"], true);
    assert_eq!(list_agents["activeCount"], 2);
    let agent_names: Vec<&str> = list_agents["bots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    assert_eq!(agent_names, vec!["雪兔", "青禾"]);
    let agent_sections: Vec<(&str, Value)> = list_agents["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["name"].as_str().unwrap(), b["sectionName"].clone()))
        .collect();
    assert_eq!(
        agent_sections,
        vec![("雪兔", Value::Null), ("青禾", json!("系统集成"))]
    );

    let list_sections = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ListSections",
            "botId": primary_id,
            "arguments": {}
        })))
        .await,
    )
    .await;
    assert_eq!(list_sections["ok"], true);
    assert_eq!(list_sections["activeBotCount"], 2);
    assert_eq!(list_sections["bots"].as_array().unwrap().len(), 2);
    assert_eq!(
        list_sections["sections"],
        json!([
            {
                "id": "sec-integration",
                "name": "系统集成",
                "bots": [{ "id": qinghe_id, "name": "青禾", "title": "AI 伙伴" }],
                "groupChats": []
            },
            { "id": "sec-empty", "name": "空分组", "bots": [], "groupChats": [] }
        ])
    );
    let unsectioned: Vec<&str> = list_sections["unsectionedBots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    assert_eq!(unsectioned, vec!["雪兔"]);
    // Archived bot's `bot_dm` and `agent_dm` channels must not leak into `ListSections.channels`
    let section_channels = list_sections["channels"].as_array().unwrap();
    assert!(
        section_channels
            .iter()
            .all(|c| c["name"].as_str() != Some("归档测试")),
        "Archived bot DM channel must be excluded from ListSections: {section_channels:?}"
    );

    // Creating a new bot after deleting/archiving/freezing must report exact live count (3, not 6)
    let create_after = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateAgent",
            "botId": primary_id,
            "arguments": { "name": "寻风", "title": "搜索助理" }
        })))
        .await,
    )
    .await;
    assert_eq!(create_after["ok"], true);
    assert_eq!(create_after["activeBotCount"], 3);
    let after_names: Vec<&str> = create_after["activeBots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    assert_eq!(after_names, vec!["雪兔", "青禾", "寻风"]);
}

#[tokio::test]
async fn empty_library_trash_purges_trashed_entries_preserves_referenced_assets_and_archived_files()
{
    let app = personal_app_no_auth().await;

    // Primary bot + secondary bot (to create an archived entry via bot deletion)
    let resp_primary = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Primary" }),
        ))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let body_primary = response_json(resp_primary).await;
    let primary_bot = Uuid::parse_str(body_primary["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_primary = Uuid::parse_str(body_primary["dmChannelId"].as_str().unwrap()).unwrap();

    let resp_sec = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Secondary" }),
        ))
        .await;
    assert_eq!(resp_sec.status(), StatusCode::CREATED);
    let sec_bot =
        Uuid::parse_str(response_json(resp_sec).await["bot"]["id"].as_str().unwrap()).unwrap();

    // 1) Direct upload to be trashed -> orphan asset MUST be removed from DB & disk on empty trash
    let sha_orphan = upload_test_asset(&app, "orphan-trash.png", "image/png", b"orphan-img").await;
    let up_orphan = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": primary_bot,
                "attachments": [{ "sha256": sha_orphan, "fileName": "orphan-trash.png", "mimeType": "image/png" }],
                "clientRequestId": "req-empty-trash-1"
            }),
        ))
        .await;
    assert_eq!(up_orphan.status(), StatusCode::CREATED);
    let entry_orphan = response_json(up_orphan).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2) Chat attachment to be trashed -> library entry MUST be deleted, but asset MUST stay preserved
    let sha_chat = upload_test_asset(&app, "chat-img.png", "image/png", b"chat-img-bytes").await;
    let msg_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_primary}/messages"),
            json!({
                "content": "Image in chat",
                "clientId": "msg-empty-trash-chat-1",
                "metadata": {
                    "attachments": [{
                        "sha256": sha_chat,
                        "fileName": "chat-img.png",
                        "mimeType": "image/png",
                        "byteSize": 14
                    }]
                }
            }),
        ))
        .await;
    assert_eq!(msg_resp.status(), StatusCode::ACCEPTED);

    // 3) Active (non-trashed) upload -> MUST remain untouched
    let sha_active = upload_test_asset(&app, "keep-active.txt", "text/plain", b"active").await;
    let up_active = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": primary_bot,
                "attachments": [{ "sha256": sha_active, "fileName": "keep-active.txt", "mimeType": "text/plain" }],
                "clientRequestId": "req-empty-trash-2"
            }),
        ))
        .await;
    assert_eq!(up_active.status(), StatusCode::CREATED);
    let entry_active = response_json(up_active).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 4) Archived entry via secondary bot deletion -> MUST remain untouched
    let sha_archived = upload_test_asset(&app, "sec-archived.txt", "text/plain", b"archived").await;
    let up_sec = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": sec_bot,
                "attachments": [{ "sha256": sha_archived, "fileName": "sec-archived.txt", "mimeType": "text/plain" }],
                "clientRequestId": "req-empty-trash-3"
            }),
        ))
        .await;
    assert_eq!(up_sec.status(), StatusCode::CREATED);
    let del_sec = app
        .send(json_req(
            "DELETE",
            &format!("/api/v0/bots/{sec_bot}"),
            json!({ "confirm": true }),
        ))
        .await;
    assert_eq!(del_sec.status(), StatusCode::OK);

    // Find the chat attachment library entry id
    let all_lib = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=all"))
            .await,
    )
    .await;
    let entry_chat = all_lib["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|it| it["fileName"] == "chat-img.png")
        .expect("chat attachment should be indexed in library")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Move both orphan direct upload and chat attachment to Trash
    for eid in [&entry_orphan, &entry_chat] {
        let r = app
            .send(json_req(
                "POST",
                &format!("/api/v0/library/entries/{eid}/trash"),
                json!({}),
            ))
            .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    // Confirm orphan blob file currently exists on disk
    let orphan_storage_path: String =
        sqlx::query_scalar("SELECT storage_path FROM assets WHERE sha256 = $1")
            .bind(&sha_orphan)
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    assert!(
        app.state
            .config
            .asset_root
            .join(&orphan_storage_path)
            .exists()
    );

    // Verify Trash has 2 entries before emptying
    let trash_before = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=trash"))
            .await,
    )
    .await;
    assert_eq!(trash_before["items"].as_array().unwrap().len(), 2);
    assert_eq!(trash_before["scopeCounts"]["trash"], 2);
    assert_eq!(trash_before["scopeCounts"]["archived"], 1);
    assert_eq!(trash_before["scopeCounts"]["all"], 1);

    // Call DELETE /api/v0/library/trash
    let empty_resp = app.send(empty_req("DELETE", "/api/v0/library/trash")).await;
    assert_eq!(empty_resp.status(), StatusCode::OK);
    let empty_body = response_json(empty_resp).await;
    assert_eq!(empty_body["ok"], true);
    assert_eq!(empty_body["deletedEntries"], 2);

    // Trash is now empty, active & archived entries remain untouched
    let trash_after = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=trash"))
            .await,
    )
    .await;
    assert_eq!(trash_after["items"].as_array().unwrap().len(), 0);
    assert_eq!(trash_after["scopeCounts"]["trash"], 0);
    assert_eq!(trash_after["scopeCounts"]["archived"], 1);
    assert_eq!(trash_after["scopeCounts"]["all"], 1);

    let active_after = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=all"))
            .await,
    )
    .await;
    assert_eq!(
        active_after["items"].as_array().unwrap()[0]["id"],
        entry_active
    );

    // Orphan asset deleted from DB & disk
    let orphan_asset: Option<String> =
        sqlx::query_scalar("SELECT sha256 FROM assets WHERE sha256 = $1")
            .bind(&sha_orphan)
            .fetch_optional(&app.state.pool)
            .await
            .unwrap();
    assert!(
        orphan_asset.is_none(),
        "Orphan trashed asset must be removed"
    );
    assert!(
        !app.state
            .config
            .asset_root
            .join(&orphan_storage_path)
            .exists(),
        "Orphan blob file must be deleted from disk"
    );

    // Chat-referenced asset is STILL preserved in DB & downloadable
    let chat_asset_dl = app
        .send(empty_req("GET", &format!("/api/v0/assets/{sha_chat}")))
        .await;
    assert_eq!(chat_asset_dl.status(), StatusCode::OK);

    // Calling DELETE /api/v0/library/trash again when empty is idempotent
    let second_empty = app.send(empty_req("DELETE", "/api/v0/library/trash")).await;
    assert_eq!(second_empty.status(), StatusCode::OK);
    let second_body = response_json(second_empty).await;
    assert_eq!(second_body["ok"], true);
    assert_eq!(second_body["deletedEntries"], 0);
}

#[tokio::test]
async fn single_entry_delete_works_for_any_trashed_file_and_preserves_chat_asset() {
    let app = personal_app_no_auth().await;

    let resp_primary = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Primary" }),
        ))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let body_primary = response_json(resp_primary).await;
    let primary_bot = Uuid::parse_str(body_primary["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_primary = Uuid::parse_str(body_primary["dmChannelId"].as_str().unwrap()).unwrap();

    // 1) Chat attachment
    let sha_chat =
        upload_test_asset(&app, "single-chat.png", "image/png", b"single-chat-img").await;
    let msg_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_primary}/messages"),
            json!({
                "content": "Single delete chat image",
                "clientId": "msg-single-del-1",
                "metadata": {
                    "attachments": [{
                        "sha256": sha_chat,
                        "fileName": "single-chat.png",
                        "mimeType": "image/png",
                        "byteSize": 15
                    }]
                }
            }),
        ))
        .await;
    assert_eq!(msg_resp.status(), StatusCode::ACCEPTED);

    // 2) Direct upload
    let sha_orphan =
        upload_test_asset(&app, "single-orphan.png", "image/png", b"single-orphan-img").await;
    let up_orphan = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": primary_bot,
                "attachments": [{ "sha256": sha_orphan, "fileName": "single-orphan.png", "mimeType": "image/png" }],
                "clientRequestId": "req-single-del-orphan"
            }),
        ))
        .await;
    assert_eq!(up_orphan.status(), StatusCode::CREATED);
    let entry_orphan = response_json(up_orphan).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let all_lib = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=all"))
            .await,
    )
    .await;
    let entry_chat = all_lib["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|it| it["fileName"] == "single-chat.png")
        .expect("chat attachment indexed")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Non-trashed entry MUST still be rejected with 409 library_delete_not_allowed
    let del_active = app
        .send(empty_req(
            "DELETE",
            &format!("/api/v0/library/entries/{entry_chat}"),
        ))
        .await;
    assert_eq!(del_active.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(del_active).await["error"]["code"],
        "library_delete_not_allowed"
    );

    // Move both to Trash
    for eid in [&entry_chat, &entry_orphan] {
        let r = app
            .send(json_req(
                "POST",
                &format!("/api/v0/library/entries/{eid}/trash"),
                json!({}),
            ))
            .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    // Both trashed items advertise canDeletePermanently = true
    let trash_list = response_json(
        app.send(empty_req("GET", "/api/v0/library/entries?scope=trash"))
            .await,
    )
    .await;
    let items = trash_list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["canDeletePermanently"], true);
    }

    // Delete single trashed chat attachment -> succeeds, asset stays preserved for chat history
    let del_chat = app
        .send(empty_req(
            "DELETE",
            &format!("/api/v0/library/entries/{entry_chat}"),
        ))
        .await;
    assert_eq!(del_chat.status(), StatusCode::OK);
    assert_eq!(response_json(del_chat).await["deleted"], true);

    let chat_asset_dl = app
        .send(empty_req("GET", &format!("/api/v0/assets/{sha_chat}")))
        .await;
    assert_eq!(chat_asset_dl.status(), StatusCode::OK);

    // Delete single trashed direct upload -> succeeds, orphan asset removed from DB & disk
    let orphan_storage_path: String =
        sqlx::query_scalar("SELECT storage_path FROM assets WHERE sha256 = $1")
            .bind(&sha_orphan)
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    let del_orphan = app
        .send(empty_req(
            "DELETE",
            &format!("/api/v0/library/entries/{entry_orphan}"),
        ))
        .await;
    assert_eq!(del_orphan.status(), StatusCode::OK);
    assert_eq!(response_json(del_orphan).await["deleted"], true);

    let orphan_asset: Option<String> =
        sqlx::query_scalar("SELECT sha256 FROM assets WHERE sha256 = $1")
            .bind(&sha_orphan)
            .fetch_optional(&app.state.pool)
            .await
            .unwrap();
    assert!(orphan_asset.is_none());
    assert!(
        !app.state
            .config
            .asset_root
            .join(&orphan_storage_path)
            .exists()
    );
}
