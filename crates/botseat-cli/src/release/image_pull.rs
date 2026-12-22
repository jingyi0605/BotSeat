//! Multi-mirror container registry speed probing and content-hashed Compose image overrides
//! (`compose.yaml.images-<hash>.json`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use reqwest::Client;

use crate::config::atomic::write_atomic_0600;
use crate::config::paths::InstallationPaths;
use crate::errors::CliResult;
use crate::release::verify::sha256_hex;

/// Candidate registry prefixes probed for managed-engine image pulls.
pub const DEFAULT_IMAGE_MIRRORS: &[&str] = &["ghcr.io/jingyi0605", "ghcr.m.daocloud.io/jingyi0605"];

/// Probe candidate image registry endpoints concurrently and return the fastest reachable prefix.
pub async fn select_fastest_image_prefix(candidates: &[&str], timeout: Duration) -> String {
    if candidates.is_empty() {
        return DEFAULT_IMAGE_MIRRORS[0].to_owned();
    }
    let Ok(client) = Client::builder().timeout(timeout).build() else {
        return candidates[0].to_owned();
    };

    let mut handles = Vec::new();
    for &prefix in candidates {
        let c = client.clone();
        let owned = prefix.to_owned();
        handles.push(tokio::spawn(async move {
            let host = owned.split('/').next().unwrap_or(&owned);
            let probe_url = format!("https://{host}/v2/");
            let start = Instant::now();
            match c.get(&probe_url).send().await {
                Ok(resp) if resp.status().as_u16() < 500 => Some((owned, start.elapsed())),
                _ => None,
            }
        }));
    }

    let mut best: Option<(String, Duration)> = None;
    for h in handles {
        if let Ok(Some((prefix, elapsed))) = h.await
            && best.as_ref().is_none_or(|(_, d)| elapsed < *d)
        {
            best = Some((prefix, elapsed));
        }
    }

    best.map(|(p, _)| p)
        .unwrap_or_else(|| candidates[0].to_owned())
}

/// Write a compose-content-hash-isolated image override file (`compose.yaml.images-<hash12>.json`)
/// so rollbacks never inherit mismatched mirror overrides.
pub fn write_compose_image_override(
    paths: &InstallationPaths,
    compose_bytes: &[u8],
    image_prefix: &str,
    version: &str,
) -> CliResult<PathBuf> {
    let hash = sha256_hex(compose_bytes);
    let target = paths.compose_images_override(&hash[..12]);
    let prefix = image_prefix.trim_end_matches('/');
    let override_doc = serde_json::json!({
        "services": {
            "worker": {
                "image": format!("{prefix}/botseat-worker:{version}")
            },
            "computer": {
                "image": format!("{prefix}/botseat-computer:{version}")
            }
        }
    });
    write_atomic_0600(&target, &serde_json::to_vec_pretty(&override_doc)?)?;
    Ok(target)
}
