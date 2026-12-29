//! Spec 010.4 PG17 integration tests:
//! - Bitwarden / Vaultwarden real pure-Rust KDF + EncString Type 2 decryption + TOTP + `/api/sync`
//! - 1Password Connect Server REST + Service Account `op` CLI verification, search, and approved read
//! - `GetCredentialProviderStatus` (provider-neutral counts only, zero secrets/titles/IDs)
//! - `ListCredentials` (unified non-secret search across Bitwarden & 1Password)
//! - `RequestCredentialReadApproval` (creates PG17 approval + DM card) & `ReadCredential`
//!   (single/multi-field atomic consume, 403 on unapproved/denied/reused/wrong-bot, zero plaintext)
//! - `POST /api/internal/secure-fill/resolve` (botId binding, TTL, zero leakage)

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::enums::{PasswordAlgo, PluginConnectionStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, User};
use botseat_db::{IdentityRepo, Spec010PluginRepo, hash_password_argon2id};
use botseat_plugins::connectors::{
    BitwardenKdfParams, SymmetricKey, derive_master_key, encrypt_enc_string_type2,
    stretch_master_key,
};
use chrono::Utc;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn setup_owner_and_bot(app: &TestApp) -> (String, String, Uuid, Uuid) {
    let now = Utc::now();
    let owner_id = "owner-s0104-pg".to_owned();
    let pwd_hash = hash_password_argon2id("StrongPassword!1234").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("cred_owner".to_owned()),
            display_name: Some("Cred Owner".to_owned()),
            email: Some("cred_owner@example.com".to_owned()),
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
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "username": "cred_owner",
                        "password": "StrongPassword!1234"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let bot_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/bots")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "name": "VaultBot",
                        "description": "Credential test bot"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(bot_resp.status(), StatusCode::CREATED);
    let bot_json = response_json(bot_resp).await;
    let bot_id = Uuid::parse_str(bot_json["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_channel_id = Uuid::parse_str(bot_json["dmChannelId"].as_str().unwrap()).unwrap();
    (owner_id, cookie, bot_id, dm_channel_id)
}

async fn send_authed_json(
    app: &TestApp,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", cookie);
    let req = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(v.to_string())).unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = app.send(req).await;
    let st = resp.status();
    let json = response_json(resp).await;
    (st, json)
}

async fn call_internal_tool(
    app: &TestApp,
    bot_id: Uuid,
    channel_id: Uuid,
    tool_name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    call_internal_tool_with_run(app, bot_id, channel_id, None, tool_name, arguments).await
}

async fn call_internal_tool_with_run(
    app: &TestApp,
    bot_id: Uuid,
    channel_id: Uuid,
    run_id: Option<Uuid>,
    tool_name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    let mut payload = json!({
        "toolName": tool_name,
        "botId": bot_id,
        "channelId": channel_id,
        "runOrigin": "user",
        "arguments": arguments,
    });
    if let Some(rid) = run_id {
        payload["runId"] = json!(rid);
    }
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/tools/call")
                .header(
                    "authorization",
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap_or("")
                    ),
                )
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await;
    let st = resp.status();
    let json = response_json(resp).await;
    (st, json)
}

async fn resolve_secure_fill(
    app: &TestApp,
    bot_id: Uuid,
    run_id: Option<Uuid>,
    references: Vec<String>,
) -> (StatusCode, Value) {
    let mut body = json!({
        "botId": bot_id,
        "references": references,
    });
    if let Some(rid) = run_id {
        body["runId"] = json!(rid);
    }
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/secure-fill/resolve")
                .header(
                    "authorization",
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap_or("")
                    ),
                )
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    let st = resp.status();
    let json = response_json(resp).await;
    (st, json)
}

async fn purge_secure_fill(
    app: &TestApp,
    bot_id: Uuid,
    run_id: Option<Uuid>,
) -> (StatusCode, Value) {
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/secure-fill/purge")
                .header(
                    "authorization",
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap_or("")
                    ),
                )
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "botId": bot_id, "runId": run_id }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    let st = resp.status();
    let json = response_json(resp).await;
    (st, json)
}

