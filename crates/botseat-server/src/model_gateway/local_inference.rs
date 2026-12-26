//! Read-only discovery on the machine that will actually perform inference.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::{Json, extract::State};
use botseat_core::inference::{INFERENCE_PROVIDER_PRESETS, InferenceApiFormat, ProviderGroup};
use botseat_messaging::{ProviderAuthMaterial, discover_provider_models};
use futures_util::future::join_all;
use serde::Serialize;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LocalEndpoint {
    base_url: String,
    preset_ids: Vec<&'static str>,
    model_ids: Vec<String>,
}

// Take only a local port from the server's environment. Never accept a target URL from the client.
fn configured_port(id: &str, env: &impl Fn(&str) -> Option<String>) -> Option<u16> {
    let port = match id {
        "omlx-local" => env("OMLX_PORT")?.parse().ok()?,
        "llama-cpp-local" => env("LLAMA_ARG_PORT")?.parse().ok()?,
        "ollama-local" => {
            let host = env("OLLAMA_HOST")?;
            let authority = host
                .trim()
                .trim_start_matches("http://")
                .trim_end_matches('/');
            let (host, port) = authority.rsplit_once(':')?;
            if !matches!(host, "127.0.0.1" | "localhost" | "0.0.0.0") {
                return None;
            }
            port.parse().ok()?
        }
        _ => return None,
    };
    Some(port).filter(|p| *p != 0)
}

fn candidates(env: impl Fn(&str) -> Option<String>) -> BTreeMap<String, Vec<&'static str>> {
    let mut endpoints = BTreeMap::<String, Vec<_>>::new();
    for preset in INFERENCE_PROVIDER_PRESETS
        .iter()
        .filter(|p| p.group == ProviderGroup::Local)
    {
        let Some(default) = preset.endpoints.openai_completions else {
            continue;
        };
        let url = configured_port(preset.id, &env)
            .map(|port| format!("http://127.0.0.1:{port}/v1"))
            .unwrap_or_else(|| default.to_owned());
        // Several runtimes share the same OpenAI-compatible URL. A response identifies
        // a working endpoint, not the particular runtime behind it.
        endpoints.entry(url).or_default().push(preset.id);
    }
    endpoints
}

pub(super) async fn detect(State(state): State<AppState>) -> ApiResult<Json<Vec<LocalEndpoint>>> {
    if state.config.is_enterprise() {
        return Ok(Json(Vec::new()));
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| {
            ApiError::unavailable("local_discovery_failed", "Cannot check local models")
        })?;
    let endpoints = candidates(|key| std::env::var(key).ok());
    let probes = endpoints
        .into_iter()
        .map(|(url, presets)| probe(&client, url, presets));
    Ok(Json(join_all(probes).await.into_iter().flatten().collect()))
}

async fn probe(
    client: &reqwest::Client,
    base_url: String,
    preset_ids: Vec<&'static str>,
) -> Option<LocalEndpoint> {
    let models = tokio::time::timeout(
        Duration::from_millis(1800),
        discover_provider_models(
            client,
            "local",
            InferenceApiFormat::OpenaiCompletions,
            &base_url,
            &ProviderAuthMaterial::default(),
        ),
    )
    .await
    .ok()?
    .ok()?;
    if models.is_empty() {
        return None;
    }
    Some(LocalEndpoint {
        base_url,
        preset_ids,
        model_ids: models.into_iter().map(|m| m.id).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_ports_are_grouped_and_nonlocal_overrides_are_ignored() {
        let defaults = candidates(|_| None);
        assert_eq!(defaults.len(), 5);
        assert_eq!(
            defaults["http://127.0.0.1:8080/v1"],
            ["mlx-lm-local", "llama-cpp-local", "localai-local"]
        );
        let configured = candidates(|key| match key {
            "LLAMA_ARG_PORT" => Some("9010".into()),
            "OMLX_PORT" => Some("0".into()),
            "OLLAMA_HOST" => Some("https://remote.example:9011".into()),
            _ => None,
        });
        assert_eq!(configured["http://127.0.0.1:9010/v1"], ["llama-cpp-local"]);
        assert_eq!(configured["http://localhost:11434/v1"], ["ollama-local"]);
        assert_eq!(configured["http://127.0.0.1:8000/v1"].len(), 2);
    }
}
