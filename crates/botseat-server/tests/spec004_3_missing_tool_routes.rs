//! Real PG17 integration tests for Spec 004.3 (7 newly wired built-in tools):
//! 1. `UninstallMcpServer`, `RenameMcpAccount`, `RemoveMcpAccount`, `SetMcpInstructions`
//!    (+ `GetMcpServerStatus` custom instructions echo, marketplace guard, enterprise guard,
//!    multi-account rename/remove, sole-account reset)
//! 2. `UploadFile`, `DownloadFile` over BOTH `POST /api/internal/tools/call` AND streaming
//!    `POST /api/internal/connector-transfer` against a real in-process WebDAV server +
//!    a mock Google Drive API server (Docs -> `.docx` export, `convertToGoogleFormat`, 64 MiB cap,
//!    Spec 017 `StorageBotGrant` default-deny & read/write enforcement)
//! 3. `RemapUserFormTargets` (`no_hold`, `unknown_fields`, canonical `{ targets: [{ fieldId, target: { kind, value } }] }`,
//!    single-use hold consumption, omitted-field drop, zero-plaintext enforcement)
//! 4. Subagent isolation & Spec 005.3 global `disabledTools` enforcement across both endpoints.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use botseat_core::AuthMode;
use botseat_core::enums::{PluginConnectionStatus, PluginInstallationStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, PluginInstallation};
use botseat_core::storage::{StorageBotGrant, StoragePermission};
use botseat_core::tool_contracts::CONNECTOR_TRANSFER_MAX_BYTES;
use botseat_db::Spec010PluginRepo;
use chrono::Utc;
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

fn internal_tool_req(
    app: &TestApp,
    bot_id: &str,
    channel_id: Option<&str>,
    tool_name: &str,
    args: Value,
) -> Request<Body> {
    let mut payload = json!({
        "toolName": tool_name,
        "botId": bot_id,
        "runOrigin": "user",
        "arguments": args,
    });
    if let Some(cid) = channel_id {
        payload["channelId"] = json!(cid);
    }
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(payload.to_string()))
        .unwrap()
}

fn connector_transfer_req(app: &TestApp, envelope: Value, raw_body: Vec<u8>) -> Request<Body> {
    let hdr = B64_URL.encode(serde_json::to_vec(&envelope).unwrap());
    Request::builder()
        .method("POST")
        .uri("/api/internal/connector-transfer")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("x-botseat-transfer", hdr)
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(raw_body))
        .unwrap()
}

// ----------------------------------------------------------------------------
// Minimal real RFC 4918 WebDAV test server (in-memory)
// ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct WebDavTestState {
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

async fn webdav_handler(
    State(state): State<WebDavTestState>,
    method: Method,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> Response {
    let path = uri.path().to_owned();
    match method.as_str() {
        "PUT" => {
            state
                .files
                .lock()
                .unwrap()
                .insert(path.clone(), body.to_vec());
            (StatusCode::CREATED, "").into_response()
        }
        "GET" => {
            let guard = state.files.lock().unwrap();
            if let Some(bytes) = guard.get(&path) {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/octet-stream")],
                    bytes.clone(),
                )
                    .into_response()
            } else {
                (StatusCode::NOT_FOUND, "not found").into_response()
            }
        }
        "PROPFIND" => {
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>{path}</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
            );
            (
                StatusCode::MULTI_STATUS,
                [(header::CONTENT_TYPE, "application/xml")],
                xml,
            )
                .into_response()
        }
        "MKCOL" => (StatusCode::CREATED, "").into_response(),
        _ => (StatusCode::METHOD_NOT_ALLOWED, "").into_response(),
    }
}

