//! Unauthenticated health probe (`GET /health`, `GET /api/v0/health`) with
//! single-flight deduplication, 2-second response cache, and 10-second per-probe timeout.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::SandboxProviderKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Mutex;

use crate::computer_client::ComputerClient;
use crate::config::ServerConfig;
use crate::state::AppState;
use crate::version::{SystemVersionView, build_system_version};

const HEALTH_CACHE_TTL: Duration = Duration::from_secs(2);
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
// Bounded probe timeout when the companion cloud computer may be hibernated on demand
// (keeps `/api/v0/health` well inside Kubernetes' default 1s readinessProbe timeout).
const ON_DEMAND_COMPUTER_PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Dependency readiness snapshot returned inside `/health` and `/api/v0/client-runtime`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeHealthView {
    pub server: String,
    pub database: String,
    pub queue: String,
    pub computer: String,
    pub inference: String,
    pub transcription: String,
}

/// Full response returned by `GET /health` and `GET /api/v0/health`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub runtime: RuntimeHealthView,
    pub release: SystemVersionView,
}

struct CachedHealth {
    response: HealthResponse,
    probed_at: Instant,
}

/// Single-flight + 2-second cached health probe service.
pub struct HealthProbeService {
    cache: Mutex<Option<CachedHealth>>,
    http: reqwest::Client,
}

impl Default for HealthProbeService {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthProbeService {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(HEALTH_PROBE_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            cache: Mutex::new(None),
            http,
        }
    }

    /// Clear cached health probe immediately (useful in chaos tests / after state change).
    pub async fn invalidate(&self) {
        let mut guard = self.cache.lock().await;
        *guard = None;
    }

    /// Probe all dependencies in parallel with single-flight protection and 2-second caching.
    pub async fn probe(
        &self,
        pool: &PgPool,
        config: &ServerConfig,
        computer: &Arc<dyn ComputerClient>,
        update_channel: &str,
    ) -> HealthResponse {
        let mut guard = self.cache.lock().await;
        if let Some(cached) = guard.as_ref()
            && cached.probed_at.elapsed() < HEALTH_CACHE_TTL
        {
            return cached.response.clone();
        }

        let (database, queue, computer_status, inference, transcription) = tokio::join!(
            probe_database(pool),
            probe_queue(pool),
            probe_computer(pool, config, computer),
            probe_inference(pool, config, &self.http),
            probe_transcription(pool),
        );

        let computer_ok = match config.space_env.sandbox_provider {
            SandboxProviderKind::Docker => {
                if config.is_enterprise() {
                    matches!(computer_status.as_str(), "ready" | "on_demand")
                } else {
                    computer_status == "ready"
                }
            }
            SandboxProviderKind::OsSandbox => computer_status == "ready",
            SandboxProviderKind::None => computer_status == "disabled",
            SandboxProviderKind::LocalVm
            | SandboxProviderKind::Wuying
            | SandboxProviderKind::E2b
            | SandboxProviderKind::Daytona
            | SandboxProviderKind::Boat => {
                matches!(computer_status.as_str(), "ready" | "on_demand")
            }
        };
        let core_ready = database == "ready" && queue == "ready" && computer_ok;
        let server_status = if core_ready { "ready" } else { "degraded" };

        let runtime = RuntimeHealthView {
            server: server_status.to_owned(),
            database,
            queue,
            computer: computer_status,
            inference,
            transcription,
        };
        let response = HealthResponse {
            status: server_status.to_owned(),
            runtime,
            release: build_system_version(config, update_channel),
        };

        *guard = Some(CachedHealth {
            response: response.clone(),
            probed_at: Instant::now(),
        });

        response
    }
}

async fn probe_database(pool: &PgPool) -> String {
    let res = tokio::time::timeout(
        HEALTH_PROBE_TIMEOUT,
        sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool),
    )
    .await;
    match res {
        Ok(Ok(1)) => "ready".to_owned(),
        _ => "unavailable".to_owned(),
    }
}

async fn probe_queue(pool: &PgPool) -> String {
    let res = tokio::time::timeout(
        HEALTH_PROBE_TIMEOUT,
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)::bigint FROM job_queue WHERE status = 'queued'",
        )
        .fetch_one(pool),
    )
    .await;
    match res {
        Ok(Ok(_)) => "ready".to_owned(),
        _ => "unavailable".to_owned(),
    }
}

