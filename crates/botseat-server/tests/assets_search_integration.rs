mod common;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::ids::new_uuid_v7;
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::json;

async fn setup_bearer(app: &TestApp) -> String {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("assetuser".to_owned()),
            password: Some("AssetPass123!".to_owned()),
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
                    json!({"username": "assetuser", "password": "AssetPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    response_json(resp).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn assets_dedupe_range_security_headers_and_auth() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    let sample = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

    // 1. Mode A: JSON Base64 upload
    let up1 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/assets")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "fileName": "report.txt",
                        "mimeType": "text/plain",
                        "bytesBase64": STANDARD.encode(sample),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(up1.status(), StatusCode::CREATED);
    let m1 = response_json(up1).await;
    let sha = m1["sha256"].as_str().unwrap().to_owned();
    assert_eq!(sha.len(), 64);
    assert_eq!(m1["refCount"], 1);

    // 2. Mode B: Raw binary upload of identical bytes -> SHA-256 deduplicates and increments refCount
    let up2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/assets")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "text/plain")
                .header("x-file-name", "%E6%B5%8B%E8%AF%95.txt")
                .body(Body::from(sample.to_vec()))
                .unwrap(),
        )
        .await;
    assert_eq!(up2.status(), StatusCode::CREATED);
    let m2 = response_json(up2).await;
    assert_eq!(m2["sha256"], sha);
    assert_eq!(m2["refCount"], 2);

    // 3. Unauthenticated asset download -> 401 (knowing sha256 never bypasses auth)
    let unauth = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/assets/{sha}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 4. Range 206 Partial Content + mandatory security headers + RFC 5987 filename*
    let range_resp = app
        .send(
            Request::builder()
                .uri(format!(
                    "/api/v0/assets/{sha}?name=%E6%8A%A5%E5%91%8A.txt&download=1"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::RANGE, "bytes=10-19")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap(),
        "sandbox; default-src 'none'"
    );
    assert_eq!(
        range_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        range_resp
            .headers()
            .get("cross-origin-resource-policy")
            .unwrap(),
        "same-origin"
    );
    assert_eq!(
        range_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=31536000, immutable"
    );
    let disp = range_resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(disp.starts_with("attachment;"));
    assert!(disp.contains("filename*=UTF-8''"));
    assert_eq!(
        range_resp.headers().get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes 10-19/{}", sample.len())
    );
    let partial_bytes = to_bytes(range_resp.into_body(), 1024).await.unwrap();
    assert_eq!(partial_bytes.as_ref(), &sample[10..=19]);

    // 5. Invalid Range -> 416 with Content-Range: bytes */<size>
    let bad_range = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/assets/{sha}"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::RANGE, "bytes=999-1000")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_range.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        bad_range.headers().get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes */{}", sample.len())
    );

    // 6. HEAD request returns empty body + full Content-Length
    let head_resp = app
        .send(
            Request::builder()
                .method(Method::HEAD)
                .uri(format!("/api/v0/assets/{sha}"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert_eq!(
        head_resp.headers().get(header::CONTENT_LENGTH).unwrap(),
        &sample.len().to_string()
    );
    assert!(
        to_bytes(head_resp.into_body(), 1024)
            .await
            .unwrap()
            .is_empty()
    );

    // 7. P1-5: Multi-chunk streaming binary upload (2 MiB across 32 chunks) + streaming Range download
    let mut big_payload = Vec::with_capacity(2 * 1024 * 1024);
    for i in 0..(2 * 1024 * 1024) {
        big_payload.push((i % 251) as u8);
    }
    let chunks: Vec<Result<bytes::Bytes, std::io::Error>> = big_payload
        .chunks(64 * 1024)
        .map(|c| Ok(bytes::Bytes::copy_from_slice(c)))
        .collect();
    let stream_body = Body::from_stream(futures_util::stream::iter(chunks));

    let up_big = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/assets")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header("x-file-name", "large-stream.bin")
                .body(stream_body)
                .unwrap(),
        )
        .await;
    assert_eq!(up_big.status(), StatusCode::CREATED);
    let big_meta = response_json(up_big).await;
    let big_sha = big_meta["sha256"].as_str().unwrap().to_owned();
    assert_eq!(big_meta["byteSize"], 2 * 1024 * 1024);

    // Stream Range slice from middle of 2 MiB file (bytes=1048576-1179647 => 128 KiB)
    let big_range = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/assets/{big_sha}"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::RANGE, "bytes=1048576-1179647")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(big_range.status(), StatusCode::PARTIAL_CONTENT);
    let got_slice = to_bytes(big_range.into_body(), 256 * 1024).await.unwrap();
    assert_eq!(got_slice.as_ref(), &big_payload[1048576..=1179647]);
}

#[tokio::test]
async fn full_text_search_categories_prefix_and_enterprise_visibility_isolation() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
    use chrono::Utc;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-search", Some(pem)).await;

    // Seed two enterprise users and three bots (alice active, alice frozen, bob active)
    for uid in ["emp-alice", "emp-bob"] {
        sqlx::query(
            "INSERT INTO users (id, username, account_source, is_shadow) VALUES ($1, $1, 'hub_shadow', true)",
        )
        .bind(uid)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let alice_active_bot = new_uuid_v7();
    let alice_frozen_bot = new_uuid_v7();
    let bob_bot = new_uuid_v7();

    for (id, owner, name, lifecycle) in [
        (alice_active_bot, "emp-alice", "ReleaseBot", "active"),
        (alice_frozen_bot, "emp-alice", "FrozenBot", "frozen"),
        (bob_bot, "emp-bob", "BobSecretBot", "active"),
    ] {
        sqlx::query(
            r#"
            INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode)
            VALUES ($1, $2, $3, 'active', 'done', 'enterprise', $4, 'default_shared')
            "#,
        )
        .bind(id)
        .bind(owner)
        .bind(name)
        .bind(lifecycle)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    // Seed search_documents across all three bots
    for (etype, eid, owner, bot_id, title, body) in [
        (
            "message",
            "msg-1",
            "emp-alice",
            Some(alice_active_bot),
            "Release-0916 Plan",
            "Deploy release-0916 checklist",
        ),
        (
            "message",
            "msg-2",
            "emp-alice",
            Some(alice_frozen_bot),
            "Release-0916 Frozen",
            "Frozen bot must be excluded",
        ),
        (
            "message",
            "msg-3",
            "emp-bob",
            Some(bob_bot),
            "Release-0916 Confidential",
            "Bob private enterprise data",
        ),
        (
            "bot",
            "bot-1",
            "emp-alice",
            Some(alice_active_bot),
            "Release-0916",
            "Exact title match boost",
        ),
    ] {
        sqlx::query(
            r#"
            INSERT INTO search_documents (id, entity_type, entity_id, owner_id, bot_id, title, body)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(new_uuid_v7())
        .bind(etype)
        .bind(eid)
        .bind(owner)
        .bind(bot_id)
        .bind(title)
        .bind(body)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let ctx = HubProxyContext {
        enterprise_id: "ent-search".to_owned(),
        member_id: "emp-alice".to_owned(),
        session_id: "sess-alice-1".to_owned(),
        auth_version: None,
        member_type: None,
        trace_id: None,
        issued_at: Utc::now().to_rfc3339(),
        username: Some("emp-alice".to_owned()),
        display_name: None,
        email: None,
        client_type: None,
    };
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    // 1. Invalid category -> 400 invalid_search_category
    let bad_cat = app
        .send(
            Request::builder()
                .uri("/api/v0/search?q=release&category=bogus")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_cat.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_cat).await["error"]["code"],
        "invalid_search_category"
    );

    // 2. category=messages with empty q -> empty results
    let empty_msg = app
        .send(
            Request::builder()
                .uri("/api/v0/search?q=&category=messages")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(empty_msg.status(), StatusCode::OK);
    assert!(
        response_json(empty_msg).await["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Search "Release-0916" as emp-alice: ONLY alice's active bot docs appear (bob & frozen excluded!),
    //    exact title "Release-0916" ranks first, and Server-Timing header is attached.
    let res = app
        .send(
            Request::builder()
                .uri("/api/v0/search?q=Release-0916&category=all")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()
            .get("server-timing")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("search;dur=")
    );
    let body = response_json(res).await;
    let items = body["results"].as_array().unwrap();
    assert_eq!(items.len(), 2, "must exclude bob's doc and frozen bot doc");
    assert_eq!(items[0]["id"], "bot-1", "exact title match must rank #1");
    assert_eq!(items[1]["id"], "msg-1");
}
