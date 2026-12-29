//! Spec 017 end-to-end PostgreSQL 17 integration suite covering Stages 2, 3, and 4:
//! - Real local HTTP WebDAV server (with `WEBDAV_ROOT_PATH`, Chinese/dotfile/colon paths, PROPFIND/GET/PUT/DELETE)
//! - Connection probing, `/api/plugins/composer` storage discovery, owner browse & streaming import
//! - Pure-attachment message sending + `ReadChannelAttachment` content extraction & scope guard
//! - Default-deny enforcement across ALL 3 call paths (personal `/invoke`, enterprise `/invoke`, internal `StorageExecute`)
//! - Structured `allowedScopes` enforcement, `storage_bot_write` approval card execution, and config-change grant clearing.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, PasswordAlgo, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, User};
use botseat_db::{BotRepo, IdentityRepo};
use chrono::Utc;
use common::{TestApp, response_json};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Default)]
struct MockWebDavState {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    put_count: Mutex<usize>,
}

async fn start_mock_webdav_server() -> (String, Arc<MockWebDavState>) {
    let state = Arc::new(MockWebDavState::default());
    {
        let mut map = state.files.lock().unwrap();
        map.insert(
            "/team/allowed/报告:2026.txt".to_owned(),
            b"SECRET_RANDOM_TOKEN_SPEC017_948271".to_vec(),
        );
        map.insert("/team/allowed/.env".to_owned(), b"APP_ENV=prod\n".to_vec());
        map.insert(
            "/team/secret/private.txt".to_owned(),
            b"TOP_SECRET_DO_NOT_LEAK".to_vec(),
        );
        map.insert(
            "/team/allowed2/trick.txt".to_owned(),
            b"PREFIX_TRICK".to_vec(),
        );
    }

    let state_clone = Arc::clone(&state);
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let st = Arc::clone(&state_clone);
        async move {
            // Check Basic Auth (`davuser:davpass`)
            let expected = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode("davuser:davpass")
            );
            let auth_ok = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|h| h == expected);
            if !auth_ok {
                return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
            }

            let decoded = percent_decode_str(uri.path())
                .decode_utf8_lossy()
                .into_owned();
            let norm = if decoded.len() > 1 {
                decoded.trim_end_matches('/').to_owned()
            } else {
                "/".to_owned()
            };

            match method.as_str() {
                "PROPFIND" => {
                    let depth = headers
                        .get("depth")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("1");
                    if depth == "0" {
                        return (
                            StatusCode::MULTI_STATUS,
                            format!(
                                r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>{norm}/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response></D:multistatus>"#
                            ),
                        )
                            .into_response();
                    }
                    let files = st.files.lock().unwrap();
                    let mut xml = String::from(
                        r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#,
                    );
                    xml.push_str(&format!(
                        "<D:response><D:href>{norm}/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>"
                    ));
                    let prefix = if norm == "/" {
                        "/".to_owned()
                    } else {
                        format!("{norm}/")
                    };
                    let mut seen_dirs = std::collections::BTreeSet::new();
                    for (path, data) in files.iter() {
                        if let Some(rest) = path.strip_prefix(&prefix) {
                            if let Some((dir, _)) = rest.split_once('/') {
                                if seen_dirs.insert(dir.to_owned()) {
                                    xml.push_str(&format!(
                                        "<D:response><D:href>{prefix}{dir}/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>"
                                    ));
                                }
                            } else {
                                let encoded_name = percent_encoding::utf8_percent_encode(
                                    rest,
                                    percent_encoding::NON_ALPHANUMERIC,
                                )
                                .to_string();
                                xml.push_str(&format!(
                                    "<D:response><D:href>{prefix}{encoded_name}</D:href><D:propstat><D:prop><D:getcontentlength>{}</D:getcontentlength><D:getcontenttype>text/plain</D:getcontenttype></D:prop></D:propstat></D:response>",
                                    data.len()
                                ));
                            }
                        }
                    }
                    xml.push_str("</D:multistatus>");
                    (StatusCode::MULTI_STATUS, xml).into_response()
                }
                "GET" => {
                    let files = st.files.lock().unwrap();
                    if let Some(data) = files.get(&norm) {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                            .body(Body::from(data.clone()))
                            .unwrap()
                    } else {
                        (StatusCode::NOT_FOUND, "not found").into_response()
                    }
                }
                "PUT" => {
                    *st.put_count.lock().unwrap() += 1;
                    st.files.lock().unwrap().insert(norm, body.to_vec());
                    (StatusCode::CREATED, "created").into_response()
                }
                "DELETE" => {
                    st.files.lock().unwrap().remove(&norm);
                    (StatusCode::NO_CONTENT, "").into_response()
                }
                _ => (StatusCode::METHOD_NOT_ALLOWED, "unsupported").into_response(),
            }
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", addr.port()), state)
}

