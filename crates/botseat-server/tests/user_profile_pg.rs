//! Real PG17 integration tests for the signed-in user profile (display name + avatar):
//! `GET/PATCH /api/v0/profile`, `GET/PUT/DELETE /api/v0/profile/avatar`, and the profile fields
//! exposed through `GET /api/v0/client-bootstrap`.

mod common;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};

const PNG_BYTES: [u8; 16] = [
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52,
];

async fn setup_bearer(app: &TestApp) -> String {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("profileuser".to_owned()),
            password: Some("ProfilePass123!".to_owned()),
        },
    )
    .await
    .unwrap();
    login(app).await["token"].as_str().unwrap().to_owned()
}

async fn login(app: &TestApp) -> Value {
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "profileuser", "password": "ProfilePass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    response_json(resp).await
}

fn req(method: Method, uri: &str, bearer: &str, content_type: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, content_type)
        .body(body)
        .unwrap()
}

fn get(uri: &str, bearer: &str) -> Request<Body> {
    req(Method::GET, uri, bearer, "application/json", Body::empty())
}

async fn patch_name(app: &TestApp, bearer: &str, name: &str) -> (StatusCode, Value) {
    let resp = app
        .send(req(
            Method::PATCH,
            "/api/v0/profile",
            bearer,
            "application/json",
            Body::from(json!({ "displayName": name }).to_string()),
        ))
        .await;
    let status = resp.status();
    (status, response_json(resp).await)
}

#[tokio::test]
async fn profile_display_name_and_avatar_round_trip() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    // Defaults: display name falls back to the username, no avatar.
    let resp = app.send(get("/api/v0/profile", &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let profile = response_json(resp).await;
    assert_eq!(profile["username"], "profileuser");
    assert_eq!(profile["displayName"], "profileuser");
    assert_eq!(profile["hasAvatar"], false);
    assert_eq!(profile["editable"], true);

    // Rename (trimmed) and reject empty / over-long names.
    let (status, body) = patch_name(&app, &bearer, "  Display One  ").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["displayName"], "Display One");
    assert_eq!(
        patch_name(&app, &bearer, "   ").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        patch_name(&app, &bearer, &"x".repeat(41)).await.0,
        StatusCode::BAD_REQUEST
    );

    // Form of address (what bots call the user): set, trimmed, cleared with "", independent of the name.
    let patch_addr = |value: Value| {
        req(
            Method::PATCH,
            "/api/v0/profile",
            &bearer,
            "application/json",
            Body::from(json!({ "addressName": value }).to_string()),
        )
    };
    let resp = app.send(patch_addr(json!("  Sam "))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["addressName"], "Sam");
    assert_eq!(body["displayName"], "Display One");
    let resp = app.send(patch_addr(json!("x".repeat(41)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = app.send(patch_addr(json!(""))).await;
    assert_eq!(response_json(resp).await["addressName"], Value::Null);
    let resp = app
        .send(req(
            Method::PATCH,
            "/api/v0/profile",
            &bearer,
            "application/json",
            Body::from("{}"),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Non-image uploads are rejected.
    let resp = app
        .send(req(
            Method::PUT,
            "/api/v0/profile/avatar",
            &bearer,
            "image/png",
            Body::from("not an image"),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Upload a PNG, read it back byte-for-byte with the safe avatar headers.
    let resp = app
        .send(req(
            Method::PUT,
            "/api/v0/profile/avatar",
            &bearer,
            "image/png",
            Body::from(PNG_BYTES.to_vec()),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let uploaded = response_json(resp).await;
    assert_eq!(uploaded["hasAvatar"], true);
    let avatar_url = uploaded["avatarUrl"].as_str().unwrap().to_owned();
    assert!(avatar_url.starts_with("/api/v0/profile/avatar?v="));

    let resp = app.send(get(&avatar_url, &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.as_ref(), PNG_BYTES.as_slice());

    // Bootstrap exposes the profile so other clients pick it up on sync.
    let resp = app.send(get("/api/v0/client-bootstrap", &bearer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let boot = response_json(resp).await;
    assert_eq!(boot["workspace"]["displayName"], "Display One");
    assert_eq!(boot["workspace"]["avatarUrl"], avatar_url);

    // Login now reports the new display name.
    assert_eq!(login(&app).await["user"]["displayName"], "Display One");

    // Remove the avatar.
    let resp = app
        .send(req(
            Method::DELETE,
            "/api/v0/profile/avatar",
            &bearer,
            "application/json",
            Body::empty(),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["hasAvatar"], false);
    let resp = app.send(get(&avatar_url, &bearer)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn enterprise_profile_requires_hub_identity() {
    let app = TestApp::new_enterprise("ent-1", None).await;
    // Without Hub-signed proxy headers the endpoint is unreachable.
    let resp = app
        .send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/profile")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({"displayName": "x"}).to_string()))
                .unwrap(),
        )
        .await;
    assert!(matches!(
        resp.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
}
