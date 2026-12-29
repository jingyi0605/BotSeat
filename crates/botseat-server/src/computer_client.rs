//! Trait abstraction for communicating with `computer` containers (health probe,
//! `POST /v1/turns/:runId/cancel`, and `POST /v1/bots/:botId/background-shells/stop`).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::chat::{UserFormReceiptStatus, UserFormSpec};
use serde_json::{Value, json};
use uuid::Uuid;

/// Outcome of requesting `POST /v1/turns/:runId/cancel` on a target `computer` instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnCancelOutcome {
    /// Turn was actively running and cancel was accepted.
    Cancelled,
    /// Computer reported `409 run_not_dispatched` or `400 Run is not actively executing`.
    /// Triggers the Spec 004 §2.3.6 cancellation fence + follow-up cancel convergence path.
    NotDispatched,
    /// Transport timeout, network failure, or 5xx error (caller should surface retryable 503).
    TransportError(String),
}

/// Abstract client for `computer` control-plane calls (mockable in integration/blackbox tests).
#[async_trait]
pub trait ComputerClient: Send + Sync {
    /// Probe computer readiness (`GET /health` or `GET /health/ready`).
    async fn probe_health(&self, base_url: &str) -> bool;

    /// Send `POST /v1/turns/:runId/cancel` to the specified computer base URL.
    async fn cancel_turn(&self, base_url: &str, run_id: Uuid) -> TurnCancelOutcome;

    /// Send `POST /v1/turns/:runId/cancel` using optional per-computer credentials & epoch
    /// (for remote / dedicated computers with distinct `control_token_enc` / `control_epoch`).
    async fn cancel_turn_with_auth(
        &self,
        base_url: &str,
        _control_token: Option<&str>,
        _control_epoch: Option<i64>,
        run_id: Uuid,
    ) -> TurnCancelOutcome {
        self.cancel_turn(base_url, run_id).await
    }