async fn spawn_webdav_server() -> (String, WebDavTestState) {
    let state = WebDavTestState::default();
    let app = Router::new()
        .route("/", any(webdav_handler))
        .route("/{*path}", any(webdav_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", addr.port()), state)
}

// ----------------------------------------------------------------------------
// Minimal mock Google Drive v3 API server (Docs -> .docx export + upload + size limit)
// ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct MockGoogleDriveState {
    uploaded_bodies: Arc<Mutex<Vec<String>>>,
}

async fn gd_file_meta(AxumPath(id): AxumPath<String>) -> Response {
    if id == "doc_123" {
        return axum::Json(json!({
            "id": "doc_123",
            "name": "Quarterly Plan",
            "mimeType": "application/vnd.google-apps.document",
            "webViewLink": "https://docs.google.com/document/d/doc_123/edit"
        }))
        .into_response();
    }
    if id == "uploaded_gd_1" {
        return axum::Json(json!({
            "id": "uploaded_gd_1",
            "name": "brief.docx",
            "mimeType": "application/vnd.google-apps.document",
            "webViewLink": "https://docs.google.com/document/d/uploaded_gd_1/edit"
        }))
        .into_response();
    }
    if id == "huge_999" {
        return axum::Json(json!({
            "id": "huge_999",
            "name": "huge.bin",
            "mimeType": "application/octet-stream",
            "size": (CONNECTOR_TRANSFER_MAX_BYTES + 1024).to_string()
        }))
        .into_response();
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

async fn gd_file_export(
    AxumPath(id): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    if id == "doc_123" {
        let mime = q
            .get("mimeType")
            .cloned()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime)],
            b"MOCK-DOCX-BYTES-SPEC0043".to_vec(),
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

async fn gd_file_get_or_meta(
    AxumPath(id): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    if q.get("alt").map(String::as_str) == Some("media") {
        if id == "huge_999" {
            let mut hdrs = HeaderMap::new();
            hdrs.insert(
                header::CONTENT_LENGTH,
                (CONNECTOR_TRANSFER_MAX_BYTES + 4096)
                    .to_string()
                    .parse()
                    .unwrap(),
            );
            return (StatusCode::OK, hdrs, Vec::<u8>::new()).into_response();
        }
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    gd_file_meta(AxumPath(id)).await
}

async fn gd_upload(State(state): State<MockGoogleDriveState>, body: axum::body::Bytes) -> Response {
    let text = String::from_utf8_lossy(&body).into_owned();
    state.uploaded_bodies.lock().unwrap().push(text.clone());
    let imported_as_doc = text.contains("application/vnd.google-apps.document");
    axum::Json(json!({
        "id": "uploaded_gd_1",
        "name": "brief.docx",
        "mimeType": if imported_as_doc {
            "application/vnd.google-apps.document"
        } else {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        },
        "size": "18"
    }))
    .into_response()
}

async fn spawn_mock_google_drive() -> (String, MockGoogleDriveState) {
    let state = MockGoogleDriveState::default();
    let app = Router::new()
        .route("/drive/v3/files/{id}", get(gd_file_get_or_meta))
        .route("/drive/v3/files/{id}/export", get(gd_file_export))
        .route("/upload/drive/v3/files", post(gd_upload))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", addr.port()), state)
}

#[tokio::test]
async fn mcp_management_tools_lifecycle_and_guards() {
    let app = personal_app_no_auth().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "McpBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Add a custom MCP server via AddMcpServer
    let added = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "AddMcpServer",
            json!({
                "name": "team-notes",
                "url": "http://127.0.0.1:19999/mcp"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(added["ok"], true);
    assert_eq!(added["server_id"], "mcp:team-notes");

    // 2. SetMcpInstructions sets custom instructions (bare server name `"team-notes"` also resolves)
    let set_inst = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SetMcpInstructions",
            json!({
                "server_id": "team-notes",
                "instructions": "Always tag entries with [botseat]."
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(set_inst["ok"], true);
    assert_eq!(set_inst["server_id"], "mcp:team-notes");
    assert_eq!(set_inst["cleared"], false);
    assert_eq!(
        set_inst["instructions"],
        "Always tag entries with [botseat]."
    );

    let status1 = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetMcpServerStatus",
            json!({ "server_id": "mcp:team-notes" }),
        ))
        .await,
    )
    .await;
    assert_eq!(status1["total"], 1);
    assert_eq!(
        status1["servers"][0]["instructions"],
        "Always tag entries with [botseat]."
    );

    // 3. Clearing instructions with empty string removes custom preference
    let clear_inst = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SetMcpInstructions",
            json!({
                "server_id": "mcp:team-notes",
                "instructions": "   "
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(clear_inst["cleared"], true);
    assert!(clear_inst["instructions"].is_null());

    // 4. Add a second account ("work") via AuthenticateMcpServer, then RenameMcpAccount with quoted label
    let auth_work = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "AuthenticateMcpServer",
            json!({
                "server_id": "mcp:team-notes",
                "account_label": "work"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(auth_work["ok"], true);

    let renamed = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RenameMcpAccount",
            json!({
                "server_id": "mcp:team-notes",
                "account_label": "account=\"work\"",
                "new_account_label": "  Team-Alpha "
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(renamed["ok"], true);
    assert_eq!(renamed["accountLabel"], "team-alpha");

    // Duplicate alias conflict -> 409 connection_alias_exists
    let dup_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RenameMcpAccount",
            json!({
                "server_id": "mcp:team-notes",
                "account_label": "team-alpha",
                "new_account_label": "default"
            }),
        ))
        .await;
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);

    // 5. RemoveMcpAccount on second account deletes it (`reset: false`), leaving `default`
    let rem_second = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemoveMcpAccount",
            json!({
                "server_id": "mcp:team-notes",
                "account_label": "team-alpha"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(rem_second["removed"], true);
    assert_eq!(rem_second["reset"], false);

    // 6. RemoveMcpAccount on sole remaining account resets it (`reset: true`, `needsAuth`)
    let rem_sole = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemoveMcpAccount",
            json!({
                "server_id": "mcp:team-notes",
                "account_label": "default"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(rem_sole["removed"], true);
    assert_eq!(rem_sole["reset"], true);
    assert_eq!(rem_sole["status"], "needsAuth");

    // 7. UninstallMcpServer removes the custom MCP server cleanly
    let uninstalled = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UninstallMcpServer",
            json!({ "server_id": "mcp:team-notes" }),
        ))
        .await,
    )
    .await;
    assert_eq!(uninstalled["ok"], true);
    assert_eq!(uninstalled["uninstalled"], true);

    // 8. Marketplace/installed plugin MUST be refused by UninstallMcpServer with 409 marketplace_plugin_required
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({
                "plugin_id": "pipedream:slack",
                "values": { "API_KEY": "secret" }
            }),
        ))
        .await,
    )
    .await;
    let refuse_marketplace = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UninstallMcpServer",
            json!({ "server_id": "pipedream:slack" }),
        ))
        .await;
    assert_eq!(refuse_marketplace.status(), StatusCode::CONFLICT);
    let err_body = response_json(refuse_marketplace).await;
    assert_eq!(err_body["error"]["code"], "marketplace_plugin_required");
}

#[tokio::test]
async fn upload_and_download_file_end_to_end_webdav_and_google_drive() {
    let app = personal_app_no_auth().await;
    let (webdav_url, webdav_state) = spawn_webdav_server().await;
    let (gd_url, gd_state) = spawn_mock_google_drive().await;

    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "DriveBot" }),
        ))
        .await,
    )
    .await;
    let bot_id_str = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let bot_id = Uuid::parse_str(&bot_id_str).unwrap();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();
    let owner_user_id = botseat_db::Spec005BotRepo::new(app.state.pool.clone())
        .get_bot(bot_id)
        .await
        .unwrap()
        .unwrap()
        .owner_user_id;

    let repo = Spec010PluginRepo::new(app.state.pool.clone());
    let now = Utc::now();

    // Seed webdav-nas connection (WITHOUT grant first -> default deny -> unknown_connection)
    let webdav_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: webdav_conn_id,
        plugin_key: "webdav-nas".to_owned(),
        account_label: "nas".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_user_id,
            "values": {
                "WEBDAV_BASE_URL": webdav_url,
                "WEBDAV_ROOT_PATH": "/"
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

    // Without StorageBotGrant -> UploadFile returns unknown_connection (default deny!)
    let denied_upload = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "UploadFile",
            json!({
                "connection": "webdav-nas",
                "sourcePath": "/workspace/report.txt",
                "contentBase64": B64_STD.encode(b"hello")
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(denied_upload["ok"], false);
    assert_eq!(denied_upload["outcome"]["kind"], "unknown_connection");

    // Grant Read + Write to DriveBot on webdav-nas
    repo.upsert_storage_bot_grant(&StorageBotGrant {
        connection_id: webdav_conn_id,
        bot_id,
        owner_user_id: owner_user_id.clone(),
        permissions: vec![
            StoragePermission::List,
            StoragePermission::Read,
            StoragePermission::Write,
        ],
        allowed_scopes: Vec::new(),
        require_write_approval: false,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // 1a. overwrite=true without Delete permission is rejected by Spec 017 grant guard
    let payload_bytes = b"Hello from Spec 004.3 binary transfer!".to_vec();
    let overwrite_denied = response_json(
        app.send(connector_transfer_req(
            &app,
            json!({
                "tool": "UploadFile",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "user",
                "arguments": {
                    "connection": "webdav-nas",
                    "sourcePath": "/workspace/report.txt",
                    "destination": { "path": "/reports", "name": "q4.txt", "overwrite": true }
                }
            }),
            payload_bytes.clone(),
        ))
        .await,
    )
    .await;
    assert_eq!(overwrite_denied["ok"], false);
    assert_eq!(overwrite_denied["outcome"]["kind"], "rejected");

    // 1b. Streaming binary UploadFile (overwrite=false) via POST /api/internal/connector-transfer
    let up_resp = app
        .send(connector_transfer_req(
            &app,
            json!({
                "tool": "UploadFile",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "user",
                "arguments": {
                    "connection": "webdav-nas",
                    "sourcePath": "/workspace/report.txt",
                    "destination": { "path": "/reports", "name": "q4.txt" }
                }
            }),
            payload_bytes.clone(),
        ))
        .await;
    assert_eq!(up_resp.status(), StatusCode::OK);
    let up_json = response_json(up_resp).await;
    assert_eq!(up_json["ok"], true, "webdav upload failed: {up_json}");
    assert_eq!(up_json["outcome"]["kind"], "uploaded");
    assert_eq!(up_json["outcome"]["name"], "q4.txt");
    assert_eq!(
        webdav_state.files.lock().unwrap().get("/reports/q4.txt"),
        Some(&payload_bytes)
    );

    // 2. Streaming binary DownloadFile via POST /api/internal/connector-transfer
    let dl_resp = app
        .send(connector_transfer_req(
            &app,
            json!({
                "tool": "DownloadFile",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "user",
                "arguments": {
                    "connection": "webdav-nas",
                    "source": { "path": "/reports/q4.txt" },
                    "destination": { "path": "/workspace/downloaded_q4.txt" }
                }
            }),
            Vec::new(),
        ))
        .await;
    assert_eq!(dl_resp.status(), StatusCode::OK);
    let meta_hdr = dl_resp
        .headers()
        .get("x-botseat-transfer-result")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let meta_val: Value = serde_json::from_slice(&B64_URL.decode(meta_hdr).unwrap()).unwrap();
    assert_eq!(meta_val["kind"], "downloaded");
    assert_eq!(meta_val["sizeBytes"], payload_bytes.len() as u64);
    let downloaded_body = axum::body::to_bytes(dl_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(downloaded_body.as_ref(), payload_bytes.as_slice());

    // 3. Direct /api/internal/tools/call DownloadFile also works cleanly
    let dl_direct = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "DownloadFile",
            json!({
                "connection": "webdav-nas",
                "source": { "path": "/reports/q4.txt" },
                "includeBase64": true
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(dl_direct["ok"], true, "direct download failed: {dl_direct}");
    assert_eq!(
        B64_STD
            .decode(dl_direct["contentBase64"].as_str().unwrap())
            .unwrap(),
        payload_bytes
    );

    // 4. Google Drive Docs -> .docx export, convertToGoogleFormat upload, and 64 MiB limit
    let gd_conn_id = new_uuid_v7();
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: "google-drive".to_owned(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: json!({"id": "google-drive"}),
        install_path: "builtin://google-drive".to_owned(),
        sha256: "gd-sha".to_owned(),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    repo.insert_connection(&PluginConnection {
        id: gd_conn_id,
        plugin_key: "google-drive".to_owned(),
        account_label: "work".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_user_id,
            "allowPrivateEndpoint": true,
            "values": {
                "GOOGLE_DRIVE_API_BASE": gd_url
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
    repo.set_connection_secrets(
        gd_conn_id,
        &app.state.config.auth_secret,
        &json!({
            "oauth": {
                "access_token": "mock-gd-token",
                "expires_at": (Utc::now() + chrono::Duration::hours(1)).to_rfc3339()
            }
        }),
    )
    .await
    .unwrap();
    repo.upsert_storage_bot_grant(&StorageBotGrant {
        connection_id: gd_conn_id,
        bot_id,
        owner_user_id: owner_user_id.clone(),
        permissions: vec![
            StoragePermission::List,
            StoragePermission::Read,
            StoragePermission::Write,
        ],
        allowed_scopes: Vec::new(),
        require_write_approval: false,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Google Docs auto-exports to .docx
    let gd_dl = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "DownloadFile",
            json!({
                "connection": "google-drive",
                "source": { "fileId": "doc_123" },
                "includeBase64": true
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(gd_dl["ok"], true, "google drive download failed: {gd_dl}");
    assert_eq!(gd_dl["outcome"]["name"], "Quarterly Plan.docx");
    assert_eq!(
        gd_dl["outcome"]["mimeType"],
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(
        B64_STD
            .decode(gd_dl["contentBase64"].as_str().unwrap())
            .unwrap(),
        b"MOCK-DOCX-BYTES-SPEC0043"
    );

    // Google Drive upload with explicit overwrite=false succeeds; overwrite=true is rejected
    let gd_up = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "UploadFile",
            json!({
                "connection": "google-drive",
                "sourcePath": "/workspace/brief.docx",
                "destination": { "convertToGoogleFormat": true, "overwrite": false },
                "contentBase64": B64_STD.encode(b"DOCX-CONTENT-12345")
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(gd_up["ok"], true, "google drive upload failed: {gd_up}");
    assert_eq!(
        gd_up["outcome"]["mimeType"],
        "application/vnd.google-apps.document"
    );
    assert_eq!(
        gd_up["outcome"]["webUrl"],
        "https://docs.google.com/document/d/uploaded_gd_1/edit"
    );
    assert!(
        gd_up["result"]
            .as_str()
            .unwrap_or("")
            .contains("link: https://docs.google.com/document/d/uploaded_gd_1/edit")
    );
    assert!(
        gd_state
            .uploaded_bodies
            .lock()
            .unwrap()
            .iter()
            .any(|b| b.contains("application/vnd.google-apps.document"))
    );

    let gd_overwrite_true = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "UploadFile",
            json!({
                "connection": "google-drive",
                "sourcePath": "/workspace/brief.docx",
                "destination": { "overwrite": true },
                "contentBase64": B64_STD.encode(b"DOCX-CONTENT-12345")
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(gd_overwrite_true["ok"], false);
    assert_eq!(gd_overwrite_true["outcome"]["kind"], "invalid_destination");

    // Spec 017 require_write_approval=true MUST fail closed on UploadFile
    repo.upsert_storage_bot_grant(&StorageBotGrant {
        connection_id: webdav_conn_id,
        bot_id,
        owner_user_id: owner_user_id.clone(),
        permissions: vec![
            StoragePermission::List,
            StoragePermission::Read,
            StoragePermission::Write,
        ],
        allowed_scopes: Vec::new(),
        require_write_approval: true,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let approval_blocked = response_json(
        app.send(connector_transfer_req(
            &app,
            json!({
                "tool": "UploadFile",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "user",
                "arguments": {
                    "connection": "webdav-nas",
                    "sourcePath": "/workspace/blocked.txt",
                    "destination": { "path": "/reports", "name": "blocked.txt" }
                }
            }),
            b"blocked".to_vec(),
        ))
        .await,
    )
    .await;
    assert_eq!(approval_blocked["ok"], false);
    assert_eq!(approval_blocked["outcome"]["kind"], "rejected");

    // Multi-account ambiguity (`ambiguous_connection`) & unauthenticated (`needs_auth`) checks
    let webdav_conn2_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: webdav_conn2_id,
        plugin_key: "webdav-nas".to_owned(),
        account_label: "backup".to_owned(),
        status: PluginConnectionStatus::NeedsAuth,
        config: json!({
            "ownerUserId": owner_user_id,
            "values": {
                "WEBDAV_BASE_URL": webdav_url,
                "WEBDAV_ROOT_PATH": "/"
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
    repo.upsert_storage_bot_grant(&StorageBotGrant {
        connection_id: webdav_conn2_id,
        bot_id,
        owner_user_id: owner_user_id.clone(),
        permissions: vec![StoragePermission::Read, StoragePermission::Write],
        allowed_scopes: Vec::new(),
        require_write_approval: false,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Selecting bare "webdav-nas" with two granted accounts returns ambiguous_connection
    let ambig = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "DownloadFile",
            json!({
                "connection": "webdav-nas",
                "source": { "path": "/reports/q4.txt" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(ambig["ok"], false);
    assert_eq!(ambig["outcome"]["kind"], "ambiguous_connection");

    // Selecting the NeedsAuth account explicitly returns needs_auth
    let needs_auth = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "DownloadFile",
            json!({
                "connection": "webdav-nas@backup",
                "source": { "path": "/reports/q4.txt" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(needs_auth["ok"], false);
    assert_eq!(needs_auth["outcome"]["kind"], "needs_auth");

    // Oversized remote download (> 64 MiB Content-Length) rejected immediately as too_large
    let gd_huge = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id_str,
            Some(&dm_id),
            "DownloadFile",
            json!({
                "connection": "google-drive",
                "source": { "fileId": "huge_999" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(gd_huge["ok"], false);
    assert_eq!(gd_huge["outcome"]["kind"], "too_large");
}

#[tokio::test]
async fn remap_user_form_targets_and_subagent_and_disabled_tool_guards() {
    let app = personal_app_no_auth().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "FormBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Without any user form -> no_hold
    let no_hold = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "otp", "target": { "kind": "ref", "value": "e1" } }]
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(no_hold["ok"], true);
    assert_eq!(no_hold["kind"], "no_hold");

    // 2. Request a user form with two fields (otp, pwd) and submit with a driver receipt holding both
    let form_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RequestUserForm",
            json!({
                "title": "Sign in",
                "instruction": "Enter OTP and password",
                "reason": "2FA login",
                "domain": "app.example.com",
                "fields": [
                    { "id": "otp", "label": "OTP", "type": "otp", "required": true, "secret": true, "target": "#old-otp" },
                    { "id": "pwd", "label": "Password", "type": "password", "required": true, "secret": true, "target": "#old-pwd" }
                ]
            }),
        ))
        .await,
    )
    .await;
    let msg_id = form_res["message"]["id"].as_str().unwrap().to_owned();

    let submit_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{msg_id}/user-form"),
            json!({
                "values": { "otp": "123456", "pwd": "TOP_SECRET_PASSWORD" },
                "driverReceipt": {
                    "submitted": false,
                    "fields": [
                        { "fieldId": "otp", "status": "held", "diagnostic": "target_not_found" },
                        { "fieldId": "pwd", "status": "held", "diagnostic": "target_not_found" }
                    ]
                }
            }),
        ))
        .await;
    assert_eq!(submit_resp.status(), StatusCode::OK);

    // 3. Rejects any attempt to smuggle a field value (400 user_form_invalid)
    let dirty_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "otp", "target": { "kind": "ref", "value": "e12" }, "value": "999999" }]
            }),
        ))
        .await;
    assert_eq!(dirty_resp.status(), StatusCode::BAD_REQUEST);

    // 3b. Rejects top-level `values` key smuggling on RemapUserFormTargets (400 user_form_invalid)
    let top_dirty_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "otp", "target": { "kind": "ref", "value": "e12" } }],
                "values": { "otp": "999999" }
            }),
        ))
        .await;
    assert_eq!(top_dirty_resp.status(), StatusCode::BAD_REQUEST);

    // 4. Unknown fieldId returns unknown_fields without consuming the hold
    let unknown = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "bogus", "target": { "kind": "selector", "value": "#x" } }]
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(unknown["kind"], "unknown_fields");
    assert_eq!(unknown["unknownFieldIds"], json!(["bogus"]));

    // 5. Valid remap of only `otp` marks `otp` remapped and drops omitted `pwd`; zero plaintext anywhere
    let remapped = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "otp", "target": { "kind": "ref", "value": "e12" } }]
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(remapped["ok"], true);
    assert_eq!(remapped["kind"], "remapped");
    assert_eq!(remapped["remappedFieldIds"], json!(["otp"]));
    assert_eq!(remapped["droppedFieldIds"], json!(["pwd"]));
    assert!(!remapped.to_string().contains("TOP_SECRET_PASSWORD"));
    assert!(!remapped.to_string().contains("123456"));

    // 6. Second call sees spent hold -> no_hold
    let second_call = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RemapUserFormTargets",
            json!({
                "targets": [{ "fieldId": "otp", "target": { "kind": "ref", "value": "e13" } }]
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(second_call["kind"], "no_hold");

    // 7. Subagent computerUse is refused from calling UploadFile / UninstallMcpServer / RemapUserFormTargets
    for tool in [
        "UninstallMcpServer",
        "RemapUserFormTargets",
        "UploadFile",
        "DownloadFile",
    ] {
        let sub_req = Request::builder()
            .method("POST")
            .uri("/api/internal/tools/call")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!(
                    "Bearer {}",
                    app.state.config.control_token.as_deref().unwrap_or("")
                ),
            )
            .body(Body::from(
                json!({
                    "toolName": tool,
                    "botId": bot_id,
                    "channelId": dm_id,
                    "runOrigin": "subagent",
                    "isSubagent": true,
                    "subagentType": "computerUse",
                    "arguments": {}
                })
                .to_string(),
            ))
            .unwrap();
        let body = response_json(app.send(sub_req).await).await;
        assert_eq!(
            body["ok"], false,
            "computerUse subagent must be refused for {tool}"
        );
        assert!(body["result"].as_str().unwrap_or("").contains("refused"));
    }

    // 7b. Subagent computerUse is also refused on POST /api/internal/connector-transfer (403)
    for tool in ["UploadFile", "DownloadFile"] {
        let sub_transfer = app
            .send(connector_transfer_req(
                &app,
                json!({
                    "tool": tool,
                    "botId": bot_id,
                    "channelId": dm_id,
                    "runOrigin": "subagent",
                    "isSubagent": true,
                    "subagentType": "computerUse",
                    "arguments": {}
                }),
                Vec::new(),
            ))
            .await;
        assert_eq!(
            sub_transfer.status(),
            StatusCode::FORBIDDEN,
            "computerUse subagent must be 403 on connector-transfer for {tool}"
        );
    }

    // 7c. Spec 005.3 global disabledToolIdentifiers blocks tools on BOTH endpoints (403 tool_disabled)
    let task_repo = botseat_db::TaskSettingsRepo::new(app.state.pool.clone());
    task_repo
        .save_task_configuration(&botseat_core::subagent::TaskConfiguration {
            disabled_tool_identifiers: Some(vec![
                "SET_MCP_INSTRUCTIONS".to_owned(),
                "UPLOAD_FILE".to_owned(),
            ]),
            ..Default::default()
        })
        .await
        .unwrap();

    let disabled_internal = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SetMcpInstructions",
            json!({ "server_id": "mcp:any", "instructions": "x" }),
        ))
        .await;
    assert_eq!(disabled_internal.status(), StatusCode::FORBIDDEN);

    let disabled_transfer = app
        .send(connector_transfer_req(
            &app,
            json!({
                "tool": "UploadFile",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "user",
                "arguments": { "connection": "webdav-nas", "sourcePath": "/workspace/x.txt" }
            }),
            b"x".to_vec(),
        ))
        .await;
    assert_eq!(disabled_transfer.status(), StatusCode::FORBIDDEN);

    // 8. Enterprise bot refused from UninstallMcpServer
    let ent_bot_uuid = new_uuid_v7();
    let now = Utc::now();
    botseat_db::Spec005BotRepo::new(app.state.pool.clone())
        .create_bot_with_dm(&botseat_core::models::Bot {
            id: ent_bot_uuid,
            owner_user_id: "ent-user".to_owned(),
            name: "EntBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: botseat_core::enums::BotStatus::Active,
            onboarding_status: "ready".to_owned(),
            space_type: SpaceType::Enterprise,
            enterprise_lifecycle: botseat_core::enums::EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "box".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "every_message".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let ent_resp = app
        .send(internal_tool_req(
            &app,
            &ent_bot_uuid.to_string(),
            None,
            "UninstallMcpServer",
            json!({ "server_id": "mcp:anything" }),
        ))
        .await;
    assert_eq!(ent_resp.status(), StatusCode::FORBIDDEN);
}