async fn probe_computer(
    pool: &PgPool,
    config: &ServerConfig,
    computer: &Arc<dyn ComputerClient>,
) -> String {
    match config.space_env.sandbox_provider {
        SandboxProviderKind::None => "disabled".to_owned(),
        SandboxProviderKind::OsSandbox => {
            let report = tokio::task::spawn_blocking(botseat_os_sandbox::probe_os_sandbox)
                .await
                .ok();
            if report.is_some_and(|r| r.available) {
                "ready".to_owned()
            } else {
                "unavailable".to_owned()
            }
        }
        SandboxProviderKind::LocalVm
        | SandboxProviderKind::Wuying
        | SandboxProviderKind::E2b
        | SandboxProviderKind::Daytona
        | SandboxProviderKind::Boat => {
            let explicit_url = config
                .computer_base_url
                .clone()
                .filter(|u| !u.trim().is_empty());
            match explicit_url {
                Some(base_url) => {
                    match tokio::time::timeout(
                        HEALTH_PROBE_TIMEOUT,
                        computer.probe_health(&base_url),
                    )
                    .await
                    {
                        Ok(true) => "ready".to_owned(),
                        // On-demand cloud / local-vm sandboxes may be hibernated when idle;
                        // an unreachable endpoint MUST report `on_demand` rather than degrading health to 503.
                        _ => "on_demand".to_owned(),
                    }
                }
                None => "on_demand".to_owned(),
            }
        }
        SandboxProviderKind::Docker => {
            let db_default_url = tokio::time::timeout(
                Duration::from_secs(2),
                sqlx::query_scalar::<_, String>(
                    "SELECT base_url FROM computers WHERE role = 'default' AND lifecycle_state IN ('ready', 'degraded') ORDER BY updated_at DESC LIMIT 1",
                )
                .fetch_optional(pool),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();

            let target_url = if db_default_url.is_some() {
                db_default_url
            } else {
                let any_dismissed = !config.is_enterprise()
                    && tokio::time::timeout(
                        Duration::from_secs(2),
                        botseat_db::ComputersRepo::new(pool.clone())
                            .has_any_default_auto_seed_dismissed(),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);
                if any_dismissed {
                    None
                } else {
                    config
                        .computer_base_url
                        .clone()
                        .filter(|u| !u.trim().is_empty())
                }
            };

            let Some(base_url) = target_url else {
                // Standalone worker mode without a configured external computer endpoint reports ready.
                return "ready".to_owned();
            };

            let probe_timeout = if config.is_enterprise() {
                ON_DEMAND_COMPUTER_PROBE_TIMEOUT
            } else {
                HEALTH_PROBE_TIMEOUT
            };
            match tokio::time::timeout(probe_timeout, computer.probe_health(&base_url)).await {
                Ok(true) => "ready".to_owned(),
                // Enterprise employee instances independently hibernate and wake the companion
                // cloud computer on demand (`WorkerOnly` auto-wake & two-phase hibernation).
                // An unreachable companion computer MUST report `on_demand` rather than
                // degrading Worker `/api/v0/health` to HTTP 503.
                _ if config.is_enterprise() => "on_demand".to_owned(),
                _ => "unavailable".to_owned(),
            }
        }
    }
}

async fn probe_inference(pool: &PgPool, config: &ServerConfig, http: &reqwest::Client) -> String {
    if let Some(url) = config.inference_probe_url.as_deref() {
        let res = tokio::time::timeout(HEALTH_PROBE_TIMEOUT, http.get(url).send()).await;
        return match res {
            Ok(Ok(r)) if r.status().is_success() => "ready".to_owned(),
            _ => "unavailable".to_owned(),
        };
    }

    if config.is_enterprise() {
        return if config.space_env.hub_url.is_some() {
            "ready".to_owned()
        } else {
            "missing".to_owned()
        };
    }

    let count = tokio::time::timeout(
        HEALTH_PROBE_TIMEOUT,
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)::bigint FROM inference_providers WHERE enabled = true",
        )
        .fetch_one(pool),
    )
    .await;

    match count {
        Ok(Ok(n)) if n > 0 => "ready".to_owned(),
        Ok(Ok(_)) => "missing".to_owned(),
        _ => "unavailable".to_owned(),
    }
}

async fn probe_transcription(pool: &PgPool) -> String {
    let setting = tokio::time::timeout(
        HEALTH_PROBE_TIMEOUT,
        sqlx::query_scalar::<_, Value>(
            "SELECT value FROM system_settings WHERE namespace = 'transcription'",
        )
        .fetch_optional(pool),
    )
    .await;

    match setting {
        Ok(Ok(Some(val))) => {
            let enabled = val.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let provider = val
                .get("provider")
                .or_else(|| val.get("baseUrl"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !enabled || provider.trim().is_empty() {
                "missing".to_owned()
            } else if val.get("invalid").and_then(Value::as_bool).unwrap_or(false) {
                "invalid".to_owned()
            } else {
                "configured".to_owned()
            }
        }
        Ok(Ok(None)) => "missing".to_owned(),
        _ => "missing".to_owned(),
    }
}

/// `GET /health` and `GET /api/v0/health` (unauthenticated).
pub async fn get_health(State(state): State<AppState>) -> Response {
    let channel = state.current_update_channel().await;
    let body = state
        .health
        .probe(&state.pool, &state.config, &state.computer, &channel)
        .await;
    let status = if body.status == "ready" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(body)).into_response()
}