    /// Send `POST /v1/bots/:botId/background-shells/stop` (or `/stop-runs` when `run_ids` is non-empty)
    /// to stop background PTY shells.
    async fn stop_background_shells(
        &self,
        base_url: &str,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String>;

    /// Per-computer authenticated variant of `stop_background_shells` for remote/dedicated computers.
    async fn stop_background_shells_with_auth(
        &self,
        base_url: &str,
        _control_token: Option<&str>,
        _control_epoch: Option<i64>,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String> {
        self.stop_background_shells(base_url, bot_id, run_ids).await
    }

    /// Execute zero-plaintext host browser form fill on a target `computer` instance
    /// via `POST /v1/browser/call` (`browser_fill_form`).
    ///
    /// Returns:
    /// - `Ok(Some(raw_receipt))` when the host driver executed or explicitly rejected fill
    ///   (e.g. `filled`, `target_not_found`, `domain_mismatch`, `driver_timeout`);
    /// - `Ok(None)` when no host driver is available (caller falls back to honest `pending_host_fill`).
    async fn fill_user_form_with_auth(
        &self,
        _base_url: &str,
        _control_token: Option<&str>,
        _control_epoch: Option<i64>,
        _bot_id: Uuid,
        _spec: &UserFormSpec,
        _values: &serde_json::Map<String, Value>,
    ) -> Result<Option<Value>, String> {
        Ok(None)
    }
}

fn user_form_value_to_string(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => {
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        Value::Bool(b) => Some(if *b {
            "true".to_owned()
        } else {
            "false".to_owned()
        }),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn redact_form_values(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn build_uniform_field_receipt(
    spec: &UserFormSpec,
    provided_flags: &[bool],
    provided_status: UserFormReceiptStatus,
    provided_diagnostic: &str,
) -> Value {
    let fields: Vec<Value> = spec
        .fields
        .iter()
        .enumerate()
        .map(|(idx, f)| {
            if provided_flags.get(idx).copied().unwrap_or(false) {
                json!({
                    "fieldId": f.id,
                    "status": provided_status,
                    "diagnostic": provided_diagnostic,
                })
            } else {
                json!({
                    "fieldId": f.id,
                    "status": UserFormReceiptStatus::Unfilled,
                    "diagnostic": "user_skipped",
                })
            }
        })
        .collect();
    json!({
        "submitted": false,
        "fields": fields,
    })
}

/// Real HTTP implementation targeting `computer` container port `8790`.
#[derive(Clone)]
pub struct HttpComputerClient {
    http: reqwest::Client,
    control_token: Option<String>,
}

impl HttpComputerClient {
    pub fn new(control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            control_token,
        }
    }

    fn attach_auth_with(
        &self,
        mut req: reqwest::RequestBuilder,
        token_override: Option<&str>,
        epoch_override: Option<i64>,
    ) -> reqwest::RequestBuilder {
        let tok = token_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.control_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(t) = tok {
            req = req.bearer_auth(t);
        }
        if let Some(ep) = epoch_override
            && ep > 0
        {
            req = req.header("X-BotSeat-Control-Epoch", ep.to_string());
        }
        req
    }

    fn attach_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        self.attach_auth_with(req, None, None)
    }
}

#[async_trait]
impl ComputerClient for HttpComputerClient {
    async fn probe_health(&self, base_url: &str) -> bool {
        let url = format!("{}/health", base_url.trim_end_matches('/'));
        match self.attach_auth(self.http.get(&url)).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    async fn cancel_turn(&self, base_url: &str, run_id: Uuid) -> TurnCancelOutcome {
        self.cancel_turn_with_auth(base_url, None, None, run_id)
            .await
    }

    async fn cancel_turn_with_auth(
        &self,
        base_url: &str,
        control_token: Option<&str>,
        control_epoch: Option<i64>,
        run_id: Uuid,
    ) -> TurnCancelOutcome {
        let url = format!(
            "{}/v1/turns/{}/cancel",
            base_url.trim_end_matches('/'),
            run_id
        );
        let resp = match self
            .attach_auth_with(self.http.post(&url), control_token, control_epoch)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return TurnCancelOutcome::TransportError(e.to_string()),
        };

        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return TurnCancelOutcome::Cancelled;
        }
        let body = resp.text().await.unwrap_or_default();
        if status == 409 && body.contains("run_not_dispatched") {
            return TurnCancelOutcome::NotDispatched;
        }
        if status == 400 && body.contains("Run is not actively executing") {
            return TurnCancelOutcome::NotDispatched;
        }
        if status == 404 {
            return TurnCancelOutcome::NotDispatched;
        }
        TurnCancelOutcome::TransportError(format!("computer cancel returned {status}: {body}"))
    }

    async fn stop_background_shells(
        &self,
        base_url: &str,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String> {
        self.stop_background_shells_with_auth(base_url, None, None, bot_id, run_ids)
            .await
    }

    async fn stop_background_shells_with_auth(
        &self,
        base_url: &str,
        control_token: Option<&str>,
        control_epoch: Option<i64>,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String> {
        let base = base_url.trim_end_matches('/');
        let req = if run_ids.is_empty() {
            let url = format!("{base}/v1/bots/{bot_id}/background-shells/stop");
            self.http.post(&url)
        } else {
            let url = format!("{base}/v1/bots/{bot_id}/background-shells/stop-runs");
            let run_id_strs: Vec<String> = run_ids.iter().map(Uuid::to_string).collect();
            self.http
                .post(&url)
                .json(&serde_json::json!({ "runIds": run_id_strs }))
        };
        let resp = self
            .attach_auth_with(req, control_token, control_epoch)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().is_success() || resp.status().as_u16() == 404 {
            Ok(())
        } else {
            Err(format!("background shells stop failed: {}", resp.status()))
        }
    }

    async fn fill_user_form_with_auth(
        &self,
        base_url: &str,
        control_token: Option<&str>,
        control_epoch: Option<i64>,
        bot_id: Uuid,
        spec: &UserFormSpec,
        values: &serde_json::Map<String, Value>,
    ) -> Result<Option<Value>, String> {
        let mut provided_flags = Vec::with_capacity(spec.fields.len());
        let mut browser_fields: Vec<Value> = Vec::new();
        let mut spec_to_browser_idx: Vec<Option<usize>> = Vec::with_capacity(spec.fields.len());
        let mut secret_values: Vec<String> = Vec::new();

        for field in &spec.fields {
            let val_str = values.get(&field.id).and_then(user_form_value_to_string);
            if let Some(val) = val_str {
                provided_flags.push(true);
                if !val.is_empty() && !secret_values.contains(&val) {
                    secret_values.push(val.clone());
                }
                let mut fobj = serde_json::Map::new();
                if let Some(target) = field
                    .target
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    fobj.insert("selector".to_owned(), Value::String(target.to_owned()));
                    fobj.insert("target".to_owned(), Value::String(target.to_owned()));
                }
                fobj.insert("id".to_owned(), Value::String(field.id.clone()));
                fobj.insert("label".to_owned(), Value::String(field.label.clone()));
                fobj.insert(
                    "type".to_owned(),
                    Value::String(field.field_type.as_str().to_owned()),
                );
                fobj.insert("value".to_owned(), Value::String(val));
                let bidx = browser_fields.len();
                browser_fields.push(Value::Object(fobj));
                spec_to_browser_idx.push(Some(bidx));
            } else {
                provided_flags.push(false);
                spec_to_browser_idx.push(None);
            }
        }

        if browser_fields.is_empty() {
            return Ok(Some(build_uniform_field_receipt(
                spec,
                &provided_flags,
                UserFormReceiptStatus::Unfilled,
                "user_skipped",
            )));
        }

        let expected_domain = spec
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned);
        let mut args = serde_json::Map::new();
        args.insert("fields".to_owned(), Value::Array(browser_fields));
        args.insert("submit".to_owned(), Value::Bool(spec.submit_after_fill));
        args.insert("__secretFill".to_owned(), Value::Bool(true));
        args.insert(
            "__secretFillKind".to_owned(),
            Value::String(if expected_domain.is_some() {
                "credential".to_owned()
            } else {
                "process_secret".to_owned()
            }),
        );
        args.insert(
            "__secretValues".to_owned(),
            Value::Array(secret_values.iter().cloned().map(Value::String).collect()),
        );
        if let Some(domain) = expected_domain {
            args.insert("__expectedHostname".to_owned(), Value::String(domain));
        }

        let url = format!("{}/v1/browser/call", base_url.trim_end_matches('/'));
        let req = self.http.post(&url).json(&json!({
            "botId": bot_id.to_string(),
            "tool": "browser_fill_form",
            "args": Value::Object(args),
        }));
        let resp = match self
            .attach_auth_with(req, control_token, control_epoch)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let is_timeout = e.is_timeout();
                let safe_err = redact_form_values(&e.to_string(), &secret_values);
                tracing::warn!(
                    bot_id = %bot_id,
                    error = %safe_err,
                    "User-form host browser fill request failed"
                );
                if is_timeout {
                    return Ok(Some(build_uniform_field_receipt(
                        spec,
                        &provided_flags,
                        UserFormReceiptStatus::Unfilled,
                        "driver_timeout",
                    )));
                }
                return Ok(None);
            }
        };

        let status = resp.status();
        if !status.is_success() {
            let err_body = resp.text().await.unwrap_or_default();
            let safe_body = redact_form_values(&err_body, &secret_values);
            tracing::warn!(
                bot_id = %bot_id,
                http_status = %status,
                error = %safe_body,
                "User-form host browser fill returned non-success status"
            );
            if safe_body.contains("credential_hostname_mismatch") {
                return Ok(Some(build_uniform_field_receipt(
                    spec,
                    &provided_flags,
                    UserFormReceiptStatus::Unfilled,
                    "domain_mismatch",
                )));
            }
            if safe_body.to_ascii_lowercase().contains("timeout") {
                return Ok(Some(build_uniform_field_receipt(
                    spec,
                    &provided_flags,
                    UserFormReceiptStatus::Unfilled,
                    "driver_timeout",
                )));
            }
            return Ok(None);
        }

        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                let safe_err = redact_form_values(&e.to_string(), &secret_values);
                tracing::warn!(
                    bot_id = %bot_id,
                    error = %safe_err,
                    "Failed decoding user-form host browser fill response"
                );
                return Ok(None);
            }
        };

        let data = body.get("data").unwrap_or(&body);
        let submitted = data
            .get("submitted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let results = data.get("results").and_then(Value::as_array);

        let receipt_fields: Vec<Value> = spec
            .fields
            .iter()
            .enumerate()
            .map(|(spec_idx, field)| match spec_to_browser_idx[spec_idx] {
                None => json!({
                    "fieldId": field.id,
                    "status": UserFormReceiptStatus::Unfilled,
                    "diagnostic": "user_skipped",
                }),
                Some(bidx) => {
                    let matched = results
                        .and_then(|arr| {
                            arr.iter().find(|r| {
                                r.get("index")
                                    .and_then(Value::as_u64)
                                    .is_some_and(|i| i as usize == bidx)
                            })
                        })
                        .and_then(|r| r.get("matched"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if matched {
                        json!({
                            "fieldId": field.id,
                            "status": UserFormReceiptStatus::Filled,
                            "diagnostic": "ok",
                        })
                    } else {
                        json!({
                            "fieldId": field.id,
                            "status": UserFormReceiptStatus::Unfilled,
                            "diagnostic": "target_not_found",
                        })
                    }
                }
            })
            .collect();

        Ok(Some(json!({
            "submitted": submitted,
            "fields": receipt_fields,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use botseat_core::chat::{UserFormField, UserFormFieldType, parse_user_form_receipt};
    use std::sync::{Arc, Mutex};

    fn sample_form_spec() -> UserFormSpec {
        UserFormSpec {
            title: "Unraid Login".to_owned(),
            instruction: "Fill password".to_owned(),
            reason: "auth".to_owned(),
            domain: Some("10.255.0.75".to_owned()),
            fields: vec![
                UserFormField {
                    id: "password".to_owned(),
                    label: "Root password".to_owned(),
                    field_type: UserFormFieldType::Password,
                    required: true,
                    secret: true,
                    target: Some("input[name=\"password\"]".to_owned()),
                    options: None,
                },
                UserFormField {
                    id: "otp".to_owned(),
                    label: "OTP".to_owned(),
                    field_type: UserFormFieldType::Otp,
                    required: false,
                    secret: true,
                    target: Some("#otp".to_owned()),
                    options: None,
                },
                UserFormField {
                    id: "missing_el".to_owned(),
                    label: "Missing".to_owned(),
                    field_type: UserFormFieldType::Text,
                    required: false,
                    secret: false,
                    target: Some("#does-not-exist".to_owned()),
                    options: None,
                },
            ],
            submit_after_fill: false,
        }
    }

    type CapturedBrowserCall = Arc<Mutex<Option<(Option<String>, Option<String>, Value)>>>;

    #[tokio::test]
    async fn fill_user_form_with_auth_maps_filled_skipped_and_missing_fields() {
        let captured: CapturedBrowserCall = Arc::new(Mutex::new(None));
        let app = Router::new()
            .route(
                "/v1/browser/call",
                post(
                    |State(cap): State<CapturedBrowserCall>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let epoch = headers
                            .get("x-botseat-control-epoch")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        *cap.lock().unwrap() = Some((auth, epoch, body));
                        Json(json!({
                            "ok": true,
                            "tool": "browser_fill_form",
                            "data": {
                                "filled": 1,
                                "total": 2,
                                "submitted": false,
                                "results": [
                                    { "index": 0, "matched": true },
                                    { "index": 1, "matched": false }
                                ]
                            }
                        }))
                    },
                ),
            )
            .with_state(captured.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = HttpComputerClient::new(None);
        let spec = sample_form_spec();
        let mut values = serde_json::Map::new();
        values.insert("password".to_owned(), json!("TopSecretPass!77"));
        values.insert("missing_el".to_owned(), json!("plain-val"));

        let bot_id = Uuid::new_v4();
        let raw_receipt = client
            .fill_user_form_with_auth(
                &format!("http://{addr}"),
                Some("tok-123"),
                Some(9),
                bot_id,
                &spec,
                &values,
            )
            .await
            .unwrap()
            .expect("must return host fill receipt");

        let (auth, epoch, body) = captured.lock().unwrap().clone().unwrap();
        assert_eq!(auth.as_deref(), Some("Bearer tok-123"));
        assert_eq!(epoch.as_deref(), Some("9"));
        assert_eq!(body["tool"], "browser_fill_form");
        assert_eq!(body["botId"], bot_id.to_string());
        assert_eq!(body["args"]["__secretFill"], true);
        assert_eq!(body["args"]["__expectedHostname"], "10.255.0.75");
        assert_eq!(
            body["args"]["fields"][0]["selector"],
            "input[name=\"password\"]"
        );
        assert_eq!(body["args"]["fields"][0]["value"], "TopSecretPass!77");

        let declared: Vec<String> = spec.fields.iter().map(|f| f.id.clone()).collect();
        let receipt = parse_user_form_receipt(&raw_receipt, &declared).unwrap();
        assert!(!receipt.submitted);
        assert_eq!(receipt.fields[0].field_id, "password");
        assert_eq!(receipt.fields[0].status, UserFormReceiptStatus::Filled);
        assert_eq!(receipt.fields[0].diagnostic.as_deref(), Some("ok"));
        assert_eq!(receipt.fields[1].field_id, "otp");
        assert_eq!(receipt.fields[1].status, UserFormReceiptStatus::Unfilled);
        assert_eq!(
            receipt.fields[1].diagnostic.as_deref(),
            Some("user_skipped")
        );
        assert_eq!(receipt.fields[2].field_id, "missing_el");
        assert_eq!(receipt.fields[2].status, UserFormReceiptStatus::Unfilled);
        assert_eq!(
            receipt.fields[2].diagnostic.as_deref(),
            Some("target_not_found")
        );
        assert!(!raw_receipt.to_string().contains("TopSecretPass!77"));

        server.abort();
    }

    #[tokio::test]
    async fn fill_user_form_with_auth_maps_hostname_mismatch_and_server_fallback() {
        let app = Router::new().route(
            "/v1/browser/call",
            post(|| async move {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "error": "browser_tool_failed",
                        "message": "credential_hostname_mismatch: active page hostname 'example.com' does not match approved target '10.255.0.75'"
                    })),
                )
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = HttpComputerClient::new(None);
        let spec = sample_form_spec();
        let mut values = serde_json::Map::new();
        values.insert("password".to_owned(), json!("TopSecretPass!88"));

        let raw_receipt = client
            .fill_user_form_with_auth(
                &format!("http://{addr}"),
                None,
                None,
                Uuid::new_v4(),
                &spec,
                &values,
            )
            .await
            .unwrap()
            .expect("hostname mismatch must produce honest domain_mismatch receipt");

        let declared: Vec<String> = spec.fields.iter().map(|f| f.id.clone()).collect();
        let receipt = parse_user_form_receipt(&raw_receipt, &declared).unwrap();
        assert_eq!(receipt.fields[0].status, UserFormReceiptStatus::Unfilled);
        assert_eq!(
            receipt.fields[0].diagnostic.as_deref(),
            Some("domain_mismatch")
        );
        assert_eq!(
            receipt.fields[1].diagnostic.as_deref(),
            Some("user_skipped")
        );
        assert!(!raw_receipt.to_string().contains("TopSecretPass!88"));

        server.abort();
    }
}
