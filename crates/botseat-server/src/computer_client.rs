//! Trait abstraction for communicating with `computer` containers (health probe,
//! `POST /v1/turns/:runId/cancel`, and `POST /v1/bots/:botId/background-shells/stop`).

use std::time::Duration;

use async_trait::async_trait;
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

    /// Send `POST /v1/bots/:botId/background-shells/stop` to stop background PTY shells.
    async fn stop_background_shells(
        &self,
        base_url: &str,
        bot_id: Uuid,
        run_ids: &[Uuid],
    ) -> Result<(), String>;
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

    fn attach_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = &self.control_token {
            req.bearer_auth(tok)
        } else {
            req
        }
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
        let url = format!(
            "{}/v1/turns/{}/cancel",
            base_url.trim_end_matches('/'),
            run_id
        );
        let resp = match self.attach_auth(self.http.post(&url)).send().await {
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
        let url = format!(
            "{}/v1/bots/{}/background-shells/stop",
            base_url.trim_end_matches('/'),
            bot_id
        );
        let resp = self
            .attach_auth(
                self.http
                    .post(&url)
                    .json(&serde_json::json!({ "runIds": run_ids })),
            )
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().is_success() || resp.status().as_u16() == 404 {
            Ok(())
        } else {
            Err(format!("background shells stop failed: {}", resp.status()))
        }
    }
}