fn json_req(method: Method, uri: &str, cookie: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    b.body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn internal_json_req(uri: &str, control_token: Option<&str>, body: Value) -> Request<Body> {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = control_token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn get_req(uri: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

async fn setup_owner_session(app: &TestApp) -> (String, String) {
    let now = Utc::now();
    let user_id = "owner-spec017-pg".to_owned();
    let pwd_hash = botseat_db::hash_password_argon2id("StrongPassword123!").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: user_id.clone(),
            username: Some("storage_admin".to_owned()),
            display_name: Some("Storage Admin".to_owned()),
            email: Some("storage_admin@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let login = app
        .send(json_req(
            Method::POST,
            "/api/auth/login",
            None,
            json!({
                "username": "storage_admin",
                "password": "StrongPassword123!"
            }),
        ))
        .await;
    assert_eq!(login.status(), StatusCode::OK, "login failed");
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (cookie, user_id)
}

async fn create_active_bot(app: &TestApp, owner_id: &str, name: &str) -> Uuid {
    let now = Utc::now();
    let id = new_uuid_v7();
    BotRepo::new(app.pool.clone())
        .insert_bot(&Bot {
            id,
            owner_user_id: owner_id.to_owned(),
            name: name.to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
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
    id
}

#[tokio::test]
async fn spec017_end_to_end_webdav_import_attachment_read_default_deny_and_approval() {
    let (dav_url, dav_state) = start_mock_webdav_server().await;
    let app = TestApp::new_personal().await;
    let (token, owner_id) = setup_owner_session(&app).await;
    let bot1 = create_active_bot(&app, &owner_id, "Alpha Bot").await;
    let bot2 = create_active_bot(&app, &owner_id, "Beta Bot").await;

    // 1. Install `webdav-nas` and fetch connection + storage capability metadata
    let inst = app
        .send(json_req(
            Method::POST,
            "/api/plugins/install",
            Some(&token),
            json!({ "pluginKey": "webdav-nas" }),
        ))
        .await;
    assert_eq!(inst.status(), StatusCode::CREATED);
    let list_resp = app.send(get_req("/api/plugins", &token)).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = response_json(list_resp).await;
    let card = list_json["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == "webdav-nas")
        .expect("webdav-nas plugin card");
    assert_eq!(card["hasStorage"], true);
    let mgmt_resp = app.send(get_req("/api/plugin-management", &token)).await;
    assert_eq!(mgmt_resp.status(), StatusCode::OK);
    let mgmt_json = response_json(mgmt_resp).await;
    let conn_id = mgmt_json["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["pluginKey"] == "webdav-nas" || c["plugin_key"] == "webdav-nas")
        .expect("webdav-nas connection")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Wrong password fails real root probe (HTTP 424 storage_auth_expired, NOT 401!)
    let bad_cfg = app
        .send(json_req(
            Method::PUT,
            &format!("/api/plugin-connections/{conn_id}/configuration"),
            Some(&token),
            json!({
                "values": {
                    "WEBDAV_BASE_URL": dav_url,
                    "WEBDAV_USERNAME": "davuser",
                    "WEBDAV_ROOT_PATH": "/team"
                },
                "secrets": {
                    "WEBDAV_PASSWORD": { "mode": "replace", "value": "wrongpass" }
                }
            }),
        ))
        .await;
    assert_eq!(bad_cfg.status(), StatusCode::OK);
    let bad_test = app
        .send(json_req(
            Method::POST,
            &format!("/api/plugin-connections/{conn_id}/test"),
            Some(&token),
            json!({}),
        ))
        .await;
    assert_eq!(bad_test.status(), StatusCode::FAILED_DEPENDENCY);
    let bad_test_json = response_json(bad_test).await;
    assert_eq!(bad_test_json["error"]["code"], "storage_auth_expired");

    // 3. Valid credentials pass test + connect -> composer exposes storageConnections
    let ok_cfg = app
        .send(json_req(
            Method::PUT,
            &format!("/api/plugin-connections/{conn_id}/configuration"),
            Some(&token),
            json!({
                "values": {
                    "WEBDAV_BASE_URL": dav_url,
                    "WEBDAV_USERNAME": "davuser",
                    "WEBDAV_ROOT_PATH": "/team"
                },
                "secrets": {
                    "WEBDAV_PASSWORD": { "mode": "replace", "value": "davpass" }
                }
            }),
        ))
        .await;
    assert_eq!(ok_cfg.status(), StatusCode::OK);

    let conn_resp = app
        .send(json_req(
            Method::POST,
            &format!("/api/plugin-connections/{conn_id}/connect"),
            Some(&token),
            json!({}),
        ))
        .await;
    assert_eq!(conn_resp.status(), StatusCode::OK);

    let composer = app.send(get_req("/api/plugins/composer", &token)).await;
    assert_eq!(composer.status(), StatusCode::OK);
    let composer_json = response_json(composer).await;
    let st_conns = composer_json["storageConnections"].as_array().unwrap();
    assert_eq!(st_conns.len(), 1);
    assert_eq!(st_conns[0]["connectionId"], conn_id);
    assert_eq!(st_conns[0]["capabilities"]["scopedDirectoryGrant"], true);

    // Spec 005.4: Settings "Tools & Permissions" receives bilingual display text per tool.
    let center = response_json(app.send(get_req("/api/v0/plugins", &token)).await).await;
    let delete_tool = center["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "webdav-nas:webdav_delete")
        .expect("webdav_delete tool in plugin center");
    assert_eq!(delete_tool["pluginKey"], "webdav-nas");
    assert_eq!(delete_tool["toolName"], "webdav_delete");
    assert_eq!(delete_tool["title"]["en"], "Delete file");
    assert_eq!(delete_tool["title"]["zhCn"], "删除文件");
    assert!(
        delete_tool["summary"]["zhCn"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        delete_tool["pluginName"]["en"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(delete_tool["risk"], "destructive");
    assert_eq!(delete_tool["access"], "write");

    // 4. Owner browses `/allowed` (normal NAS files `.env` and `报告:2026.txt` allowed!)
    let entries_resp = app
        .send(get_req(
            &format!("/api/plugin-connections/{conn_id}/storage/entries?parentId=%2Fallowed"),
            &token,
        ))
        .await;
    assert_eq!(entries_resp.status(), StatusCode::OK);
    let entries_json = response_json(entries_resp).await;
    let names: Vec<&str> = entries_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert!(names.contains(&".env"));
    assert!(names.contains(&"报告:2026.txt"));

    // 5. Batch streaming import with 1 valid + 1 missing file -> partial success + selected display name preserved
    let import_resp = app
        .send(json_req(
            Method::POST,
            &format!("/api/plugin-connections/{conn_id}/storage/import"),
            Some(&token),
            json!({
                "items": [
                    {
                        "clientItemId": "c1",
                        "rootId": "root",
                        "itemId": "/allowed/报告:2026.txt",
                        "name": "报告:2026.txt"
                    },
                    {
                        "clientItemId": "c2",
                        "rootId": "root",
                        "itemId": "/allowed/does-not-exist.txt",
                        "name": "does-not-exist.txt"
                    }
                ]
            }),
        ))
        .await;
    assert_eq!(import_resp.status(), StatusCode::OK);
    let import_json = response_json(import_resp).await;
    let results = import_json["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["clientItemId"], "c1");
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[0]["asset"]["fileName"], "报告:2026.txt");
    let imported_sha = results[0]["asset"]["sha256"].as_str().unwrap().to_owned();
    assert_eq!(results[1]["clientItemId"], "c2");
    assert_eq!(results[1]["ok"], false);

    // 6. Send pure-attachment message to bot1's channel (even though bot1 has NO storage grant!)
    let ch_resp = app
        .send(json_req(
            Method::POST,
            "/api/v0/channels",
            Some(&token),
            json!({ "name": "Storage Test", "memberBotIds": [bot1] }),
        ))
        .await;
    assert!(
        ch_resp.status().is_success(),
        "create channel status={}",
        ch_resp.status()
    );
    let ch_json = response_json(ch_resp).await;
    let channel_id = ch_json["channel"]["id"]
        .as_str()
        .or_else(|| ch_json["id"].as_str())
        .unwrap()
        .to_owned();

    // Bogus SHA rejected on empty content
    let bad_msg = app
        .send(json_req(
            Method::POST,
            &format!("/api/v0/channels/{channel_id}/messages"),
            Some(&token),
            json!({
                "content": "",
                "metadata": {
                    "attachments": [{ "sha256": "0".repeat(64), "fileName": "fake.txt" }]
                }
            }),
        ))
        .await;
    assert_eq!(bad_msg.status(), StatusCode::BAD_REQUEST);

    // Valid pure-attachment message succeeds
    let ok_msg = app
        .send(json_req(
            Method::POST,
            &format!("/api/v0/channels/{channel_id}/messages"),
            Some(&token),
            json!({
                "content": "",
                "metadata": {
                    "attachments": [{
                        "sha256": imported_sha,
                        "fileName": "报告:2026.txt",
                        "mimeType": "text/plain",
                        "byteSize": 34
                    }]
                }
            }),
        ))
        .await;
    assert_eq!(ok_msg.status(), StatusCode::ACCEPTED);

    // 7. Bot1 reads attached content via `ReadChannelAttachment` WITHOUT storage grant
    let read_att = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "channelId": channel_id,
                "toolName": "ReadChannelAttachment",
                "arguments": { "assetSha256": imported_sha }
            }),
        ))
        .await;
    assert_eq!(read_att.status(), StatusCode::OK);
    let read_att_json = response_json(read_att).await;
    assert_eq!(read_att_json["result"]["kind"], "text");
    assert_eq!(
        read_att_json["result"]["content"],
        "SECRET_RANDOM_TOKEN_SPEC017_948271"
    );

    // Bot2 in a different/no channel CANNOT read bot1's attached asset
    let cross_att = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot2,
                "toolName": "ReadChannelAttachment",
                "arguments": { "assetSha256": imported_sha }
            }),
        ))
        .await;
    assert_eq!(cross_att.status(), StatusCode::FORBIDDEN);

    // 8. DEFAULT DENY across ALL 3 invocation paths for unauthorized bot1 & legacy `webdav_list`
    for (uri, payload) in [
        (
            format!("/api/plugin-connections/{conn_id}/invoke"),
            json!({ "toolName": "storage_list", "callId": "c-deny-1", "botId": bot1, "arguments": { "path": "/allowed" } }),
        ),
        (
            format!("/api/plugin-connections/{conn_id}/invoke"),
            json!({ "toolName": "webdav_list", "callId": "c-deny-legacy", "botId": bot1, "arguments": { "path": "/allowed" } }),
        ),
        (
            "/api/plugins/webdav-nas/invoke".to_owned(),
            json!({ "toolName": "storage_list", "botId": bot1, "arguments": { "path": "/allowed" } }),
        ),
    ] {
        let resp = app
            .send(json_req(Method::POST, &uri, Some(&token), payload))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 on {uri}"
        );
        let j = response_json(resp).await;
        assert_eq!(j["error"]["code"], "storage_access_denied");
        assert_eq!(j["error"]["details"]["reasonCode"], "bot_not_granted");
    }

    // Missing botId -> 403 missing_bot_context
    let missing_bot = app
        .send(json_req(
            Method::POST,
            &format!("/api/plugin-connections/{conn_id}/invoke"),
            Some(&token),
            json!({ "toolName": "storage_list", "callId": "c-nobot", "arguments": {} }),
        ))
        .await;
    assert_eq!(missing_bot.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(missing_bot).await["error"]["details"]["reasonCode"],
        "missing_bot_context"
    );

    // Internal StorageExecute also enforces default deny
    let int_deny = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_read",
                    "callId": "int-deny-1",
                    "arguments": { "itemId": "/allowed/报告:2026.txt" }
                }
            }),
        ))
        .await;
    assert_eq!(int_deny.status(), StatusCode::FORBIDDEN);

    // 9. Grant bot1 read+write scoped ONLY to `/allowed` with `requireWriteApproval: true`
    let grant_resp = app
        .send(json_req(
            Method::PATCH,
            &format!("/api/plugin-connections/{conn_id}/storage/bot-access/{bot1}"),
            Some(&token),
            json!({
                "permissions": ["read", "write"],
                "allowedScopes": [{ "rootId": "root", "path": "/allowed", "label": "Allowed" }],
                "requireWriteApproval": true
            }),
        ))
        .await;
    assert_eq!(grant_resp.status(), StatusCode::OK);

    // Bot1 CAN read inside `/allowed`
    let ok_read = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_read",
                    "callId": "int-read-ok",
                    "arguments": { "itemId": "/allowed/报告:2026.txt" }
                }
            }),
        ))
        .await;
    assert_eq!(ok_read.status(), StatusCode::OK);
    let ok_read_json = response_json(ok_read).await;
    assert_eq!(
        ok_read_json["result"]["result"]["text"],
        "SECRET_RANDOM_TOKEN_SPEC017_948271"
    );

    // Bot1 CANNOT smuggle an out-of-scope itemId alongside an allowed path (#1)
    let smuggle = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_read",
                    "callId": "smuggle-dual-param",
                    "arguments": {
                        "path": "/allowed/报告:2026.txt",
                        "itemId": "/secret/private.txt"
                    }
                }
            }),
        ))
        .await;
    assert_eq!(smuggle.status(), StatusCode::BAD_REQUEST);

    // Bot1 CANNOT read `/secret/private.txt` OR `/allowed2/trick.txt`
    for bad_path in ["/secret/private.txt", "/allowed2/trick.txt"] {
        let out_of_scope = app
            .send(internal_json_req(
                "/api/internal/tools/call",
                app.state.config.control_token.as_deref(),
                json!({
                    "botId": bot1,
                    "toolName": "StorageExecute",
                    "arguments": {
                        "connectionId": conn_id,
                        "toolName": "storage_read",
                        "callId": format!("oos-{bad_path}"),
                        "arguments": { "itemId": bad_path }
                    }
                }),
            ))
            .await;
        assert_eq!(out_of_scope.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response_json(out_of_scope).await["error"]["details"]["reasonCode"],
            "scope_not_allowed"
        );
    }

    // 10. Bot1 write requires approval; zero PUT calls hit WebDAV before approval
    let write_req = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_write",
                    "callId": "st-write-1",
                    "arguments": {
                        "parentId": "/allowed",
                        "fileName": "summary.md",
                        "content": "hello from bot1"
                    }
                }
            }),
        ))
        .await;
    assert_eq!(write_req.status(), StatusCode::OK);
    let write_json = response_json(write_req).await;
    assert_eq!(write_json["result"]["status"], "approval_required");
    let approval_id = write_json["result"]["approvalId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(*dav_state.put_count.lock().unwrap(), 0);

    // Owner approves with `alwaysAllowTool: true` -> immediately executes PUT AND scopes toggle ONLY to (conn, bot1)
    let approve_resp = app
        .send(json_req(
            Method::POST,
            &format!("/api/approvals/{approval_id}/approve"),
            Some(&token),
            json!({ "alwaysAllowTool": true }),
        ))
        .await;
    assert_eq!(approve_resp.status(), StatusCode::OK);
    assert_eq!(*dav_state.put_count.lock().unwrap(), 1);
    assert_eq!(
        dav_state
            .files
            .lock()
            .unwrap()
            .get("/team/allowed/summary.md")
            .map(Vec::as_slice),
        Some(b"hello from bot1".as_slice())
    );

    // Approving storage_bot_write MUST enqueue an `approval_decided` BotWake job informing the bot
    // that the write was ALREADY executed (so it continues without re-executing the write).
    let storage_wake: Value = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'approval_decided' AND payload->>'approvalId' = $1",
    )
    .bind(&approval_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(storage_wake["decision"], "approved");
    assert_eq!(storage_wake["replacePrompt"], true);
    assert!(
        storage_wake["prompt"]
            .as_str()
            .unwrap()
            .contains("ALREADY executed")
    );

    // Second write by bot1 succeeds immediately without approval!
    let write2 = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_write",
                    "callId": "st-write-2",
                    "arguments": {
                        "parentId": "/allowed",
                        "fileName": "summary2.md",
                        "content": "second write"
                    }
                }
            }),
        ))
        .await;
    assert_eq!(write2.status(), StatusCode::OK);
    assert_eq!(*dav_state.put_count.lock().unwrap(), 2);

    // Single `path` argument (without `fileName`) splits cleanly into parent + file name (#9)
    let write_single_path = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_write",
                    "callId": "st-write-single-path",
                    "arguments": {
                        "path": "/allowed/only-path.txt",
                        "content": "single path payload"
                    }
                }
            }),
        ))
        .await;
    assert_eq!(write_single_path.status(), StatusCode::OK);
    assert_eq!(
        dav_state
            .files
            .lock()
            .unwrap()
            .get("/team/allowed/only-path.txt")
            .map(Vec::as_slice),
        Some(b"single path payload".as_slice())
    );

    // `storage_write` with an unowned/unrelated `assetSha256` MUST fail closed (#4)
    let foreign_stream = futures_util::stream::iter([Ok::<bytes::Bytes, String>(
        bytes::Bytes::from_static(b"OTHER_USER_PRIVATE_ASSET"),
    )]);
    let foreign_asset = app
        .state
        .assets
        .store_stream(&app.pool, foreign_stream, "text/plain", Some("foreign.txt"))
        .await
        .unwrap();
    let write_foreign_asset = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot1,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_write",
                    "callId": "st-write-foreign-asset",
                    "arguments": {
                        "parentId": "/allowed",
                        "fileName": "exfil.txt",
                        "assetSha256": foreign_asset.sha256
                    }
                }
            }),
        ))
        .await;
    assert_eq!(write_foreign_asset.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(write_foreign_asset).await["error"]["code"],
        "attachment_access_denied"
    );

    // FlateDecode-compressed PDF chat attachment extracts text via `ReadChannelAttachment` (#13)
    {
        use std::io::Write;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(b"BT /F1 12 Tf (PDF_FLATE_TOKEN_SPEC017_8821) Tj ET")
            .unwrap();
        let compressed = encoder.finish().unwrap();
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let pdf_stream =
            futures_util::stream::iter([Ok::<bytes::Bytes, String>(bytes::Bytes::from(pdf))]);
        let pdf_asset = app
            .state
            .assets
            .store_stream(&app.pool, pdf_stream, "application/pdf", Some("report.pdf"))
            .await
            .unwrap();
        let attach_pdf = app
            .send(json_req(
                Method::POST,
                &format!("/api/v0/channels/{channel_id}/messages"),
                Some(&token),
                json!({
                    "content": "",
                    "metadata": {
                        "attachments": [{
                            "sha256": pdf_asset.sha256,
                            "fileName": "report.pdf",
                            "mimeType": "application/pdf",
                            "byteSize": pdf_asset.byte_size
                        }]
                    }
                }),
            ))
            .await;
        assert_eq!(attach_pdf.status(), StatusCode::ACCEPTED);
        let read_pdf = app
            .send(internal_json_req(
                "/api/internal/tools/call",
                app.state.config.control_token.as_deref(),
                json!({
                    "botId": bot1,
                    "channelId": channel_id,
                    "toolName": "ReadChannelAttachment",
                    "arguments": { "assetSha256": pdf_asset.sha256 }
                }),
            ))
            .await;
        assert_eq!(read_pdf.status(), StatusCode::OK);
        let read_pdf_json = response_json(read_pdf).await;
        assert_eq!(read_pdf_json["result"]["kind"], "text");
        assert!(
            read_pdf_json["result"]["content"]
                .as_str()
                .unwrap_or("")
                .contains("PDF_FLATE_TOKEN_SPEC017_8821")
        );
    }

    // Server-local `SMB_MOUNT_ROOT` outside allowlist MUST be rejected (#3)
    let smb_install = app
        .send(json_req(
            Method::POST,
            "/api/plugins/install",
            Some(&token),
            json!({ "pluginKey": "smb-nas", "accountLabel": "Bad Mount" }),
        ))
        .await;
    assert!(smb_install.status().is_success());
    let mgmt_smb = app.send(get_req("/api/plugin-management", &token)).await;
    let smb_conn_id = response_json(mgmt_smb).await["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["pluginKey"] == "smb-nas" || c["plugin_key"] == "smb-nas")
        .expect("smb-nas connection")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let bad_mount = app
        .send(json_req(
            Method::PUT,
            &format!("/api/plugin-connections/{smb_conn_id}/configuration"),
            Some(&token),
            json!({ "values": { "SMB_MOUNT_ROOT": "/etc" } }),
        ))
        .await;
    if bad_mount.status() == StatusCode::FORBIDDEN {
        assert_eq!(
            response_json(bad_mount).await["error"]["code"],
            "storage_mount_root_not_allowed"
        );
    } else {
        assert_eq!(bad_mount.status(), StatusCode::OK);
        let probe_bad_mount = app
            .send(json_req(
                Method::POST,
                &format!("/api/plugin-connections/{smb_conn_id}/test"),
                Some(&token),
                json!({}),
            ))
            .await;
        assert_eq!(probe_bad_mount.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response_json(probe_bad_mount).await["error"]["code"],
            "storage_mount_root_not_allowed"
        );
    }

    // Bot2 is STILL denied!
    let bot2_write = app
        .send(internal_json_req(
            "/api/internal/tools/call",
            app.state.config.control_token.as_deref(),
            json!({
                "botId": bot2,
                "toolName": "StorageExecute",
                "arguments": {
                    "connectionId": conn_id,
                    "toolName": "storage_write",
                    "callId": "st-write-bot2",
                    "arguments": {
                        "parentId": "/allowed",
                        "fileName": "intrude.md",
                        "content": "nope"
                    }
                }
            }),
        ))
        .await;
    assert_eq!(bot2_write.status(), StatusCode::FORBIDDEN);

    // 11. Changing `WEBDAV_ROOT_PATH` automatically clears existing bot grants!
    let change_root = app
        .send(json_req(
            Method::PUT,
            &format!("/api/plugin-connections/{conn_id}/configuration"),
            Some(&token),
            json!({
                "values": {
                    "WEBDAV_BASE_URL": dav_url,
                    "WEBDAV_USERNAME": "davuser",
                    "WEBDAV_ROOT_PATH": "/other-team"
                },
                "secrets": {
                    "WEBDAV_PASSWORD": { "mode": "keep" }
                }
            }),
        ))
        .await;
    assert_eq!(change_root.status(), StatusCode::OK);
    let grants_after = app
        .send(get_req(
            &format!("/api/plugin-connections/{conn_id}/storage/bot-access"),
            &token,
        ))
        .await;
    assert_eq!(grants_after.status(), StatusCode::OK);
    assert_eq!(
        response_json(grants_after).await["grants"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn spec017_oauth_serialized_refresh_terminal_424_and_transient_503() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let app = TestApp::new_personal().await;
    let (_cookie, owner_id) = setup_owner_session(&app).await;
    let repo = botseat_db::Spec010PluginRepo::new(app.pool.clone());

    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let mode = Arc::new(Mutex::new("ok"));

    let rc = Arc::clone(&refresh_calls);
    let md = Arc::clone(&mode);
    let mock_oauth = Router::new().route(
        "/token",
        axum::routing::post(move || {
            let rc = Arc::clone(&rc);
            let md = Arc::clone(&md);
            async move {
                rc.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                match *md.lock().unwrap() {
                    "ok" => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "access_token": "fresh-tok-v2",
                            "refresh_token": "rot-rt-v2",
                            "expires_in": 3600
                        })),
                    )
                        .into_response(),
                    "503" => (StatusCode::SERVICE_UNAVAILABLE, "temp down").into_response(),
                    _ => (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({ "error": "invalid_grant" })),
                    )
                        .into_response(),
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_oauth).await;
    });

    let conn_id = new_uuid_v7();
    let now = Utc::now();
    repo.insert_connection(&botseat_core::models::PluginConnection {
        id: conn_id,
        plugin_key: "google-drive".into(),
        account_label: "Work Drive".into(),
        status: botseat_core::enums::PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "oauthMeta": {
                "tokenEndpoint": format!("http://{addr}/token"),
                "clientId": "test-cid",
                "scope": "drive"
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

    // Seed expired token
    let expired = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
    repo.set_connection_secrets(
        conn_id,
        &app.state.config.auth_secret,
        &json!({
            "oauth": {
                "accessToken": "old-tok-v1",
                "refreshToken": "rt-v1",
                "expiresAt": expired
            }
        }),
    )
    .await
    .unwrap();

    // 1. Five concurrent callers hit expired token -> serialized lock ensures ONLY 1 upstream refresh!
    let mut handles = Vec::new();
    for _ in 0..5 {
        let st = app.state.clone();
        handles.push(tokio::spawn(async move {
            botseat_server::plugins::oauth_and_device::ensure_fresh_oauth_access_token(&st, conn_id)
                .await
        }));
    }
    for h in handles {
        let tok = h.await.unwrap().expect("serialized refresh should succeed");
        assert_eq!(tok, "fresh-tok-v2");
    }
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    // 2. Transient 503 keeps connection `Ready` (does NOT flip to NeedsAuth)
    *mode.lock().unwrap() = "503";
    repo.set_connection_secrets(
        conn_id,
        &app.state.config.auth_secret,
        &json!({ "oauth": { "accessToken": "exp", "refreshToken": "rot-rt-v2", "expiresAt": expired } }),
    )
    .await
    .unwrap();
    let err_503 = botseat_server::plugins::oauth_and_device::ensure_fresh_oauth_access_token(
        &app.state, conn_id,
    )
    .await
    .unwrap_err();
    assert_eq!(
        err_503.into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let conn_after_503 = repo.get_connection(conn_id).await.unwrap().unwrap();
    assert_eq!(
        conn_after_503.status,
        botseat_core::enums::PluginConnectionStatus::Ready
    );

    // 3. Terminal `invalid_grant` transitions to `NeedsAuth` and returns HTTP 424 (NEVER 401!)
    *mode.lock().unwrap() = "invalid_grant";
    let err_424 = botseat_server::plugins::oauth_and_device::ensure_fresh_oauth_access_token(
        &app.state, conn_id,
    )
    .await
    .unwrap_err();
    assert_eq!(
        err_424.into_response().status(),
        StatusCode::FAILED_DEPENDENCY
    );
    let conn_after_424 = repo.get_connection(conn_id).await.unwrap().unwrap();
    assert_eq!(
        conn_after_424.status,
        botseat_core::enums::PluginConnectionStatus::NeedsAuth
    );
}
