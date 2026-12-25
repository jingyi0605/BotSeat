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
}
