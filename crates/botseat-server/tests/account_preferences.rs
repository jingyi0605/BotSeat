mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};

async fn call(
    app: &TestApp,
    actor: &str,
    signer: Option<&Ed25519KeyPair>,
    path: &str,
    patch: Value,
) -> Value {
    let mut builder = Request::builder().uri(format!("/api/v0/{path}"));
    if let Some(kp) = signer {
        let ctx = HubProxyContext {
            enterprise_id: "prefs".into(),
            member_id: actor.into(),
            session_id: format!("session-{actor}"),
            auth_version: None,
            member_type: None,
            trace_id: None,
            issued_at: Utc::now().to_rfc3339(),
            username: Some(actor.into()),
            display_name: None,
            email: None,
            client_type: None,
        };
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
        builder = builder
            .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
            .header("x-botseat-hub-context", &encoded)
            .header(
                "x-botseat-hub-signature",
                URL_SAFE_NO_PAD.encode(kp.sign(encoded.as_bytes()).as_ref()),
            );
    } else {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {actor}"));
    }
    let req = if patch.is_null() {
        builder.body(Body::empty())
    } else {
        builder
            .method("PATCH")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(patch.to_string()))
    };
    let resp = app.send(req.unwrap()).await;
    assert_eq!(resp.status(), StatusCode::OK, "{path}");
    response_json(resp).await
}

#[tokio::test]
async fn personal_space_and_accent_survive_another_login_and_partial_updates() {
    let app = TestApp::new_personal().await;
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("prefs".into()),
            password: Some("SettingsPass1!".into()),
        },
    )
    .await
    .unwrap();
    let login = || async {
        let resp = app
            .send(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"username":"prefs","password":"SettingsPass1!"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await;
        response_json(resp).await["token"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = login().await;
    call(
        &app,
        &a,
        None,
        "user-preferences",
        json!({"accent":"green","spaceName":" Home "}),
    )
    .await;
    let b = login().await;
    let saved = call(&app, &b, None, "user-preferences", Value::Null).await;
    assert_eq!(
        saved,
        json!({"spaceName":"Home","accent":"green","streamBotReplies":true})
    );
    call(
        &app,
        &b,
        None,
        "feature-settings",
        json!({"streamBotReplies":false}),
    )
    .await;
    let saved = call(&app, &b, None, "user-preferences", json!({"spaceName":""})).await;
    assert_eq!(
        saved,
        json!({"spaceName":"","accent":"green","streamBotReplies":false})
    );
    for bad in [
        json!({"accent":"orange"}),
        json!({"spaceName":"x".repeat(25)}),
        json!({"theme":"dark"}),
    ] {
        let resp = app
            .send(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/v0/user-preferences")
                    .header(header::AUTHORIZATION, format!("Bearer {b}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad.to_string()))
                    .unwrap(),
            )
            .await;
        assert!(resp.status().is_client_error());
    }
}

#[tokio::test]
async fn account_overrides_and_change_events_are_private() {
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
    let app = TestApp::new_enterprise(
        "prefs",
        Some(encode_ed25519_public_key_pem(kp.public_key().as_ref())),
    )
    .await;
    let a = |path, data| call(&app, "alice", Some(&kp), path, data);
    let b = |path| call(&app, "bob", Some(&kp), path, Value::Null);
    let baseline = b("notification-preferences").await;
    a(
        "user-preferences",
        json!({"accent":"blue","streamBotReplies":false}),
    )
    .await;
    a("time-zone", json!({"overrideTimeZone":"Asia/Tokyo"})).await;
    a(
        "notification-preferences",
        json!({"smartEnabled":false,"botMessageLevel":"final_only","desktopEnabled":false,"onlyWhenUnfocused":false}),
    )
    .await;
    assert_eq!(
        a("feature-settings", Value::Null).await["streamBotReplies"],
        false
    );
    assert_eq!(a("user-preferences", Value::Null).await["accent"], "blue");
    assert_eq!(a("time-zone", Value::Null).await["timeZone"], "Asia/Tokyo");
    assert_eq!(
        a("notification-preferences", Value::Null).await["smartEnabled"],
        false
    );
    assert_eq!(b("feature-settings").await["streamBotReplies"], true);
    assert_eq!(b("user-preferences").await["accent"], "black");
    assert_eq!(b("time-zone").await["timeZone"], "UTC");
    let desktop = a("settings", Value::Null).await;
    assert_eq!(desktop["notifications"]["enabled"], false);
    assert_eq!(desktop["notifications"]["onlyWhenUnfocused"], false);
    let other = b("notification-preferences").await;
    assert_eq!(other["desktopEnabled"], true);
    assert_eq!(other["onlyWhenUnfocused"], true);
    assert_eq!(other["smartEnabled"], baseline["smartEnabled"]);
    assert_eq!(other["botMessageLevel"], baseline["botMessageLevel"]);
    let events = b("events/poll?after=0&waitMs=0").await;
    assert!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|ev| ev["entityId"] != "alice")
    );

    // A full page of private changes must not delay the next visible event.
    sqlx::query(
        "INSERT INTO events (sequence, topic, entity_id)
         SELECT (SELECT MAX(sequence) FROM events) + n, 'settings.preferences.updated',
                CASE WHEN n = 65 THEN 'bob' ELSE 'alice' END
         FROM generate_series(1, 65) AS n",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    let events = b("events/poll?after=0&waitMs=0").await;
    let visible = events["events"].as_array().unwrap();
    assert!(visible.iter().all(|ev| ev["entityId"] != "alice"));
    assert!(visible.iter().any(|ev| ev["entityId"] == "bob"));
}
