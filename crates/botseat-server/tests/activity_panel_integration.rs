mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::ids::new_uuid_v7;
use botseat_db::encrypt_secret;
use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

#[tokio::test]
async fn activity_panel_masking_reasoning_merge_enterprise_isolation_and_approvals() {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-panel", Some(pem)).await;

    for uid in ["emp-alice", "emp-bob"] {
        sqlx::query(
            "INSERT INTO users (id, username, account_source, is_shadow) VALUES ($1, $1, 'hub_shadow', true)",
        )
        .bind(uid)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let alice_bot = new_uuid_v7();
    let bob_bot = new_uuid_v7();
    let frozen_bot = new_uuid_v7();

    for (id, owner, name, lifecycle) in [
        (alice_bot, "emp-alice", "AliceBot", "active"),
        (bob_bot, "emp-bob", "BobBot", "active"),
        (frozen_bot, "emp-alice", "FrozenBot", "frozen"),
    ] {
        sqlx::query(
            r#"
            INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode)
            VALUES ($1, $2, $3, 'active', 'done', 'enterprise', $4, 2, 'default_shared')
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

    // Seed a known secret (>=8 chars) and a short value (<8 chars) in process_secrets
    let known_secret = "TopSecretToken_XYZ98765";
    let enc_secret =
        encrypt_secret(&app.state.config.auth_secret, known_secret.as_bytes()).unwrap();
    let enc_short = encrypt_secret(&app.state.config.auth_secret, b"short").unwrap();

    sqlx::query(
        "INSERT INTO process_secrets (owner_key, name, bot_id, protected, secret_enc) VALUES ('owner', 'MY_KEY', $1, true, $2), ('owner', 'SHORT', $1, false, $3)",
    )
    .bind(alice_bot)
    .bind(&enc_secret)
    .bind(&enc_short)
    .execute(&app.pool)
    .await
    .unwrap();

    // Seed Alice's running task with consecutive reasoning items + secret-bearing command/output
    let alice_run = new_uuid_v7();
    let b64_secret = STANDARD.encode(known_secret.as_bytes());
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, origin, status, result_summary, started_at)
        VALUES ($1, $2, 'chat', 'running', $3, now())
        "#,
    )
    .bind(alice_run)
    .bind(alice_bot)
    .bind(json!({ "title": format!("Deploy with {known_secret} and short") }))
    .execute(&app.pool)
    .await
    .unwrap();

    // 3 consecutive reasoning ops + 1 command op containing raw, b64, Bearer, and URL password
    for (seq, kind, status, payload) in [
        (1, "reasoning", "completed", json!({"text": "step 1"})),
        (2, "reasoning", "completed", json!({"text": "step 2"})),
        (3, "reasoning", "completed", json!({"text": "step 3"})),
        (
            4,
            "command",
            "completed",
            json!({
                "title": "Run deploy",
                "command": format!("curl -H 'Authorization: Bearer sk-live-secret1234567890' https://admin:pass1234@ci.local/deploy?token={known_secret}"),
                "output": format!("encoded={b64_secret} short=short"),
            }),
        ),
    ] {
        sqlx::query(
            "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(new_uuid_v7())
        .bind(alice_run)
        .bind(seq)
        .bind(kind)
        .bind(status)
        .bind(payload)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    // Seed approvals for Alice and Bob
    let alice_approval = new_uuid_v7();
    let bob_approval = new_uuid_v7();
    for (aid, owner, bot_id, run_id) in [
        (alice_approval, "emp-alice", alice_bot, Some(alice_run)),
        (bob_approval, "emp-bob", bob_bot, None),
    ] {
        sqlx::query(
            r#"
            INSERT INTO approval_requests (id, kind, owner_user_id, bot_id, run_id, status, request_payload)
            VALUES ($1, 'external_draft', $2, $3, $4, 'pending', $5)
            "#,
        )
        .bind(aid)
        .bind(owner)
        .bind(bot_id)
        .bind(run_id)
        .bind(json!({"title": "Send summary email", "preview": format!("Secret={known_secret}")}))
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let make_headers = |member_id: &str| {
        let ctx = HubProxyContext {
            enterprise_id: "ent-panel".to_owned(),
            member_id: member_id.to_owned(),
            session_id: format!("sess-{member_id}"),
            auth_version: None,
            member_type: None,
            trace_id: None,
            issued_at: Utc::now().to_rfc3339(),
            username: Some(member_id.to_owned()),
            display_name: None,
            email: None,
            client_type: None,
        };
        let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
        let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());
        (ctx_b64, sig_b64)
    };

    let (alice_ctx, alice_sig) = make_headers("emp-alice");

    // 1. Layer 1 Overview: MUST show ONLY Alice's active bot, exclude Bob's bot & FrozenBot,
    //    and NOT leak Bob's pending approval into global.pendingApprovals!
    let ov_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/activity/panel")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ov_resp.status(), StatusCode::OK);
    assert_eq!(
        ov_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let ov = response_json(ov_resp).await;
    assert_eq!(ov["bots"].as_array().unwrap().len(), 1);
    assert_eq!(ov["bots"][0]["botId"], alice_bot.to_string());
    assert_eq!(ov["bots"][0]["headlineStatus"], "waiting_approval");
    assert_eq!(
        ov["global"]["pendingApprovals"], 1,
        "Bob's approval must not leak into Alice's count"
    );

    // 2. Layer 2: Accessing Bob's bot or FrozenBot or stale ownership epoch -> 403!
    for (target_bot, epoch_hdr) in [
        (bob_bot, None),
        (frozen_bot, None),
        (alice_bot, Some("1")), // stale epoch (bot is epoch 2)
    ] {
        let mut req_b = Request::builder()
            .uri(format!("/api/v0/activity/panel/bots/{target_bot}"))
            .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
            .header("x-botseat-hub-context", &alice_ctx)
            .header("x-botseat-hub-signature", &alice_sig);
        if let Some(ep) = epoch_hdr {
            req_b = req_b.header("x-botseat-ownership-epoch", ep);
        }
        let r = app.send(req_b.body(Body::empty()).unwrap()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    // 3. Layer 3 Task Detail: consecutive reasoning merged (repeatCount=3), secrets masked as ********,
    //    short <8 char word "short" preserved!
    let task_resp = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/activity/panel/tasks/{alice_run}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(task_resp.status(), StatusCode::OK);
    let task_json = response_json(task_resp).await;
    let task_dump = task_json.to_string();
    assert!(!task_dump.contains(known_secret), "raw secret leaked!");
    assert!(!task_dump.contains(&b64_secret), "base64 secret leaked!");
    assert!(
        !task_dump.contains("sk-live-secret1234567890"),
        "bearer key leaked!"
    );
    assert!(!task_dump.contains("pass1234"), "URL password leaked!");
    assert!(
        task_dump.contains("********"),
        "fixed-length mask must be present"
    );
    assert!(
        task_dump.contains("short"),
        "short <8 char string must not be false-positive masked"
    );

    let ops = task_json["ops"].as_array().unwrap();
    assert_eq!(
        ops.len(),
        2,
        "3 consecutive reasoning ops must merge into 1 + 1 command op"
    );
    assert_eq!(ops[0]["kind"], "reasoning");
    assert_eq!(ops[0]["repeatCount"], 3);

    // 4. Approval ownership guard: Alice trying to approve Bob's approval -> 403 & DB untouched
    let hijack = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/activity/panel/approvals/{bob_approval}/approve"
                ))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(hijack.status(), StatusCode::FORBIDDEN);
    let bob_status: String =
        sqlx::query_scalar("SELECT status FROM approval_requests WHERE id = $1")
            .bind(bob_approval)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(bob_status, "pending");

    // 5. Alice rejects her own approval -> idempotent repeat -> opposite direction 409 -> bot-wake enqueued!
    let rej1 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/activity/panel/approvals/{alice_approval}/reject"
                ))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(rej1.status(), StatusCode::OK);
    let rj1 = response_json(rej1).await;
    assert_eq!(rj1["status"], "denied");
    assert_eq!(rj1["idempotent"], false);

    // Verify bot-wake job enqueued with dedupe_key `panel-reject:<id>`
    let wake_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1)",
    )
    .bind(format!("panel-reject:{alice_approval}"))
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(wake_exists, "rejecting approval must idempotently wake bot");

    // Repeat reject -> idempotent: true
    let rej2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/activity/panel/approvals/{alice_approval}/reject"
                ))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(rej2.status(), StatusCode::OK);
    assert_eq!(response_json(rej2).await["idempotent"], true);

    // Opposite decision (approve after reject) -> 409 approval_already_decided
    let opp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/activity/panel/approvals/{alice_approval}/approve"
                ))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(opp.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(opp).await["error"]["code"],
        "approval_already_decided"
    );

    // Confirm NO 501 undo placeholder endpoint exists (must be 404)
    let undo = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/activity/panel/approvals/{alice_approval}/undo"
                ))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &alice_ctx)
                .header("x-botseat-hub-signature", &alice_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(undo.status(), StatusCode::NOT_FOUND);
}
