//! Multi-mirror container registry speed probing and content-hashed Compose image overrides
//! (`compose.yaml.images-<hash>.json`), preserving immutable `@sha256:...` digests when present.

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

/// Extract an immutable `@sha256:<64hex>` digest for `botseat-<service>` from `compose_text`, if present.
fn extract_pinned_digest(compose_text: &str, service: &str) -> Option<String> {
    let needle = format!("botseat-{service}@sha256:");
    let start = compose_text.find(&needle)? + needle.len();
    let candidate = compose_text.get(start..start + 64)?;
    if candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("sha256:{}", candidate.to_ascii_lowercase()))
    } else {
        None
    }
}

fn image_ref_for_service(compose_text: &str, prefix: &str, service: &str, version: &str) -> String {
    if let Some(digest) = extract_pinned_digest(compose_text, service) {
        format!("{prefix}/botseat-{service}@{digest}")
    } else {
        format!("{prefix}/botseat-{service}:{version}")
    }
}

/// Write a compose-content-hash-isolated image override file (`compose.yaml.images-<hash12>.json`)
/// so rollbacks never inherit mismatched mirror overrides and digest-pinned services keep their
/// immutable `@sha256:...` digests.
pub fn write_compose_image_override(
    paths: &InstallationPaths,
    compose_bytes: &[u8],
    image_prefix: &str,
    version: &str,
) -> CliResult<PathBuf> {
    let hash = sha256_hex(compose_bytes);
    let target = paths.compose_images_override(&hash[..12]);
    let prefix = image_prefix.trim_end_matches('/');
    let compose_text = String::from_utf8_lossy(compose_bytes);

    let mut services = serde_json::Map::new();
    services.insert(
        "worker".to_owned(),
        serde_json::json!({
            "image": image_ref_for_service(&compose_text, prefix, "worker", version)
        }),
    );
    services.insert(
        "computer".to_owned(),
        serde_json::json!({
            "image": image_ref_for_service(&compose_text, prefix, "computer", version)
        }),
    );
    if compose_text.contains("botseat-voice-local") {
        services.insert(
            "voice-local".to_owned(),
            serde_json::json!({
                "image": image_ref_for_service(&compose_text, prefix, "voice-local", version)
            }),
        );
    }

    let override_doc = serde_json::json!({
        "services": services
    });
    write_atomic_0600(&target, &serde_json::to_vec_pretty(&override_doc)?)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_pinned_digests_when_overriding_registry_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let dw = "a".repeat(64);
        let dc = "b".repeat(64);
        let dv = "c".repeat(64);
        let compose = format!(
            "services:\n  worker:\n    image: ghcr.io/jingyi0605/botseat-worker@sha256:{dw}\n  computer:\n    image: ghcr.io/jingyi0605/botseat-computer@sha256:{dc}\n  voice-local:\n    image: ghcr.io/jingyi0605/botseat-voice-local@sha256:{dv}\n"
        );
        let path = write_compose_image_override(
            &paths,
            compose.as_bytes(),
            "ghcr.m.daocloud.io/jingyi0605",
            "0.2.0",
        )
        .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            parsed["services"]["worker"]["image"],
            format!("ghcr.m.daocloud.io/jingyi0605/botseat-worker@sha256:{dw}")
        );
        assert_eq!(
            parsed["services"]["computer"]["image"],
            format!("ghcr.m.daocloud.io/jingyi0605/botseat-computer@sha256:{dc}")
        );
        assert_eq!(
            parsed["services"]["voice-local"]["image"],
            format!("ghcr.m.daocloud.io/jingyi0605/botseat-voice-local@sha256:{dv}")
        );
    }
}
