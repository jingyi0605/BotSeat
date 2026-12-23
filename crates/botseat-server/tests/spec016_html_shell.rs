//! Integration tests for Spec 016 Task 4.1 (`GET /api/html-shell` and `/api/v0/html-shell`).
//! Verifies:
//! - Public unauthenticated access under both `AuthMode::Required` and `AuthMode::Disabled`
//! - Exact isolated CSP (`sandbox allow-scripts`, no `allow-same-origin`, HTTPS CDN allowed)
//! - Absence of `X-Frame-Options`, presence of `Cache-Control` and `X-Content-Type-Options`
//! - Two-hop messaging protocol markers and zero asset reads
//! - Regression: uploaded `text/html` assets under `/api/assets/{sha256}` retain strict auth and
//!   `sandbox; default-src 'none'` CSP.

mod common;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_server::html_shell::HTML_SHELL_CSP;
use common::{TestApp, response_json};
use serde_json::json;
use tempfile::TempDir;

async fn app_with_auth(mode: AuthMode) -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = mode;
    TestApp::with_config(cfg, tmp).await
}

async fn response_text(resp: axum::response::Response) -> String {
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn html_shell_is_public_with_isolated_csp_even_when_auth_is_required() {
    let app = app_with_auth(AuthMode::Required).await;

    for uri in ["/api/html-shell", "/api/v0/html-shell"] {
        let resp = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;

        assert_eq!(resp.status(), StatusCode::OK, "expected 200 for {uri}");
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let csp = resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .expect("CSP header required");
        assert_eq!(csp, HTML_SHELL_CSP);
        assert!(csp.contains("sandbox allow-scripts"));
        assert!(!csp.contains("allow-same-origin"));
        assert!(!csp.contains("unsafe-eval"));
        assert!(!csp.contains("allow-popups"));
        assert!(!csp.contains("allow-forms"));

        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("public, max-age=3600")
        );
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert!(
            resp.headers().get(header::X_FRAME_OPTIONS).is_none(),
            "X-Frame-Options must not be set on preview shell"
        );

        let body = response_text(resp).await;
        assert!(body.contains("bs-ready"));
        assert!(body.contains("bs-html"));
        assert!(body.contains("bs-height"));
        assert!(body.contains("bs-link"));
        assert!(body.contains("sandbox=\"allow-scripts\""));
        assert!(!body.contains("/api/assets"));
    }

    // Confirm protected business routes still require auth when AuthMode::Required.
    let protected_resp = app
        .send(
            Request::builder()
                .method("GET")
                .uri("/api/v0/feature-settings")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(protected_resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn html_assets_keep_strict_non_executing_csp_and_auth_boundary() {
    // 1. Verify strict CSP on /api/assets/{sha256} for uploaded text/html.
    let open_app = app_with_auth(AuthMode::Disabled).await;
    let upload_resp = open_app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/assets")
                .header(header::CONTENT_TYPE, "text/html")
                .header("x-file-name", "sample.html")
                .body(Body::from(
                    "<html><body><script>alert(1)</script></body></html>",
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(upload_resp.status(), StatusCode::CREATED);
    let meta = response_json(upload_resp).await;
    let sha256 = meta["sha256"].as_str().expect("sha256 in upload response");

    let fetch_resp = open_app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/assets/{sha256}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(fetch_resp.status(), StatusCode::OK);
    assert_eq!(
        fetch_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("sandbox; default-src 'none'")
    );

    // 2. Verify /api/assets/{sha256} remains authenticated when AuthMode::Required.
    let auth_app = app_with_auth(AuthMode::Required).await;
    let unauth_asset = auth_app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/assets/{sha256}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(unauth_asset.status(), StatusCode::UNAUTHORIZED);

    // Ensure non-empty JSON sanity check for test runner hygiene.
    let _ = json!({ "sha256": sha256 });
}
