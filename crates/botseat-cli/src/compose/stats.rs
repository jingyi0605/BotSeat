//! Container runtime state parsing (`compose ps --format json`) and deduplicated
//! CPU/memory/disk attribution for `botseat containers --json --stats`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Parsed container entry from `docker compose ps --format json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerSnapshot {
    pub id: String,
    pub name: String,
    pub service: String,
    pub image: String,
    pub state: String,
    pub health: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_usage_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_usage_bytes: Option<u64>,
}

/// Top-level `botseat containers --json` response (`LocalContainersSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalContainersSnapshot {
    pub schema_version: u32,
    pub engine_running: bool,
    pub containers: Vec<ContainerSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_disk_usage_bytes: Option<u64>,
}

/// Parse `docker compose ps --format json` output (handles both NDJSON and JSON array formats).
pub fn parse_compose_ps_json(raw: &str) -> Vec<ContainerSnapshot> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let values: Vec<serde_json::Value> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).unwrap_or_default()
    } else {
        trimmed
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
            .collect()
    };

    values
        .into_iter()
        .map(|v| {
            let str_field = |k: &str| {
                v.get(k)
                    .and_then(|val| val.as_str())
                    .unwrap_or_default()
                    .to_owned()
            };
            let health = v
                .get("Health")
                .and_then(|val| val.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            ContainerSnapshot {
                id: str_field("ID"),
                name: str_field("Name"),
                service: str_field("Service"),
                image: str_field("Image"),
                state: str_field("State").to_ascii_lowercase(),
                health,
                cpu_percent: None,
                memory_usage_bytes: None,
                memory_limit_bytes: None,
                disk_usage_bytes: None,
            }
        })
        .collect()
}

/// Attribute shared image and volume disk usage with single-owner deduplication so shared
/// resources (such as `botseat_agent_data` mounted by both `worker` and `computer`) are
/// never double-counted.
pub fn attribute_deduplicated_disk_usage(
    containers: &mut [ContainerSnapshot],
    container_rw_bytes: &BTreeMap<String, u64>,
    image_bytes: &BTreeMap<String, u64>,
    container_volumes: &BTreeMap<String, Vec<String>>,
    volume_bytes: &BTreeMap<String, u64>,
) -> u64 {
    let mut claimed_images = BTreeSet::new();
    let mut claimed_volumes = BTreeSet::new();
    let mut grand_total = 0u64;

    for c in containers.iter_mut() {
        let mut total = container_rw_bytes.get(&c.id).copied().unwrap_or(0);
        if !c.image.is_empty() && claimed_images.insert(c.image.clone()) {
            total = total.saturating_add(image_bytes.get(&c.image).copied().unwrap_or(0));
        }
        if let Some(vols) = container_volumes.get(&c.id) {
            for vol in vols {
                if claimed_volumes.insert(vol.clone()) {
                    total = total.saturating_add(volume_bytes.get(vol).copied().unwrap_or(0));
                }
            }
        }
        c.disk_usage_bytes = Some(total);
        grand_total = grand_total.saturating_add(total);
    }

    grand_total
}

/// Parse Docker human-readable byte sizes such as `128MiB`, `1.5GiB`, `512kB`, `1024B`.
pub fn parse_docker_human_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() || s == "--" {
        return None;
    }
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let num: f64 = s[..idx].parse().ok()?;
    let unit = s[idx..].trim().to_ascii_lowercase();
    let mult: f64 = match unit.as_str() {
        "" | "b" => 1.0,
        "kb" => 1_000.0,
        "kib" => 1_024.0,
        "mb" => 1_000_000.0,
        "mib" => 1_048_576.0,
        "gb" => 1_000_000_000.0,
        "gib" => 1_073_741_824.0,
        "tb" => 1_000_000_000_000.0,
        "tib" => 1_099_511_627_776.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_shared_volumes_and_images_across_dual_containers() {
        let ps = concat!(
            r#"{"ID":"c1","Name":"botseat-worker-1","Service":"worker","Image":"botseat-worker:1","State":"running","Health":"healthy"}"#,
            "\n",
            r#"{"ID":"c2","Name":"botseat-computer-1","Service":"computer","Image":"botseat-computer:1","State":"running","Health":"healthy"}"#
        );
        let mut containers = parse_compose_ps_json(ps);
        assert_eq!(containers.len(), 2);

        let rw = BTreeMap::from([("c1".to_owned(), 100), ("c2".to_owned(), 200)]);
        let imgs = BTreeMap::from([
            ("botseat-worker:1".to_owned(), 1000),
            ("botseat-computer:1".to_owned(), 2000),
        ]);
        let cvols = BTreeMap::from([
            (
                "c1".to_owned(),
                vec![
                    "botseat_worker_pg".to_owned(),
                    "botseat_agent_data".to_owned(),
                ],
            ),
            (
                "c2".to_owned(),
                vec![
                    "botseat_agent_data".to_owned(),
                    "botseat_workspace".to_owned(),
                ],
            ),
        ]);
        let vbytes = BTreeMap::from([
            ("botseat_worker_pg".to_owned(), 5000),
            ("botseat_agent_data".to_owned(), 3000),
            ("botseat_workspace".to_owned(), 4000),
        ]);

        let total = attribute_deduplicated_disk_usage(&mut containers, &rw, &imgs, &cvols, &vbytes);
        // Shared `botseat_agent_data` (3000) counted ONLY once (on worker).
        assert_eq!(
            containers[0].disk_usage_bytes,
            Some(100 + 1000 + 5000 + 3000)
        );
        assert_eq!(containers[1].disk_usage_bytes, Some(200 + 2000 + 4000));
        assert_eq!(total, 15_300);
    }
}