#[tokio::test]
async fn bitwarden_and_onepassword_full_decrypt_approval_status_and_secure_fill_loop() {
    let app = TestApp::new_personal().await;
    let (owner_id, cookie, bot_id, dm_channel_id) = setup_owner_and_bot(&app).await;
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();

    // 1. Real encrypted Vaultwarden mock (PBKDF2 + HKDF-Expand + EncString Type 2 + Per-Cipher Key + TOTP)
    let master_pw = "VaultMaster!2026#KeepSecret";
    let bw_email = "vault-owner@corp.test";
    let bw_secret_user = "alice-bw-login";
    let bw_secret_pass = "BW_Super_Secret_Pass_9911!";
    let bw_totp_seed =
        "otpauth://totp/Portal:alice?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&digits=6&period=30";

    let mk = derive_master_key(
        master_pw,
        bw_email,
        BitwardenKdfParams::Pbkdf2Sha256 { iterations: 2000 },
    )
    .unwrap();
    let stretched = stretch_master_key(&mk).unwrap();
    let user_key = SymmetricKey {
        enc_key: [0x51u8; 32],
        mac_key: Some([0x62u8; 32]),
    };
    let mut raw_user_key = [0u8; 64];
    raw_user_key[..32].copy_from_slice(&user_key.enc_key);
    raw_user_key[32..].copy_from_slice(user_key.mac_key.as_ref().unwrap());
    let protected_user_key = encrypt_enc_string_type2(&stretched, &raw_user_key).unwrap();

    // Per-cipher symmetric key wrapped by user_key
    let cipher_key = SymmetricKey {
        enc_key: [0x73u8; 32],
        mac_key: Some([0x84u8; 32]),
    };
    let mut raw_cipher_key = [0u8; 64];
    raw_cipher_key[..32].copy_from_slice(&cipher_key.enc_key);
    raw_cipher_key[32..].copy_from_slice(cipher_key.mac_key.as_ref().unwrap());
    let enc_cipher_key = encrypt_enc_string_type2(&user_key, &raw_cipher_key).unwrap();

    let enc_name = encrypt_enc_string_type2(&cipher_key, b"Corp Portal Login").unwrap();
    let enc_uri =
        encrypt_enc_string_type2(&cipher_key, b"https://portal.corp.test/signin").unwrap();
    let enc_user = encrypt_enc_string_type2(&cipher_key, bw_secret_user.as_bytes()).unwrap();
    let enc_pass = encrypt_enc_string_type2(&cipher_key, bw_secret_pass.as_bytes()).unwrap();
    let enc_totp = encrypt_enc_string_type2(&cipher_key, bw_totp_seed.as_bytes()).unwrap();

    let tok_key = protected_user_key.clone();
    let sync_key = protected_user_key.clone();
    let sync_ck = enc_cipher_key.clone();
    let sync_name = enc_name.clone();
    let sync_uri = enc_uri.clone();
    let get_ck = enc_cipher_key.clone();
    let get_name = enc_name.clone();
    let get_u = enc_user.clone();
    let get_p = enc_pass.clone();
    let get_t = enc_totp.clone();

    let bw_mock_url = spawn_mock(
        Router::new()
            .route(
                "/identity/connect/token",
                post(move || {
                    let k = tok_key.clone();
                    async move {
                        Json(json!({
                            "access_token": "bw-access-tok-0104",
                            "Kdf": 0,
                            "KdfIterations": 2000,
                            "Key": k
                        }))
                    }
                }),
            )
            .route(
                "/api/sync",
                get(move || {
                    let k = sync_key.clone();
                    let ck = sync_ck.clone();
                    let n = sync_name.clone();
                    let u = sync_uri.clone();
                    async move {
                        Json(json!({
                            "profile": { "email": bw_email, "key": k },
                            "ciphers": [{
                                "id": "cipher-portal-1",
                                "type": 1,
                                "key": ck,
                                "name": n,
                                "login": {
                                    "uris": [{ "uri": u }]
                                }
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/api/ciphers/cipher-portal-1",
                get(move || {
                    let ck = get_ck.clone();
                    let n = get_name.clone();
                    let u = get_u.clone();
                    let p = get_p.clone();
                    let t = get_t.clone();
                    async move {
                        Json(json!({
                            "id": "cipher-portal-1",
                            "type": 1,
                            "key": ck,
                            "name": n,
                            "login": {
                                "username": u,
                                "password": p,
                                "totp": t
                            }
                        }))
                    }
                }),
            ),
    )
    .await;

    // 2. Real 1Password Connect Server mock
    let op_secret_user = "bob-1p-login";
    let op_secret_pass = "OP_Super_Secret_Pass_8822!";
    let op_mock_url = spawn_mock(
        Router::new()
            .route(
                "/v1/vaults",
                get(|| async { Json(json!([{ "id": "vault-prod", "name": "Prod Vault" }])) }),
            )
            .route(
                "/v1/vaults/vault-prod/items",
                get(|| async {
                    Json(json!([{
                        "id": "op-item-billing",
                        "title": "Billing Console",
                        "category": "LOGIN",
                        "vault": { "id": "vault-prod", "name": "Prod Vault" },
                        "urls": [{ "href": "https://billing.corp.test/login" }]
                    }]))
                }),
            )
            .route(
                "/v1/vaults/vault-prod/items/op-item-billing",
                get(move || async move {
                    Json(json!({
                        "id": "op-item-billing",
                        "title": "Billing Console",
                        "category": "LOGIN",
                        "vault": { "id": "vault-prod", "name": "Prod Vault" },
                        "fields": [
                            { "id": "username", "purpose": "USERNAME", "value": op_secret_user },
                            { "id": "password", "purpose": "PASSWORD", "value": op_secret_pass },
                            { "id": "otp", "type": "OTP", "value": "otpauth://totp/Billing:bob?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ" }
                        ]
                    }))
                }),
            ),
    )
    .await;

    // 3. Insert Bitwarden + 1Password connections and run real connectivity tests (`POST /test`)
    let bw_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: bw_conn_id,
        plugin_key: "bitwarden".to_owned(),
        account_label: "Personal Vaultwarden".to_owned(),
        status: PluginConnectionStatus::NeedsAuth,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "BW_SERVER_URL": bw_mock_url,
                "BW_EMAIL": bw_email,
                "BW_ALLOW_LOCAL_TEST_HTTP": true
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

    // Incomplete Bitwarden credentials MUST fail on both `test` and `connect` (never silently 200 OK!)
    let (st_incomp_test, incomp_test) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_incomp_test, StatusCode::NOT_IMPLEMENTED, "{incomp_test}");

    // First set WRONG master password -> both `connect` and `test` MUST fail and NOT mark Ready
    repo.set_connection_secrets(
        bw_conn_id,
        &app.state.config.auth_secret,
        &json!({
            "BW_CLIENT_ID": "user.0104",
            "BW_CLIENT_SECRET": "bw-client-secret-0104",
            "BW_MASTER_PASSWORD": "WRONG_PASSWORD"
        }),
    )
    .await
    .unwrap();
    let (st_bad_connect, bad_connect) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_ne!(
        st_bad_connect,
        StatusCode::OK,
        "connect with wrong master password must fail: {bad_connect}"
    );
    assert!(!bad_connect.to_string().contains("WRONG_PASSWORD"));
    let (st_bad_bw, bad_bw) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_ne!(
        st_bad_bw,
        StatusCode::OK,
        "wrong master password must fail: {bad_bw}"
    );
    assert!(!bad_bw.to_string().contains("WRONG_PASSWORD"));

    // Now set REAL master password -> test MUST pass and save loginCount = 1
    repo.set_connection_secrets(
        bw_conn_id,
        &app.state.config.auth_secret,
        &json!({
            "BW_CLIENT_ID": "user.0104",
            "BW_CLIENT_SECRET": "bw-client-secret-0104",
            "BW_MASTER_PASSWORD": master_pw
        }),
    )
    .await
    .unwrap();
    let (st_ok_bw, ok_bw) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_ok_bw, StatusCode::OK, "{ok_bw}");

    let op_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: op_conn_id,
        plugin_key: "1password".to_owned(),
        account_label: "Corp 1Password Connect".to_owned(),
        status: PluginConnectionStatus::NeedsAuth,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "OP_CONNECT_HOST": op_mock_url,
                "OP_ALLOW_LOCAL_TEST_HTTP": true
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
        op_conn_id,
        &app.state.config.auth_secret,
        &json!({ "OP_CONNECT_TOKEN": "op-connect-tok-0104" }),
    )
    .await
    .unwrap();
    let (st_ok_op, ok_op) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{op_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_ok_op, StatusCode::OK, "{ok_op}");

    // 4. `GetCredentialProviderStatus` returns provider-neutral counts ONLY (zero titles/sites/IDs/secrets)
    let (st_status, status_body) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "GetCredentialProviderStatus",
        json!({}),
    )
    .await;
    assert_eq!(st_status, StatusCode::OK, "{status_body}");
    assert_eq!(status_body["connected"], true);
    assert_eq!(status_body["totalReadyInstances"], 2);
    assert_eq!(status_body["totalSavedItems"], 2);
    let status_dump = status_body.to_string();
    for forbidden in [
        bw_secret_pass,
        op_secret_pass,
        "Corp Portal Login",
        "Billing Console",
        "cipher-portal-1",
        "op-item-billing",
        "vault-prod",
    ] {
        assert!(
            !status_dump.contains(forbidden),
            "status leaked {forbidden}: {status_dump}"
        );
    }

    // 5. `ListCredentials` returns decrypted non-secret metadata across BOTH Bitwarden & 1Password
    let (st_list, list_body) =
        call_internal_tool(&app, bot_id, dm_channel_id, "ListCredentials", json!({})).await;
    assert_eq!(st_list, StatusCode::OK, "{list_body}");
    let items = list_body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{list_body}");
    assert_eq!(list_body["requiresUserChoice"], true);
    let list_dump = list_body.to_string();
    for secret in [
        bw_secret_user,
        bw_secret_pass,
        op_secret_user,
        op_secret_pass,
    ] {
        assert!(
            !list_dump.contains(secret),
            "ListCredentials leaked {secret}"
        );
    }
    assert!(list_dump.contains("Corp Portal Login"));
    assert!(list_dump.contains("Billing Console"));

    // 6. Bitwarden end-to-end: unapproved -> 403; request approval -> DM card; approve -> ReadCredential
    //    (multi-field: username + password + totp) -> opaque references ONLY -> replay 403 -> resolve!
    let (st_unapp, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_unapp, StatusCode::FORBIDDEN);

    let (st_req_bw, req_bw) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["username", "password", "totp"]
        }),
    )
    .await;
    assert_eq!(st_req_bw, StatusCode::OK, "{req_bw}");
    let bw_approval_id = req_bw["approvalId"].as_str().unwrap().to_owned();

    let (st_appr_bw, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{bw_approval_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_appr_bw, StatusCode::OK);

    let (st_read_bw, read_bw) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": bw_approval_id,
            "fields": ["username", "password", "totp"]
        }),
    )
    .await;
    assert_eq!(st_read_bw, StatusCode::OK, "{read_bw}");
    let read_bw_dump = read_bw.to_string();
    assert!(!read_bw_dump.contains(bw_secret_user));
    assert!(!read_bw_dump.contains(bw_secret_pass));
    assert!(!read_bw_dump.contains("GEZDGNBVGY3TQOJQ"));

    let bw_user_ref = read_bw["references"]["username"]["browserReference"]
        .as_str()
        .unwrap()
        .to_owned();
    let bw_pass_ref = read_bw["references"]["password"]["browserReference"]
        .as_str()
        .unwrap()
        .to_owned();
    let bw_totp_ref = read_bw["references"]["totp"]["browserReference"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(bw_user_ref.starts_with("$BOTSEAT_CREDENTIAL_USERNAME_"));
    assert!(bw_pass_ref.starts_with("$BOTSEAT_CREDENTIAL_PASSWORD_"));
    assert!(bw_totp_ref.starts_with("$BOTSEAT_CREDENTIAL_TOTP_"));

    // Replay MUST fail with 403
    let (st_replay_bw, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": bw_approval_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_replay_bw, StatusCode::FORBIDDEN);

    // Unknown botId MUST be rejected with 403
    let (st_res_wrong, _res_wrong) =
        resolve_secure_fill(&app, new_uuid_v7(), None, vec![bw_pass_ref.clone()]).await;
    assert_eq!(st_res_wrong, StatusCode::FORBIDDEN);

    // Exact botId resolves real decrypted plaintext + 6-digit TOTP + targetHostname (single-use default consume=true)
    let (st_res_ok, res_ok) = resolve_secure_fill(
        &app,
        bot_id,
        None,
        vec![
            bw_user_ref.clone(),
            bw_pass_ref.clone(),
            bw_totp_ref.clone(),
        ],
    )
    .await;
    assert_eq!(st_res_ok, StatusCode::OK);
    assert_eq!(res_ok["resolved"][&bw_user_ref]["value"], bw_secret_user);
    assert_eq!(res_ok["resolved"][&bw_pass_ref]["value"], bw_secret_pass);
    assert_eq!(
        res_ok["resolved"][&bw_pass_ref]["targetHostname"],
        "portal.corp.test"
    );
    let resolved_totp = res_ok["resolved"][&bw_totp_ref]["value"].as_str().unwrap();
    assert_eq!(resolved_totp.len(), 6);
    assert!(resolved_totp.chars().all(|c| c.is_ascii_digit()));

    // 7. 1Password end-to-end approval + read + secure-fill resolve
    let (st_req_op, req_op) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "itemTitle": "Billing Console",
            "targetHostname": "billing.corp.test",
            "fields": ["username", "password", "totp"]
        }),
    )
    .await;
    assert_eq!(st_req_op, StatusCode::OK, "{req_op}");
    let op_approval_id = req_op["approvalId"].as_str().unwrap().to_owned();

    let (st_appr_op, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{op_approval_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_appr_op, StatusCode::OK);

    // Read username first, then password (multi-call field consumption), then replay must fail 403!
    let (st_op_u, op_u) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "approvalId": op_approval_id,
            "field": "username"
        }),
    )
    .await;
    assert_eq!(st_op_u, StatusCode::OK, "{op_u}");
    assert!(!op_u.to_string().contains(op_secret_user));
    let op_u_ref = op_u["browserReference"].as_str().unwrap().to_owned();

    let (st_op_p, op_p) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "approvalId": op_approval_id,
            "fields": ["password", "totp"]
        }),
    )
    .await;
    assert_eq!(st_op_p, StatusCode::OK, "{op_p}");
    assert!(!op_p.to_string().contains(op_secret_pass));
    let op_p_ref = op_p["references"]["password"]["browserReference"]
        .as_str()
        .unwrap()
        .to_owned();

    // Already-consumed username must be rejected 403
    let (st_op_replay, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "approvalId": op_approval_id,
            "field": "username"
        }),
    )
    .await;
    assert_eq!(st_op_replay, StatusCode::FORBIDDEN);

    let (st_op_res, op_res) =
        resolve_secure_fill(&app, bot_id, None, vec![op_u_ref.clone(), op_p_ref.clone()]).await;
    assert_eq!(st_op_res, StatusCode::OK);
    assert_eq!(op_res["resolved"][&op_u_ref]["value"], op_secret_user);
    assert_eq!(op_res["resolved"][&op_p_ref]["value"], op_secret_pass);
    assert_eq!(op_res["resolved"][&op_p_ref]["provider"], "1password");

    // Replaying consumed leases MUST return empty (single-use default consume=true)
    let (st_op_replay_lease, op_replay_lease) =
        resolve_secure_fill(&app, bot_id, None, vec![op_p_ref.clone()]).await;
    assert_eq!(st_op_replay_lease, StatusCode::OK);
    assert!(op_replay_lease["resolved"].as_object().unwrap().is_empty());

    // 7b. Cross-turn regression (Round 1 Blocking #1 & #5):
    //     Turn 1 (`run_1`) requests approval -> Owner approves via Activity Panel
    //     (`POST /api/v0/activity/panel/approvals/:id/approve`) -> Turn 2 (`run_2`) reads cleanly!
    let run_1 = new_uuid_v7();
    let run_2 = new_uuid_v7();
    for rid in [run_1, run_2] {
        sqlx::query(
            "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')",
        )
        .bind(rid)
        .bind(bot_id)
        .bind(dm_channel_id)
        .execute(&app.pool)
        .await
        .unwrap();
    }
    let (st_cross_req, cross_req) = call_internal_tool_with_run(
        &app,
        bot_id,
        dm_channel_id,
        Some(run_1),
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_cross_req, StatusCode::OK, "{cross_req}");
    let cross_approval_id = cross_req["approvalId"].as_str().unwrap().to_owned();

    let (st_panel_appr, panel_appr) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/activity/panel/approvals/{cross_approval_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_panel_appr, StatusCode::OK, "{panel_appr}");

    let (st_cross_read, cross_read) = call_internal_tool_with_run(
        &app,
        bot_id,
        dm_channel_id,
        Some(run_2),
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": cross_approval_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(
        st_cross_read,
        StatusCode::OK,
        "Cross-turn ReadCredential after Activity Panel approval MUST succeed: {cross_read}"
    );
    let cross_ref = cross_read["browserReference"].as_str().unwrap().to_owned();
    // Wrong run_id MUST NOT resolve a run-scoped lease
    let (st_wrong_run, wrong_run_res) =
        resolve_secure_fill(&app, bot_id, Some(run_1), vec![cross_ref.clone()]).await;
    assert_eq!(st_wrong_run, StatusCode::OK);
    assert!(wrong_run_res["resolved"].as_object().unwrap().is_empty());
    // Exact bot_id + run_2 resolves once and consumes
    let (st_cross_res, cross_res) =
        resolve_secure_fill(&app, bot_id, Some(run_2), vec![cross_ref.clone()]).await;
    assert_eq!(st_cross_res, StatusCode::OK);
    assert_eq!(cross_res["resolved"][&cross_ref]["value"], bw_secret_pass);
    // Second resolve of same reference returns empty
    let (st_cross_res2, cross_res2) =
        resolve_secure_fill(&app, bot_id, Some(run_2), vec![cross_ref.clone()]).await;
    assert_eq!(st_cross_res2, StatusCode::OK);
    assert!(cross_res2["resolved"].as_object().unwrap().is_empty());

    // 7c. Round-1 Security Remediation Regressions (BLOCKER 1, MAJOR 3, MAJOR 5, MINOR 7/8):
    // (a) Empty / unparseable targetHostname MUST be rejected at approval request time
    let (st_bad_host, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "   ",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_bad_host, StatusCode::BAD_REQUEST);

    // (b) Owner revocation of an approved-but-unconsumed approval via Activity Panel reject
    let (st_rev_req, rev_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_rev_req, StatusCode::OK);
    let rev_id = rev_req["approvalId"].as_str().unwrap().to_owned();
    let (st_rev_app, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/activity/panel/approvals/{rev_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_rev_app, StatusCode::OK);
    let (st_rev_rej, rev_rej) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/activity/panel/approvals/{rev_id}/reject"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(
        st_rev_rej,
        StatusCode::OK,
        "Owner must be able to revoke approved-unconsumed credential approval: {rev_rej}"
    );
    let (st_after_rev, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": rev_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_after_rev, StatusCode::FORBIDDEN);

    // (c) vaultId binding on consumption: mismatched vaultId MUST be rejected with 403
    let (st_v_req, v_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "itemTitle": "Billing Console",
            "targetHostname": "billing.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_v_req, StatusCode::OK);
    let v_id = v_req["approvalId"].as_str().unwrap().to_owned();
    let (st_v_app, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{v_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_v_app, StatusCode::OK);
    let (st_v_mismatch, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-other",
            "itemId": "op-item-billing",
            "approvalId": v_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_v_mismatch, StatusCode::FORBIDDEN);

    // (d) Turn-end purge endpoint clears unconsumed leases
    let (st_v_ok, v_ok) = call_internal_tool_with_run(
        &app,
        bot_id,
        dm_channel_id,
        Some(run_2),
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "approvalId": v_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_v_ok, StatusCode::OK);
    let v_ref = v_ok["browserReference"].as_str().unwrap().to_owned();
    let (st_purge, purge_out) = purge_secure_fill(&app, bot_id, Some(run_2)).await;
    assert_eq!(st_purge, StatusCode::OK);
    assert!(purge_out["purged"].as_u64().unwrap_or(0) >= 1);
    let (st_after_purge, after_purge) =
        resolve_secure_fill(&app, bot_id, Some(run_2), vec![v_ref]).await;
    assert_eq!(st_after_purge, StatusCode::OK);
    assert!(after_purge["resolved"].as_object().unwrap().is_empty());

    // (e) Subagent (executor) and routine origin MUST be blocked from all 4 credential tools
    for tool_name in [
        "GetCredentialProviderStatus",
        "ListCredentials",
        "RequestCredentialReadApproval",
        "ReadCredential",
    ] {
        let resp_sub = app
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/internal/tools/call")
                    .header(
                        "authorization",
                        format!(
                            "Bearer {}",
                            app.state.config.control_token.as_deref().unwrap_or("")
                        ),
                    )
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "botId": bot_id,
                            "channelId": dm_channel_id,
                            "toolName": tool_name,
                            "arguments": {},
                            "isSubagent": true,
                            "subagentType": "executor"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await;
        assert_eq!(resp_sub.status(), StatusCode::OK);
        let sub_body = response_json(resp_sub).await;
        assert_eq!(
            sub_body["ok"],
            json!(false),
            "executor subagent must be refused for {tool_name}: {sub_body}"
        );
        assert!(
            sub_body["result"]
                .as_str()
                .unwrap_or("")
                .contains("forbidden for subagent type 'executor'"),
            "unexpected subagent refusal message for {tool_name}: {sub_body}"
        );

        let resp_rt = app
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/internal/tools/call")
                    .header(
                        "authorization",
                        format!(
                            "Bearer {}",
                            app.state.config.control_token.as_deref().unwrap_or("")
                        ),
                    )
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "botId": bot_id,
                            "channelId": dm_channel_id,
                            "toolName": tool_name,
                            "arguments": {},
                            "runOrigin": "routine"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            resp_rt.status(),
            StatusCode::FORBIDDEN,
            "routine origin must be blocked from {tool_name}"
        );
    }

    // (f) Round-2 Regressions:
    // (f1) Background origins `curation` & `voice_digest_silent` blocked with 403;
    //      `computer_use` alias normalized to `SubagentType::ComputerUse` and allowed.
    for bg_origin in ["curation", "voice_digest_silent"] {
        for tool_name in [
            "GetCredentialProviderStatus",
            "ListCredentials",
            "RequestCredentialReadApproval",
            "ReadCredential",
        ] {
            let resp_bg = app
                .send(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/internal/tools/call")
                        .header(
                            "authorization",
                            format!(
                                "Bearer {}",
                                app.state.config.control_token.as_deref().unwrap_or("")
                            ),
                        )
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "botId": bot_id,
                                "channelId": dm_channel_id,
                                "toolName": tool_name,
                                "arguments": {},
                                "runOrigin": bg_origin
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await;
            assert_eq!(
                resp_bg.status(),
                StatusCode::FORBIDDEN,
                "origin '{bg_origin}' must be blocked from {tool_name}"
            );
        }
    }
    let resp_cu = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/tools/call")
                .header(
                    "authorization",
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap_or("")
                    ),
                )
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "botId": bot_id,
                        "channelId": dm_channel_id,
                        "toolName": "GetCredentialProviderStatus",
                        "arguments": {},
                        "isSubagent": true,
                        "subagentType": "computer_use"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp_cu.status(), StatusCode::OK);
    let cu_body = response_json(resp_cu).await;
    assert!(
        cu_body["providers"].is_array(),
        "computer_use alias must be allowed on GetCredentialProviderStatus: {cu_body}"
    );

    // (f2) Cancelling a run (`POST /api/v0/runs/:id/cancel`) purges its run-scoped SecureFillLease
    //      while preserving an unrelated HTTP-issued (`run_id = None`) lease on the same bot;
    //      `POST /api/v0/bots/:id/stop` purges all remaining bot-scoped leases.
    let cancel_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')",
    )
    .bind(cancel_run_id)
    .bind(bot_id)
    .bind(dm_channel_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (st_cr_req, cr_req) = call_internal_tool_with_run(
        &app,
        bot_id,
        dm_channel_id,
        Some(cancel_run_id),
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_cr_req, StatusCode::OK);
    let cr_app_id = cr_req["approvalId"].as_str().unwrap().to_owned();
    let (st_cr_app, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{cr_app_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cr_app, StatusCode::OK);
    let (st_cr_read, cr_read) = call_internal_tool_with_run(
        &app,
        bot_id,
        dm_channel_id,
        Some(cancel_run_id),
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": cr_app_id,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_cr_read, StatusCode::OK);
    let cancel_run_ref = cr_read["browserReference"].as_str().unwrap().to_owned();

    // Mint an unrelated `run_id = None` lease on the same bot
    let (st_http_req, http_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["username"]
        }),
    )
    .await;
    assert_eq!(st_http_req, StatusCode::OK);
    let http_app_id = http_req["approvalId"].as_str().unwrap().to_owned();
    let (st_http_app, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{http_app_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_http_app, StatusCode::OK);
    let (st_http_read, http_read) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "approvalId": http_app_id,
            "field": "username"
        }),
    )
    .await;
    assert_eq!(st_http_read, StatusCode::OK);
    let http_no_run_ref = http_read["browserReference"].as_str().unwrap().to_owned();

    // Cancel `cancel_run_id` -> its lease MUST be purged immediately
    let (st_cancel, cancel_out) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/runs/{cancel_run_id}/cancel"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cancel, StatusCode::OK, "{cancel_out}");
    let (st_after_cancel, after_cancel) =
        resolve_secure_fill(&app, bot_id, Some(cancel_run_id), vec![cancel_run_ref]).await;
    assert_eq!(st_after_cancel, StatusCode::OK);
    assert!(
        after_cancel["resolved"].as_object().unwrap().is_empty(),
        "cancelled run's SecureFillLease must be purged immediately: {after_cancel}"
    );

    // Unrelated `run_id = None` lease MUST survive single-run cancel (`purge_run_leases(bot, Some(rid))`),
    // then be purged by full `POST /api/v0/bots/:id/stop`.
    let survived_after_cancel = app.state.plugins.resolve_secure_fill_references(
        bot_id,
        &owner_id,
        None,
        std::slice::from_ref(&http_no_run_ref),
        false,
    );
    assert_eq!(
        survived_after_cancel
            .get(&http_no_run_ref)
            .map(|r| r.value.as_str()),
        Some(bw_secret_user),
        "unrelated run_id=None lease must NOT be purged by single-run cancel"
    );
    let (st_stop_bot, stop_bot_out) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/bots/{bot_id}/stop"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_stop_bot, StatusCode::OK, "{stop_bot_out}");
    let (st_after_bot_stop, after_bot_stop) =
        resolve_secure_fill(&app, bot_id, None, vec![http_no_run_ref]).await;
    assert_eq!(st_after_bot_stop, StatusCode::OK);
    assert!(
        after_bot_stop["resolved"].as_object().unwrap().is_empty(),
        "bot stop must purge remaining bot-scoped leases: {after_bot_stop}"
    );

    // (f3) Reconfigure connection (`PUT /configuration`) revokes approvals & marks DM card `rejected`
    let (st_reconf_req, reconf_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_reconf_req, StatusCode::OK);
    let reconf_app_id = reconf_req["approvalId"].as_str().unwrap().to_owned();
    let reconf_msg_id: Uuid =
        sqlx::query_scalar("SELECT message_id FROM approval_requests WHERE id = $1::uuid")
            .bind(&reconf_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let (st_reconf, reconf_out) = send_authed_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": {
                "BW_SERVER_URL": bw_mock_url,
                "BW_EMAIL": bw_email,
                "BW_ALLOW_LOCAL_TEST_HTTP": true
            }
        })),
    )
    .await;
    assert_eq!(st_reconf, StatusCode::OK, "{reconf_out}");
    let reconf_status: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1::uuid")
            .bind(&reconf_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(reconf_status, "denied");
    let reconf_card_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(reconf_msg_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(reconf_card_state, "rejected");

    // Re-verify connection back to Ready before testing disconnect
    let (st_retest_1, retest_1) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_retest_1, StatusCode::OK, "{retest_1}");

    // (f4) Disconnecting connection automatically revokes approved-unconsumed credential approvals
    //      AND marks their DM approval card `cardState = "rejected"`
    let (st_disc_req, disc_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_disc_req, StatusCode::OK);
    let disc_app_id = disc_req["approvalId"].as_str().unwrap().to_owned();
    let disc_msg_id: Uuid =
        sqlx::query_scalar("SELECT message_id FROM approval_requests WHERE id = $1::uuid")
            .bind(&disc_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let (st_disc_app, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{disc_app_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_disc_app, StatusCode::OK);
    let (st_disc, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/disconnect"),
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);
    let revoked_status: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1::uuid")
            .bind(&disc_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(revoked_status, "denied");
    let disc_card_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(disc_msg_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(disc_card_state, "rejected");

    // Re-verify connection back to Ready before testing connection delete
    let (st_retest_2, retest_2) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_retest_2, StatusCode::OK, "{retest_2}");

    // (f5) Deleting connection (`DELETE /account`) revokes approvals & marks DM card `rejected`
    let (st_del_req, del_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": bw_conn_id,
            "itemId": "cipher-portal-1",
            "itemTitle": "Corp Portal Login",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_del_req, StatusCode::OK);
    let del_app_id = del_req["approvalId"].as_str().unwrap().to_owned();
    let del_msg_id: Uuid =
        sqlx::query_scalar("SELECT message_id FROM approval_requests WHERE id = $1::uuid")
            .bind(&del_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let (st_del_conn, del_conn_out) = send_authed_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{bw_conn_id}/account"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del_conn, StatusCode::OK, "{del_conn_out}");
    let del_status: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1::uuid")
            .bind(&del_app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(del_status, "denied");
    let del_card_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(del_msg_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(del_card_state, "rejected");

    // (f6) Uninstalling a plugin (`DELETE /api/plugins/:key`) purges active leases, revokes
    //      pending/approved credential approvals, and sets their DM card `cardState = "rejected"`.
    let op_manifest = botseat_plugins::connectors::catalog::find_builtin_manifest("1password")
        .expect("builtin 1password manifest");
    repo.upsert_installation(&botseat_core::models::PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: "1password".to_owned(),
        version: op_manifest.version.clone(),
        source_id: None,
        status: botseat_core::enums::PluginInstallationStatus::Installed,
        install_path: "plugins/1password".to_owned(),
        manifest: serde_json::to_value(&op_manifest).unwrap(),
        sha256: "spec0104-test-sha".to_owned(),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    // Mint an active SecureFillLease on `op_conn_id`
    let (st_un_req1, un_req1) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "itemTitle": "Billing Console",
            "targetHostname": "billing.corp.test",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_un_req1, StatusCode::OK);
    let un_app_id1 = un_req1["approvalId"].as_str().unwrap().to_owned();
    let (st_un_app1, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{un_app_id1}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_un_app1, StatusCode::OK);
    let (st_un_read1, un_read1) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "approvalId": un_app_id1,
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_un_read1, StatusCode::OK);
    let uninstall_lease_ref = un_read1["browserReference"].as_str().unwrap().to_owned();

    // Also create a pending approval on `op_conn_id` to verify DB revocation + DM card update
    let (st_un_req2, un_req2) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": op_conn_id,
            "vaultId": "vault-prod",
            "itemId": "op-item-billing",
            "itemTitle": "Billing Console",
            "targetHostname": "billing.corp.test",
            "fields": ["username"]
        }),
    )
    .await;
    assert_eq!(st_un_req2, StatusCode::OK);
    let un_app_id2 = un_req2["approvalId"].as_str().unwrap().to_owned();
    let un_msg_id2: Uuid =
        sqlx::query_scalar("SELECT message_id FROM approval_requests WHERE id = $1::uuid")
            .bind(&un_app_id2)
            .fetch_one(&app.pool)
            .await
            .unwrap();

    let (st_uninstall, uninstall_out) = send_authed_json(
        &app,
        Method::DELETE,
        "/api/plugins/1password",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_uninstall, StatusCode::OK, "{uninstall_out}");
    assert_eq!(uninstall_out["uninstalled"], json!(true));
    let (st_after_un, after_un) =
        resolve_secure_fill(&app, bot_id, None, vec![uninstall_lease_ref]).await;
    assert_eq!(st_after_un, StatusCode::OK);
    assert!(
        after_un["resolved"].as_object().unwrap().is_empty(),
        "plugin uninstall must purge active SecureFillLeases: {after_un}"
    );
    let un_status2: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1::uuid")
            .bind(&un_app_id2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(un_status2, "denied");
    let un_card_state2: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(un_msg_id2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(un_card_state2, "rejected");

    // (g) 1Password test_connection with missing credentials transitions status to Error (not stale Ready)
    let broken_op_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: broken_op_id,
        plugin_key: "1password".to_owned(),
        account_label: "Broken 1P".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "ownerUserId": owner_id, "values": {} }),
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
    let (st_broken_op, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{broken_op_id}/test"),
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_broken_op, StatusCode::NOT_IMPLEMENTED);
    let broken_op_after = repo.get_connection(broken_op_id).await.unwrap().unwrap();
    assert_eq!(broken_op_after.status, PluginConnectionStatus::Error);

    // 8. Verify ZERO plaintext leaked into channel_messages (DM approval cards) or approval_requests!
    let all_msgs: Vec<String> = sqlx::query_scalar(
        "SELECT content || ' ' || COALESCE(metadata::text, '') FROM channel_messages",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap();
    let all_approvals: Vec<String> = sqlx::query_scalar(
        "SELECT COALESCE(request_payload::text, '') || ' ' || COALESCE(decision_payload::text, '') FROM approval_requests",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap();
    let combined = format!("{}\n{}", all_msgs.join("\n"), all_approvals.join("\n"));
    for secret in [
        master_pw,
        bw_secret_user,
        bw_secret_pass,
        op_secret_user,
        op_secret_pass,
        "bw-client-secret-0104",
        "op-connect-tok-0104",
    ] {
        assert!(!combined.contains(secret), "PG17 leaked secret '{secret}'!");
    }
}

/// Regression test for Spec 010.4 follow-up fixes:
/// - MAJOR-1: Enterprise Hub directives (`plugin_disabled`, `member_revoked`) purge in-memory
///   `SecureFillLease`s, revoke pending/approved credential approvals, and sync DM `cardState`.
/// - MAJOR-2: Enterprise `DELETE /api/plugins/connections/{id}` purges leases and revokes approvals/cards.
/// - MAJOR-3 & MINOR-1: Run cancel, branch stop, round stop, recursive subagent stop, and
///   `StopSubagent` revoke approvals/cards strictly scoped to the stopped `run_id`(s) without
///   affecting other runs or `run_id = NULL` approvals.
/// - MINOR-3: `expire_overdue_approvals` and Activity Panel expired check sync `cardState` to a
///   terminal UI state (`"rejected"` for credential cards, `"dismissed"` for external drafts).
#[tokio::test]
async fn spec010_4_enterprise_revocation_stop_paths_and_expiration_card_sync() {
    let app = TestApp::new_personal().await;
    let (owner_id, cookie, bot_id, dm_channel_id) = setup_owner_and_bot(&app).await;
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();

    // Helper closure to create a live credential connection, pending/approved approval + DM card,
    // and in-memory SecureFillLease.
    async fn insert_conn(
        repo: &Spec010PluginRepo,
        owner_id: &str,
        plugin_key: &str,
        label: &str,
    ) -> Uuid {
        let id = new_uuid_v7();
        let now = Utc::now();
        repo.insert_connection(&PluginConnection {
            id,
            plugin_key: plugin_key.to_owned(),
            account_label: label.to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({ "ownerUserId": owner_id, "values": {} }),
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
        id
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_approval_and_card(
        pool: &sqlx::PgPool,
        owner_id: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        conn_id: Uuid,
        run_id: Option<Uuid>,
        status: &str,
        expires_at: chrono::DateTime<Utc>,
    ) -> (Uuid, Uuid) {
        let msg_id = new_uuid_v7();
        let app_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, 'Credential approval card', $4, now(), now())
            "#,
        )
        .bind(msg_id)
        .bind(channel_id)
        .bind(bot_id)
        .bind(json!({
            "cardKind": "credential_read_approval",
            "cardState": "pending",
            "approvalId": app_id,
            "connectionId": conn_id,
        }))
        .execute(pool)
        .await
        .unwrap();

        let digest = (status == "approved").then(|| format!("digest-{app_id}"));
        sqlx::query(
            r#"
            INSERT INTO approval_requests (
                id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                status, policy_version, read_lease_digest, request_payload, expires_at,
                created_at, updated_at
            )
            VALUES ($1, 'bitwarden_read', $2, $3, $4, $5, $6, $7, 1, $8, $9, $10, now(), now())
            "#,
        )
        .bind(app_id)
        .bind(owner_id)
        .bind(bot_id)
        .bind(run_id)
        .bind(channel_id)
        .bind(msg_id)
        .bind(status)
        .bind(digest)
        .bind(json!({
            "connectionId": conn_id.to_string(),
            "itemId": "item-1",
            "targetHostname": "portal.corp.test",
            "fields": ["password"]
        }))
        .bind(expires_at)
        .execute(pool)
        .await
        .unwrap();
        (app_id, msg_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_lease(
        app: &TestApp,
        bot_id: Uuid,
        owner_id: &str,
        run_id: Option<Uuid>,
        conn_id: Uuid,
        app_id: Uuid,
        provider: &str,
        target_hostname: &str,
        secret: &str,
    ) -> String {
        let tok = new_uuid_v7().simple().to_string();
        let reference = format!("$BOTSEAT_CREDENTIAL_PASSWORD_{tok}");
        let handle = format!("cred_{tok}");
        app.state
            .plugins
            .insert_secure_fill_lease(botseat_server::plugins::SecureFillLease {
                reference: reference.clone(),
                handle,
                owner_user_id: owner_id.to_owned(),
                bot_id: Some(bot_id),
                run_id,
                approval_id: Some(app_id),
                provider: provider.to_owned(),
                connection_id: conn_id,
                item_id: "item-1".to_owned(),
                target_hostname: target_hostname.to_owned(),
                field: "password".to_owned(),
                value: secret.to_owned(),
                expires_at: Utc::now() + chrono::Duration::seconds(120),
            });
        reference
    }

    // -------------------------------------------------------------------------
    // 1. MAJOR-1: Enterprise Hub directives (`plugin_disabled` & `member_revoked`)
    // -------------------------------------------------------------------------
    let ent_bw_conn = insert_conn(&repo, &owner_id, "bitwarden", "Ent BW").await;
    let ent_op_conn = insert_conn(&repo, &owner_id, "1password", "Ent 1P").await;
    let (ent_bw_app, ent_bw_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        ent_bw_conn,
        None,
        "approved",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let (ent_op_app, ent_op_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        ent_op_conn,
        None,
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let ent_bw_ref = insert_lease(
        &app,
        bot_id,
        &owner_id,
        None,
        ent_bw_conn,
        ent_bw_app,
        "bitwarden",
        "portal.corp.test",
        "ent-bw-secret",
    );
    let ent_op_ref = insert_lease(
        &app,
        bot_id,
        &owner_id,
        None,
        ent_op_conn,
        ent_op_app,
        "1password",
        "billing.corp.test",
        "ent-op-secret",
    );

    // `plugin_disabled` for `bitwarden` revokes ONLY bitwarden connection/lease/approval/card
    let dir_disable = botseat_core::enterprise::EnterprisePolicyDirective {
        directive_id: "dir-bw-disable".to_owned(),
        policy_type: "plugin_disabled".to_owned(),
        enforcement: botseat_core::enterprise::PolicyEnforcement::Mandatory,
        action: None,
        plugin_key: Some("bitwarden".to_owned()),
        target_asset_key: None,
        target_entity_type: None,
        target_entity_id: None,
        policy_version: Some("v2".to_owned()),
        payload: json!({}),
    };
    let res_dir = botseat_server::enterprise::template_routes::apply_directives(
        &app.state,
        "ent-test",
        &[dir_disable],
    )
    .await
    .unwrap();
    assert_eq!(res_dir["revokedPluginConnections"], json!(1));
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                None,
                std::slice::from_ref(&ent_bw_ref),
                false
            )
            .is_empty(),
        "plugin_disabled must immediately purge active SecureFillLease"
    );
    let bw_app_st: (String, Option<String>) =
        sqlx::query_as("SELECT status, read_lease_digest FROM approval_requests WHERE id = $1")
            .bind(ent_bw_app)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(bw_app_st.0, "denied");
    assert!(bw_app_st.1.is_none());
    let bw_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(ent_bw_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(bw_card, "rejected");

    // 1Password lease & approval must survive bitwarden-only directive, then be purged by `member_revoked`
    assert!(
        !app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                None,
                std::slice::from_ref(&ent_op_ref),
                false
            )
            .is_empty()
    );
    let dir_member = botseat_core::enterprise::EnterprisePolicyDirective {
        directive_id: "dir-member-revoked".to_owned(),
        policy_type: "member_revoked".to_owned(),
        enforcement: botseat_core::enterprise::PolicyEnforcement::Mandatory,
        action: None,
        plugin_key: None,
        target_asset_key: None,
        target_entity_type: None,
        target_entity_id: None,
        policy_version: Some("v3".to_owned()),
        payload: json!({}),
    };
    let res_mem = botseat_server::enterprise::template_routes::apply_directives(
        &app.state,
        "ent-test",
        &[dir_member],
    )
    .await
    .unwrap();
    assert_eq!(res_mem["revokedPluginConnections"], json!(1));
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                None,
                std::slice::from_ref(&ent_op_ref),
                false
            )
            .is_empty(),
        "member_revoked must purge remaining leases"
    );
    let op_app_st: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(ent_op_app)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(op_app_st, "denied");
    let op_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(ent_op_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(op_card, "rejected");

    // -------------------------------------------------------------------------
    // 2. MAJOR-2: Enterprise `DELETE /api/plugins/connections/{id}`
    // -------------------------------------------------------------------------
    let del_conn = insert_conn(&repo, &owner_id, "bitwarden", "Ent Delete BW").await;
    let (del_app, del_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        del_conn,
        None,
        "approved",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let del_ref = insert_lease(
        &app,
        bot_id,
        &owner_id,
        None,
        del_conn,
        del_app,
        "bitwarden",
        "portal.corp.test",
        "ent-del-secret",
    );
    let (st_ent_del, ent_del_body) = send_authed_json(
        &app,
        Method::DELETE,
        &format!("/api/plugins/connections/{del_conn}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_ent_del, StatusCode::OK, "{ent_del_body}");
    assert_eq!(ent_del_body["deleted"], json!(true));
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                None,
                std::slice::from_ref(&del_ref),
                false
            )
            .is_empty(),
        "enterprise DELETE connection must purge SecureFillLease"
    );
    let del_app_st: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(del_app)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(del_app_st, "denied");
    let del_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(del_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(del_card, "rejected");

    // -------------------------------------------------------------------------
    // 3. MAJOR-3 & MINOR-1: Run cancel, branch stop, round stop, subagent stop, StopSubagent
    // -------------------------------------------------------------------------
    let stop_conn = insert_conn(&repo, &owner_id, "bitwarden", "Stop Test BW").await;

    // Sentinel unrelated run + `run_id = NULL` approval MUST remain untouched across all stops!
    let other_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, 'user', 'running', now(), now())",
    )
    .bind(other_run_id)
    .bind(bot_id)
    .bind(dm_channel_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (other_run_app, other_run_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(other_run_id),
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let (null_run_app, null_run_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        None,
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;

    // (3a) Single `cancel_run` revokes approval/card & prevents subsequent `/approve`
    let cancel_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, 'user', 'running', now(), now())",
    )
    .bind(cancel_run_id)
    .bind(bot_id)
    .bind(dm_channel_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (cancel_app, cancel_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(cancel_run_id),
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let (st_c, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/runs/{cancel_run_id}/cancel"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_c, StatusCode::OK);
    let cancel_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(cancel_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(cancel_card, "rejected");
    let (st_late_approve, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{cancel_app}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(
        st_late_approve,
        StatusCode::NOT_FOUND,
        "approving a cancelled run's revoked approval must fail"
    );

    // (3b) `stop_channel_branch` revokes branch run's approval/card/lease
    let branch_scope_id = new_uuid_v7();
    let branch_user_msg_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, content, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'user', 'Branch prompt', $3, now(), now())
        "#,
    )
    .bind(branch_user_msg_id)
    .bind(dm_channel_id)
    .bind(json!({ "branched": true, "questionScopeId": branch_scope_id.to_string() }))
    .execute(&app.pool)
    .await
    .unwrap();
    let branch_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, user_message_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, $4, 'user', 'running', now(), now())",
    )
    .bind(branch_run_id)
    .bind(bot_id)
    .bind(dm_channel_id)
    .bind(branch_user_msg_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (branch_app, branch_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(branch_run_id),
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let branch_lease = insert_lease(
        &app,
        bot_id,
        &owner_id,
        Some(branch_run_id),
        stop_conn,
        branch_app,
        "bitwarden",
        "portal.corp.test",
        "branch-secret",
    );
    let (st_br, br_body) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/channels/{dm_channel_id}/branches/{branch_scope_id}/stop"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_br, StatusCode::OK, "{br_body}");
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                Some(branch_run_id),
                std::slice::from_ref(&branch_lease),
                false,
            )
            .is_empty()
    );
    let branch_app_st: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(branch_app)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(branch_app_st, "denied");
    let branch_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(branch_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(branch_card, "rejected");

    // (3c) `stop_channel_round` revokes stopped group round run's approval/card/lease
    let group_ch_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, created_at, updated_at) VALUES ($1, 'group', 'Stop Round Group', now(), now())",
    )
    .bind(group_ch_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO channel_members (channel_id, bot_id, ordinal) VALUES ($1, $2, 1)")
        .bind(group_ch_id)
        .bind(bot_id)
        .execute(&app.pool)
        .await
        .unwrap();
    let round_id = new_uuid_v7();
    let root_msg_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content, metadata, created_at, updated_at) VALUES ($1, $2, 'user', 'Hi group', '{}'::jsonb, now(), now())",
    )
    .bind(root_msg_id)
    .bind(group_ch_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_rounds (id, channel_id, trigger_message_id, root_message_id, round_index, status, created_at, updated_at) VALUES ($1, $2, $3, $3, 1, 'running', now(), now())",
    )
    .bind(round_id)
    .bind(group_ch_id)
    .bind(root_msg_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let delivery_id = new_uuid_v7();
    let round_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_deliveries (id, round_id, bot_id, ordinal, status, run_id, created_at, updated_at) VALUES ($1, $2, $3, 1, 'processing', $4, now(), now())",
    )
    .bind(delivery_id)
    .bind(round_id)
    .bind(bot_id)
    .bind(round_run_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, delivery_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, $4, 'group', 'running', now(), now())",
    )
    .bind(round_run_id)
    .bind(bot_id)
    .bind(group_ch_id)
    .bind(delivery_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (round_app, round_msg) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(round_run_id),
        "approved",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let round_lease = insert_lease(
        &app,
        bot_id,
        &owner_id,
        Some(round_run_id),
        stop_conn,
        round_app,
        "bitwarden",
        "portal.corp.test",
        "round-secret",
    );
    let (st_rnd, rnd_body) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/channels/{group_ch_id}/round/stop"),
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_rnd, StatusCode::OK, "{rnd_body}");
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                Some(round_run_id),
                std::slice::from_ref(&round_lease),
                false,
            )
            .is_empty()
    );
    let round_app_st: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(round_app)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(round_app_st, "denied");
    let round_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(round_msg)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(round_card, "rejected");

    // (3d) `stop_subagents_recursive` revokes child subagent run's approval/card/lease
    let parent_run_for_sub = new_uuid_v7();
    let child_sub_run_1 = new_uuid_v7();
    for rid in [parent_run_for_sub, child_sub_run_1] {
        sqlx::query(
            "INSERT INTO runs (id, bot_id, channel_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, 'subagent', 'running', now(), now())",
        )
        .bind(rid)
        .bind(bot_id)
        .bind(dm_channel_id)
        .execute(&app.pool)
        .await
        .unwrap();
    }
    let sub_id_1 = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO subagents (
            id, parent_bot_id, parent_run_id, parent_channel_id, current_run_id,
            launch_call_id, subagent_type, prompt, status, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, 'call-sub-1', 'computerUse', 'Sign in', 'running', now(), now())
        "#,
    )
    .bind(sub_id_1)
    .bind(bot_id)
    .bind(parent_run_for_sub)
    .bind(dm_channel_id)
    .bind(child_sub_run_1)
    .execute(&app.pool)
    .await
    .unwrap();
    let (sub_app_1, sub_msg_1) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(child_sub_run_1),
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let sub_lease_1 = insert_lease(
        &app,
        bot_id,
        &owner_id,
        Some(child_sub_run_1),
        stop_conn,
        sub_app_1,
        "bitwarden",
        "portal.corp.test",
        "sub-rec-secret",
    );
    botseat_server::stop::stop_subagents_recursive(&app.state, &[parent_run_for_sub])
        .await
        .unwrap();
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                Some(child_sub_run_1),
                std::slice::from_ref(&sub_lease_1),
                false,
            )
            .is_empty()
    );
    let sub1_st: String = sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
        .bind(sub_app_1)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(sub1_st, "denied");
    let sub1_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(sub_msg_1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(sub1_card, "rejected");

    // (3e) MINOR-1: `StopSubagent` internal tool purges child run's lease & revokes its approval/card
    let child_sub_run_2 = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status, created_at, updated_at) VALUES ($1, $2, $3, 'subagent', 'running', now(), now())",
    )
    .bind(child_sub_run_2)
    .bind(bot_id)
    .bind(dm_channel_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let sub_id_2 = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO subagents (
            id, parent_bot_id, parent_run_id, parent_channel_id, current_run_id,
            launch_call_id, subagent_type, prompt, status, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, 'call-sub-2', 'computerUse', 'Sign in 2', 'running', now(), now())
        "#,
    )
    .bind(sub_id_2)
    .bind(bot_id)
    .bind(other_run_id)
    .bind(dm_channel_id)
    .bind(child_sub_run_2)
    .execute(&app.pool)
    .await
    .unwrap();
    let (sub_app_2, sub_msg_2) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        Some(child_sub_run_2),
        "pending",
        now + chrono::Duration::minutes(5),
    )
    .await;
    let sub_lease_2 = insert_lease(
        &app,
        bot_id,
        &owner_id,
        Some(child_sub_run_2),
        stop_conn,
        sub_app_2,
        "bitwarden",
        "portal.corp.test",
        "stop-sub-tool-secret",
    );
    let (st_stop_sub, stop_sub_body) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "StopSubagent",
        json!({ "subagentId": sub_id_2 }),
    )
    .await;
    assert_eq!(st_stop_sub, StatusCode::OK, "{stop_sub_body}");
    assert!(
        app.state
            .plugins
            .resolve_secure_fill_references(
                bot_id,
                &owner_id,
                Some(child_sub_run_2),
                std::slice::from_ref(&sub_lease_2),
                false,
            )
            .is_empty(),
        "StopSubagent internal tool must purge child run's SecureFillLease"
    );
    let sub2_st: String = sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
        .bind(sub_app_2)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(sub2_st, "denied");
    let sub2_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(sub_msg_2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(sub2_card, "rejected");

    // Verify strict run_id scoping: unrelated `other_run_app` & `null_run_app` stayed pending!
    for (app_id, msg_id) in [(other_run_app, other_run_msg), (null_run_app, null_run_msg)] {
        let st: String = sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(app_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
        assert_eq!(
            st, "pending",
            "unrelated approval must not be touched by other run stops"
        );
        let card: String =
            sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
                .bind(msg_id)
                .fetch_one(&app.pool)
                .await
                .unwrap();
        assert_eq!(card, "pending");
    }

    // -------------------------------------------------------------------------
    // 4. MINOR-3: `expire_overdue_approvals` & Activity Panel expired check sync cardState
    // -------------------------------------------------------------------------
    let (exp_app_1, exp_msg_1) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        None,
        "approved",
        now - chrono::Duration::seconds(10),
    )
    .await;
    let expired_cnt = repo.expire_overdue_approvals().await.unwrap();
    assert!(expired_cnt >= 1);
    let exp1_row: (String, Option<String>) =
        sqlx::query_as("SELECT status, read_lease_digest FROM approval_requests WHERE id = $1")
            .bind(exp_app_1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(exp1_row.0, "expired");
    assert!(exp1_row.1.is_none());
    let exp1_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(exp_msg_1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(exp1_card, "rejected");

    // Activity Panel approve on an overdue approval returns 409 and marks cardState = "rejected"
    let (exp_app_2, exp_msg_2) = insert_approval_and_card(
        &app.pool,
        &owner_id,
        bot_id,
        dm_channel_id,
        stop_conn,
        None,
        "pending",
        now - chrono::Duration::seconds(10),
    )
    .await;
    let (st_panel_exp, panel_exp_body) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/activity/panel/approvals/{exp_app_2}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_panel_exp, StatusCode::CONFLICT, "{panel_exp_body}");
    let exp2_card: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(exp_msg_2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(exp2_card, "rejected");
}

/// `Spec 010.4.1`: End-to-end PG17 test for opt-in routine credential grants via approval card,
/// field union merging, routine-scoped `ListCredentials` / `ReadCredential`, strict isolation,
/// revocation + lease purge, and zero-plaintext audit.
#[tokio::test]
async fn spec010_4_1_routine_credential_grants_opt_in_read_and_revoke_pg() {
    let app = TestApp::new_personal().await;
    let (owner_id, cookie, bot_id, dm_channel_id) = setup_owner_and_bot(&app).await;
    let (st_other, other_json) = send_authed_json(
        &app,
        Method::POST,
        "/api/v0/bots",
        &cookie,
        Some(json!({ "name": "OtherBot", "description": "Isolated sibling bot" })),
    )
    .await;
    assert_eq!(st_other, StatusCode::CREATED, "{other_json}");
    let other_bot_id = Uuid::parse_str(other_json["bot"]["id"].as_str().unwrap()).unwrap();
    let other_dm_channel_id = Uuid::parse_str(other_json["dmChannelId"].as_str().unwrap()).unwrap();

    let unraid_user = "root";
    let unraid_pass = "UnraidRoutineSecret!2026";
    let bank_pass = "UltraSecretBankPass!9999";

    let op_mock_url = spawn_mock(
        Router::new()
            .route(
                "/v1/vaults",
                get(|| async { Json(json!([{ "id": "vault-ops", "name": "Ops Vault" }])) }),
            )
            .route(
                "/v1/vaults/vault-ops/items",
                get(|| async {
                    Json(json!([
                        {
                            "id": "op-item-unraid",
                            "title": "Unraid Management",
                            "category": "LOGIN",
                            "vault": { "id": "vault-ops", "name": "Ops Vault" },
                            "urls": [{ "href": "http://10.255.0.75/login" }]
                        },
                        {
                            "id": "op-item-bank",
                            "title": "Corporate Bank",
                            "category": "LOGIN",
                            "vault": { "id": "vault-ops", "name": "Ops Vault" },
                            "urls": [{ "href": "https://bank.corp.test/login" }]
                        }
                    ]))
                }),
            )
            .route(
                "/v1/vaults/vault-ops/items/op-item-unraid",
                get(move || async move {
                    Json(json!({
                        "id": "op-item-unraid",
                        "title": "Unraid Management",
                        "category": "LOGIN",
                        "vault": { "id": "vault-ops", "name": "Ops Vault" },
                        "fields": [
                            { "id": "username", "purpose": "USERNAME", "value": unraid_user },
                            { "id": "password", "purpose": "PASSWORD", "value": unraid_pass },
                            { "id": "otp", "type": "OTP", "value": "otpauth://totp/Unraid:root?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ" }
                        ]
                    }))
                }),
            )
            .route(
                "/v1/vaults/vault-ops/items/op-item-bank",
                get(move || async move {
                    Json(json!({
                        "id": "op-item-bank",
                        "title": "Corporate Bank",
                        "category": "LOGIN",
                        "vault": { "id": "vault-ops", "name": "Ops Vault" },
                        "fields": [
                            { "id": "password", "purpose": "PASSWORD", "value": bank_pass }
                        ]
                    }))
                }),
            ),
    )
    .await;

    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "1password".to_owned(),
        account_label: "Ops 1Password".to_owned(),
        status: PluginConnectionStatus::NeedsAuth,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "OP_CONNECT_HOST": op_mock_url,
                "OP_ALLOW_LOCAL_TEST_HTTP": true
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
        conn_id,
        &app.state.config.auth_secret,
        &json!({ "OP_CONNECT_TOKEN": "op-tok-01041" }),
    )
    .await
    .unwrap();
    let (st_test, body_test) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_test, StatusCode::OK, "{body_test}");

    // Helper for calling internal tools with explicit `runOrigin`
    async fn call_tool_origin(
        app: &TestApp,
        bot_id: Uuid,
        channel_id: Uuid,
        run_origin: &str,
        tool_name: &str,
        arguments: Value,
    ) -> (StatusCode, Value) {
        let payload = json!({
            "toolName": tool_name,
            "botId": bot_id,
            "channelId": channel_id,
            "runOrigin": run_origin,
            "arguments": arguments,
        });
        let resp = app
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/internal/tools/call")
                    .header(
                        "authorization",
                        format!(
                            "Bearer {}",
                            app.state.config.control_token.as_deref().unwrap_or("")
                        ),
                    )
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await;
        let st = resp.status();
        let json = response_json(resp).await;
        (st, json)
    }

    // 1. Before any routine grant: routine ListCredentials & ReadCredential MUST return 403
    let (st_pre_list, _) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ListCredentials",
        json!({}),
    )
    .await;
    assert_eq!(st_pre_list, StatusCode::FORBIDDEN);
    let (st_pre_read, pre_read_body) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_pre_read, StatusCode::FORBIDDEN, "{pre_read_body}");

    // 2. Request approval and approve WITHOUT allowInRoutines -> card has both type & cardKind, NO routine grant created
    let (st_req1, req1) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_req1, StatusCode::OK, "{req1}");
    let app1_id = req1["approvalId"].as_str().unwrap().to_owned();

    let card1_meta: Value = sqlx::query_scalar(
        "SELECT metadata FROM channel_messages WHERE metadata->>'approvalId' = $1",
    )
    .bind(&app1_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(card1_meta["type"], json!("credential-read-approval"));
    assert_eq!(card1_meta["cardKind"], json!("credential_read_approval"));
    assert_eq!(card1_meta["cardState"], json!("pending"));

    let (st_ap1, ap1) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{app1_id}/approve"),
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_ap1, StatusCode::OK, "{ap1}");
    assert!(ap1.get("routineGrant").is_none());
    assert!(
        !repo
            .has_active_routine_credential_grants(&owner_id, bot_id)
            .await
            .unwrap()
    );

    // 2b. Temporary short-term grant (`grantMode: "temporary"`, 30m = 1800s):
    //     - rejects invalid durations (400)
    //     - allows interactive chat ReadCredential + ListCredentials preAuthorized + skips duplicate approval card
    //     - strictly blocks unattended `routine` runs (403)
    //     - stops working once expired
    let (st_req_tmp, req_tmp) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_req_tmp, StatusCode::OK, "{req_tmp}");
    let app_tmp_id = req_tmp["approvalId"].as_str().unwrap().to_owned();

    // Invalid duration rejected with 400
    let (st_bad_dur, _) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{app_tmp_id}/approve"),
        &cookie,
        Some(json!({ "grantMode": "temporary", "grantDurationSeconds": 999999 })),
    )
    .await;
    assert_eq!(st_bad_dur, StatusCode::BAD_REQUEST);

    // Valid 30m temporary grant succeeds
    let (st_ap_tmp, ap_tmp) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{app_tmp_id}/approve"),
        &cookie,
        Some(json!({ "grantMode": "temporary", "grantDurationSeconds": 1800 })),
    )
    .await;
    assert_eq!(st_ap_tmp, StatusCode::OK, "{ap_tmp}");
    assert_eq!(ap_tmp["routineGrant"]["allowInChat"], json!(true));
    assert_eq!(ap_tmp["routineGrant"]["allowInRoutines"], json!(false));
    assert!(ap_tmp["routineGrant"]["expiresAt"].is_string());
    let temp_grant_id = ap_tmp["routineGrant"]["id"].as_str().unwrap().to_owned();

    // Interactive ListCredentials annotates preAuthorized = true
    let (st_list_chat, list_chat) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ListCredentials",
        json!({ "site": "10.255.0.75" }),
    )
    .await;
    assert_eq!(st_list_chat, StatusCode::OK, "{list_chat}");
    assert_eq!(list_chat["items"][0]["preAuthorized"], json!(true));

    // Re-calling RequestCredentialReadApproval for covered fields returns alreadyApproved without creating a new DM card
    let card_count_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND metadata->>'cardKind' = 'credential_read_approval'",
    )
    .bind(dm_channel_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let (st_dup_req, dup_req) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_dup_req, StatusCode::OK, "{dup_req}");
    assert_eq!(dup_req["alreadyApproved"], json!(true));
    let card_count_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND metadata->>'cardKind' = 'credential_read_approval'",
    )
    .bind(dm_channel_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        card_count_before, card_count_after,
        "active chat grant must prevent duplicate DM cards"
    );

    // Consume prior single-use approvals first, then verify repeated interactive ReadCredential
    // calls succeed purely via the active temporary grant (`preAuthorized: true`) without approvalId
    for prior_app in [&app1_id, &app_tmp_id] {
        let (st_c, body_c) = call_internal_tool(
            &app,
            bot_id,
            dm_channel_id,
            "ReadCredential",
            json!({
                "connectionId": conn_id,
                "itemId": "op-item-unraid",
                "vaultId": "vault-ops",
                "approvalId": prior_app,
                "field": "password"
            }),
        )
        .await;
        assert_eq!(st_c, StatusCode::OK, "{body_c}");
    }
    for _ in 0..2 {
        let (st_chat_read, chat_read) = call_internal_tool(
            &app,
            bot_id,
            dm_channel_id,
            "ReadCredential",
            json!({
                "connectionId": conn_id,
                "itemId": "op-item-unraid",
                "vaultId": "vault-ops",
                "field": "password"
            }),
        )
        .await;
        assert_eq!(st_chat_read, StatusCode::OK, "{chat_read}");
        assert_eq!(chat_read["preAuthorized"], json!(true));
        assert!(!chat_read.to_string().contains(unraid_pass));
    }

    // Temporary chat-only grant MUST NOT allow unattended routine reads!
    assert!(
        !repo
            .has_active_routine_credential_grants(&owner_id, bot_id)
            .await
            .unwrap()
    );
    let (st_tmp_routine, _) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_tmp_routine, StatusCode::FORBIDDEN);

    // Expire the temporary grant and verify interactive ReadCredential immediately returns 403
    sqlx::query("UPDATE routine_credential_grants SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(Uuid::parse_str(&temp_grant_id).unwrap())
        .execute(&app.pool)
        .await
        .unwrap();
    let (st_exp_read, _) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_exp_read, StatusCode::FORBIDDEN);

    // 2c. Cross-tier isolation regression:
    //     Active Temporary(totp) + Permanent(username) MUST NOT promote `totp` into routines,
    //     and Permanent(username) + Temporary(totp) MUST NOT leak `totp` into routines!
    let (st_req_iso1, req_iso1) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["totp"]
        }),
    )
    .await;
    assert_eq!(st_req_iso1, StatusCode::OK, "{req_iso1}");
    let iso1_app_id = req_iso1["approvalId"].as_str().unwrap().to_owned();
    let (st_ap_iso1, ap_iso1) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{iso1_app_id}/approve"),
        &cookie,
        Some(json!({ "grantMode": "temporary", "grantDurationSeconds": 1800 })),
    )
    .await;
    assert_eq!(st_ap_iso1, StatusCode::OK, "{ap_iso1}");
    assert_eq!(ap_iso1["routineGrant"]["allowInRoutines"], json!(false));
    let iso_temp_grant_id = ap_iso1["routineGrant"]["id"].as_str().unwrap().to_owned();

    // Now approve `username` as permanent -> MUST stay in its own `allow_in_routines=true` row
    let (st_req_iso2, req_iso2) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["username"]
        }),
    )
    .await;
    assert_eq!(st_req_iso2, StatusCode::OK, "{req_iso2}");
    let iso2_app_id = req_iso2["approvalId"].as_str().unwrap().to_owned();
    let (st_ap_iso2, ap_iso2) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{iso2_app_id}/approve"),
        &cookie,
        Some(json!({ "grantMode": "permanent" })),
    )
    .await;
    assert_eq!(st_ap_iso2, StatusCode::OK, "{ap_iso2}");
    assert_eq!(ap_iso2["routineGrant"]["allowInRoutines"], json!(true));
    assert_eq!(
        ap_iso2["routineGrant"]["allowedFields"],
        json!(["username"])
    );
    let iso_perm_grant_id = ap_iso2["routineGrant"]["id"].as_str().unwrap().to_owned();
    assert_ne!(
        iso_temp_grant_id, iso_perm_grant_id,
        "temporary and permanent tiers must remain isolated rows"
    );

    // In routine runs, `totp` (temporary chat-only) MUST STILL be 403!
    let (st_iso_routine_totp, _) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "totp"
        }),
    )
    .await;
    assert_eq!(st_iso_routine_totp, StatusCode::FORBIDDEN);

    // Interactive ListCredentials unions both active chat tiers (`totp` + `username`)
    let (st_iso_list, iso_list) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "ListCredentials",
        json!({ "site": "10.255.0.75" }),
    )
    .await;
    assert_eq!(st_iso_list, StatusCode::OK, "{iso_list}");
    assert_eq!(
        iso_list["items"][0]["preAuthorizedFields"],
        json!(["totp", "username"])
    );

    // Clean up both isolation-test grants before proceeding to step 3
    for gid in [&iso_temp_grant_id, &iso_perm_grant_id] {
        let (st_d, _) = send_authed_json(
            &app,
            Method::DELETE,
            &format!("/api/credentials/routine-grants/{gid}"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(st_d, StatusCode::OK);
    }

    // 3. Request approval and approve WITH allowInRoutines: true (permanent) for ["password"]
    let (st_req2, req2) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["password"]
        }),
    )
    .await;
    assert_eq!(st_req2, StatusCode::OK, "{req2}");
    let app2_id = req2["approvalId"].as_str().unwrap().to_owned();

    let (st_ap2, ap2) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{app2_id}/approve"),
        &cookie,
        Some(json!({ "allowInRoutines": true })),
    )
    .await;
    assert_eq!(st_ap2, StatusCode::OK, "{ap2}");
    let grant_id = ap2["routineGrant"]["id"]
        .as_str()
        .expect("routineGrant must be returned when allowInRoutines=true")
        .to_owned();
    assert_eq!(ap2["routineGrant"]["targetHostname"], json!("10.255.0.75"));
    assert_eq!(ap2["routineGrant"]["allowedFields"], json!(["password"]));

    // DM card metadata updated with allowInRoutines=true and routineGrantId
    let card2_meta: Value = sqlx::query_scalar(
        "SELECT metadata FROM channel_messages WHERE metadata->>'approvalId' = $1",
    )
    .bind(&app2_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(card2_meta["cardState"], json!("approved"));
    assert_eq!(card2_meta["allowInRoutines"], json!(true));
    assert_eq!(card2_meta["routineGrantId"], json!(grant_id));

    // 4. GET /api/credentials/routine-grants lists grant with zero plaintext
    let (st_grants, grants_body) = send_authed_json(
        &app,
        Method::GET,
        &format!("/api/credentials/routine-grants?botId={bot_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_grants, StatusCode::OK, "{grants_body}");
    assert_eq!(grants_body["grants"].as_array().unwrap().len(), 1);
    assert!(!grants_body.to_string().contains(unraid_pass));
    assert!(!grants_body.to_string().contains(bank_pass));

    // 5. Routine ListCredentials returns ONLY the granted Unraid item (never Corporate Bank)
    let (st_rlist, rlist) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ListCredentials",
        json!({ "site": "10.255.0.75" }),
    )
    .await;
    assert_eq!(st_rlist, StatusCode::OK, "{rlist}");
    assert_eq!(rlist["routinePreAuthorized"], json!(true));
    let ritems = rlist["items"].as_array().unwrap();
    assert_eq!(ritems.len(), 1);
    assert_eq!(ritems[0]["itemId"], json!("op-item-unraid"));
    assert_eq!(ritems[0]["allowedFields"], json!(["password"]));
    assert!(!rlist.to_string().contains("op-item-bank"));
    assert!(!rlist.to_string().contains(unraid_pass));

    // 6. Routine ReadCredential for granted `password` succeeds and resolves via SecureFillLease
    let (st_rread, rread) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_rread, StatusCode::OK, "{rread}");
    assert_eq!(rread["routinePreAuthorized"], json!(true));
    assert_eq!(rread["targetHostname"], json!("10.255.0.75"));
    assert!(!rread.to_string().contains(unraid_pass));
    let pw_ref = rread["browserReference"].as_str().unwrap().to_owned();
    assert!(pw_ref.starts_with("$BOTSEAT_CREDENTIAL_PASSWORD_"));

    let (st_res, res_body) = resolve_secure_fill(&app, bot_id, None, vec![pw_ref]).await;
    assert_eq!(st_res, StatusCode::OK, "{res_body}");
    let resolved_entry = res_body["resolved"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(resolved_entry["value"], json!(unraid_pass));
    assert_eq!(resolved_entry["targetHostname"], json!("10.255.0.75"));

    // 7. Strict boundaries: unapproved field (totp), ungranted item (bank), other bot, curation origin -> ALL 403
    for (desc, target_bot, target_ch, origin, args) in [
        (
            "unapproved field totp",
            bot_id,
            dm_channel_id,
            "routine",
            json!({ "connectionId": conn_id, "itemId": "op-item-unraid", "vaultId": "vault-ops", "field": "totp" }),
        ),
        (
            "ungranted item bank",
            bot_id,
            dm_channel_id,
            "routine",
            json!({ "connectionId": conn_id, "itemId": "op-item-bank", "vaultId": "vault-ops", "field": "password" }),
        ),
        (
            "different bot",
            other_bot_id,
            other_dm_channel_id,
            "routine",
            json!({ "connectionId": conn_id, "itemId": "op-item-unraid", "vaultId": "vault-ops", "field": "password" }),
        ),
        (
            "curation background origin",
            bot_id,
            dm_channel_id,
            "curation",
            json!({ "connectionId": conn_id, "itemId": "op-item-unraid", "vaultId": "vault-ops", "field": "password" }),
        ),
        (
            "malformed targetHostname fails closed",
            bot_id,
            dm_channel_id,
            "routine",
            json!({ "connectionId": conn_id, "itemId": "op-item-unraid", "vaultId": "vault-ops", "targetHostname": "not a valid host://??", "field": "password" }),
        ),
    ] {
        let (st, body) =
            call_tool_origin(&app, target_bot, target_ch, origin, "ReadCredential", args).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "{desc} must be 403 Forbidden, got {st}: {body}"
        );
    }

    // 8. Second opt-in approval merges additional fields (username, totp) into the same grant
    let (st_req3, req3) = call_internal_tool(
        &app,
        bot_id,
        dm_channel_id,
        "RequestCredentialReadApproval",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "itemTitle": "Unraid Management",
            "targetHostname": "10.255.0.75",
            "fields": ["username", "totp"]
        }),
    )
    .await;
    assert_eq!(st_req3, StatusCode::OK, "{req3}");
    let app3_id = req3["approvalId"].as_str().unwrap().to_owned();
    let (st_ap3, ap3) = send_authed_json(
        &app,
        Method::POST,
        &format!("/api/approvals/{app3_id}/approve"),
        &cookie,
        Some(json!({ "allowInRoutines": true })),
    )
    .await;
    assert_eq!(st_ap3, StatusCode::OK, "{ap3}");
    assert_eq!(ap3["routineGrant"]["id"], json!(grant_id));
    assert_eq!(
        ap3["routineGrant"]["allowedFields"],
        json!(["password", "totp", "username"])
    );

    let (st_rread_multi, rread_multi) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "fields": ["username", "password", "totp"]
        }),
    )
    .await;
    assert_eq!(st_rread_multi, StatusCode::OK, "{rread_multi}");
    assert!(!rread_multi.to_string().contains(unraid_pass));
    let multi_pw_ref = rread_multi["references"]["password"]["browserReference"]
        .as_str()
        .unwrap()
        .to_owned();

    // 9. DELETE /api/credentials/routine-grants/{id} immediately revokes grant and purges active leases
    let (st_del, del_body) = send_authed_json(
        &app,
        Method::DELETE,
        &format!("/api/credentials/routine-grants/{grant_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "{del_body}");
    assert_eq!(del_body["revoked"], json!(true));

    // Active lease issued just before revoke MUST be purged immediately
    let (st_post_res, post_res) = resolve_secure_fill(&app, bot_id, None, vec![multi_pw_ref]).await;
    assert_eq!(st_post_res, StatusCode::OK, "{post_res}");
    assert!(
        post_res["resolved"].as_object().unwrap().is_empty(),
        "active SecureFillLease must be purged when routine grant is revoked"
    );

    // Routine ListCredentials & ReadCredential immediately return 403 again
    let (st_after_list, _) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ListCredentials",
        json!({}),
    )
    .await;
    assert_eq!(st_after_list, StatusCode::FORBIDDEN);
    let (st_after_read, _) = call_tool_origin(
        &app,
        bot_id,
        dm_channel_id,
        "routine",
        "ReadCredential",
        json!({
            "connectionId": conn_id,
            "itemId": "op-item-unraid",
            "vaultId": "vault-ops",
            "field": "password"
        }),
    )
    .await;
    assert_eq!(st_after_read, StatusCode::FORBIDDEN);

    // 10. Zero-plaintext audit across channel_messages
    let leaked_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE content LIKE $1 OR metadata::text LIKE $1",
    )
    .bind(format!("%{unraid_pass}%"))
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        leaked_msgs, 0,
        "plaintext password must NEVER appear in channel_messages"
    );
}
