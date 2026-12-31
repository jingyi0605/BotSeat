//! Cached app counts of the online market, per data source.
//!
//! The official MCP Registry already exceeds 100,000 entries and exposes no total-count
//! endpoint, so crawling it daily is wasteful; it is displayed as a fixed `100,000+` floor and
//! queried on demand only when users browse or search. The remaining sources (ModelScope
//! `total_count` plus the embedded Pipedream / Composio snapshots) are refreshed in a fast
//! background task at most once per day and persisted in
//! `system_settings('online_directory_stats')`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::SettingsNamespace;
use botseat_db::IdentityRepo;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::plugins::managed_snapshot::{self, Vendor};
use crate::plugins::online_github;
use crate::plugins::online_modelscope;
use crate::state::AppState;

/// Data sources in display order. Ids match `OnlineDirectoryApp.source`.
const SOURCES: [&str; 5] = [
    "mcp_registry",
    "modelscope",
    "github_community",
    "pipedream",
    "composio",
];
/// Fixed lower bound shown as `100,000+` for MCP Registry (searched live on demand only).
const MCP_REGISTRY_FLOOR_COUNT: u64 = 100_000;
/// Dynamic counts (ModelScope) are recomputed when older than this.
const REFRESH_INTERVAL_SECS: i64 = 24 * 60 * 60;
/// After a failed refresh, wait this long before trying again.
const RETRY_COOLDOWN_SECS: i64 = 10 * 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stats {
    /// Upstream endpoint the counts belong to; counts of another endpoint are discarded.
    source_key: String,
    /// Completion time of the last refresh in which every source succeeded.
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    counts: BTreeMap<String, u64>,
    /// Last refresh attempt (in memory only; drives the retry cooldown).
    #[serde(skip)]
    attempted_at: Option<DateTime<Utc>>,
}

impl Stats {
    fn new(source_key: &str) -> Self {
        Self {
            source_key: source_key.to_owned(),
            ..Self::default()
        }
    }

    /// True when a refresh should be started now.
    fn needs_refresh(&self, now: DateTime<Utc>) -> bool {
        let complete = SOURCES.iter().all(|s| self.counts.contains_key(*s));
        let fresh = complete
            && self
                .updated_at
                .is_some_and(|t| (now - t).num_seconds() < REFRESH_INTERVAL_SECS);
        if fresh {
            return false;
        }
        self.attempted_at
            .is_none_or(|t| (now - t).num_seconds() >= RETRY_COOLDOWN_SECS)
    }

    fn source_is_capped(&self, source: &str) -> bool {
        source == "mcp_registry"
            && self
                .counts
                .get(source)
                .is_some_and(|&n| n >= MCP_REGISTRY_FLOOR_COUNT)
    }

    fn to_json(&self, refreshing: bool) -> Value {
        let total: u64 = SOURCES
            .iter()
            .filter_map(|s| self.counts.get(*s).copied())
            .sum();
        let any_capped = SOURCES.iter().any(|s| self.source_is_capped(s));
        let sources: Vec<Value> = SOURCES
            .iter()
            .map(|s| {
                let count = self.counts.get(*s).copied();
                let capped = self.source_is_capped(s);
                json!({ "source": s, "count": count, "capped": capped })
            })
            .collect();
        json!({
            "total": total,
            "capped": any_capped,
            "sources": sources,
            "updatedAt": self.updated_at,
            "refreshing": refreshing,
        })
    }
}

fn state_cell() -> &'static Mutex<Option<Stats>> {
    static STATE: OnceLock<Mutex<Option<Stats>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

static REFRESHING: AtomicBool = AtomicBool::new(false);

/// Clears the single-flight flag even if the refresh task panics.
struct RefreshGuard;

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        REFRESHING.store(false, Ordering::SeqCst);
    }
}

fn source_key() -> String {
    format!(
        "{}|{}|{}",
        online_modelscope::base_url(),
        online_github::api_base_url(),
        online_github::plugin_topic()
    )
}

/// Apply `f` to the in-memory stats when they still belong to `key`.
fn update(key: &str, f: impl FnOnce(&mut Stats)) -> Option<Stats> {
    let mut guard = state_cell().lock().ok()?;
    let stats = guard.as_mut().filter(|s| s.source_key == key)?;
    f(stats);
    Some(stats.clone())
}

fn snapshot_of(key: &str) -> Option<Stats> {
    let guard = state_cell().lock().ok()?;
    guard.as_ref().filter(|s| s.source_key == key).cloned()
}

/// In-memory stats, loading the persisted copy on first use.
async fn load(pool: &PgPool, key: &str) -> Stats {
    if let Some(stats) = snapshot_of(key) {
        return stats;
    }
    let persisted = IdentityRepo::new(pool.clone())
        .get_setting(SettingsNamespace::OnlineDirectoryStats)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_value::<Stats>(s.value).ok())
        .filter(|s| s.source_key == key);
    let stats = persisted.unwrap_or_else(|| Stats::new(key));
    if let Ok(mut guard) = state_cell().lock() {
        // A concurrent request may have initialised it first; keep theirs.
        let slot = guard.get_or_insert_with(|| stats.clone());
        if slot.source_key != key {
            *slot = stats.clone();
        }
        return slot.clone();
    }
    stats
}

/// `GET /api/plugins/online-directory/stats`
///
/// Always answers from the cache. `refreshing` tells the client that numbers are being
/// recomputed in the background and a later call will return fresher ones.
pub async fn get_online_directory_stats(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    let key = source_key();
    let mut stats = load(&state.pool, &key).await;
    if stats.needs_refresh(Utc::now()) && start_refresh(&state.pool, &key) {
        stats = snapshot_of(&key).unwrap_or(stats);
    }
    Ok(Json(stats.to_json(REFRESHING.load(Ordering::SeqCst))))
}

/// Start the background refresh unless one is already running. Returns whether it started.
fn start_refresh(pool: &PgPool, key: &str) -> bool {
    if REFRESHING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    update(key, |s| s.attempted_at = Some(Utc::now()));
    let pool = pool.clone();
    let key = key.to_owned();
    tokio::spawn(async move {
        let _guard = RefreshGuard;
        refresh(&pool, &key).await;
    });
    true
}

async fn refresh(pool: &PgPool, key: &str) {
    let (modelscope, github) = tokio::join!(
        online_modelscope::fetch_total(),
        online_github::fetch_total()
    );
    if let Err(err) = &modelscope {
        tracing::warn!(error = ?err, "Failed counting ModelScope MCP servers");
    }
    if let Err(err) = &github {
        tracing::warn!(error = ?err, "Failed counting GitHub community plugins");
    }

    let finished = update(key, |s| {
        s.counts
            .insert("mcp_registry".to_owned(), MCP_REGISTRY_FLOOR_COUNT);
        if let Ok(n) = modelscope {
            s.counts.insert("modelscope".to_owned(), n);
        }
        // Always record a numeric value for github_community (falling back to cached/0 on rate limit)
        // so optional GitHub rate limits never block the overall stats snapshot from completing.
        match github {
            Ok(n) => {
                s.counts.insert("github_community".to_owned(), n);
            }
            Err(_) => {
                s.counts.entry("github_community".to_owned()).or_insert(0);
            }
        }
        s.counts.insert(
            "pipedream".to_owned(),
            managed_snapshot::count(Vendor::Pipedream) as u64,
        );
        s.counts.insert(
            "composio".to_owned(),
            managed_snapshot::count(Vendor::Composio) as u64,
        );
        if modelscope.is_ok() {
            s.updated_at = Some(Utc::now());
        }
    });

    if let Some(stats) = finished.filter(|s| !s.counts.is_empty())
        && let Ok(value) = serde_json::to_value(&stats)
        && let Err(err) = IdentityRepo::new(pool.clone())
            .upsert_setting(SettingsNamespace::OnlineDirectoryStats, &value)
            .await
    {
        tracing::warn!(error = %err, "Failed persisting online directory stats");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn complete_stats(updated_ago_secs: i64) -> Stats {
        let mut s = Stats::new("k");
        s.counts
            .insert("mcp_registry".to_owned(), MCP_REGISTRY_FLOOR_COUNT);
        s.counts.insert("modelscope".to_owned(), 10);
        s.counts.insert("github_community".to_owned(), 4);
        s.counts.insert("pipedream".to_owned(), 10);
        s.counts.insert("composio".to_owned(), 10);
        s.updated_at = Some(Utc::now() - ChronoDuration::seconds(updated_ago_secs));
        s
    }

    #[test]
    fn fresh_complete_stats_are_not_refreshed_but_day_old_ones_are() {
        let now = Utc::now();
        assert!(!complete_stats(60).needs_refresh(now));
        assert!(!complete_stats(REFRESH_INTERVAL_SECS - 60).needs_refresh(now));
        assert!(complete_stats(REFRESH_INTERVAL_SECS + 60).needs_refresh(now));
    }

    #[test]
    fn missing_stats_refresh_once_then_respect_the_retry_cooldown() {
        let now = Utc::now();
        let mut s = Stats::new("k");
        assert!(s.needs_refresh(now), "never computed");
        s.attempted_at = Some(now - ChronoDuration::seconds(30));
        assert!(!s.needs_refresh(now), "just attempted");
        s.attempted_at = Some(now - ChronoDuration::seconds(RETRY_COOLDOWN_SECS + 1));
        assert!(s.needs_refresh(now), "cooldown elapsed");
    }

    #[test]
    fn partial_counts_are_retried_even_when_updated_recently() {
        let mut s = complete_stats(60);
        s.counts.remove("modelscope");
        assert!(s.needs_refresh(Utc::now()));
    }

    #[test]
    fn json_lists_every_source_in_order_and_marks_registry_floor_capped() {
        let mut s = Stats::new("k");
        s.counts
            .insert("mcp_registry".to_owned(), MCP_REGISTRY_FLOOR_COUNT);
        s.counts.insert("modelscope".to_owned(), 5);
        s.counts.insert("pipedream".to_owned(), 7);
        s.counts.insert("retired_source".to_owned(), 99);
        let v = s.to_json(false);
        assert_eq!(v["total"], MCP_REGISTRY_FLOOR_COUNT + 12);
        assert_eq!(v["capped"], true);
        assert_eq!(v["refreshing"], false);
        assert!(v["updatedAt"].is_null());
        let sources = v["sources"].as_array().unwrap();
        let ids: Vec<&str> = sources
            .iter()
            .map(|e| e["source"].as_str().unwrap())
            .collect();
        assert_eq!(ids, SOURCES);
        assert_eq!(sources[0]["count"], MCP_REGISTRY_FLOOR_COUNT);
        assert_eq!(sources[0]["capped"], true);
        assert_eq!(sources[1]["count"], 5);
        assert_eq!(sources[1]["capped"], false);
        assert!(sources[2]["count"].is_null(), "unknown count is null");
        assert!(sources[4]["count"].is_null(), "unknown count is null");
    }

    #[test]
    fn persisted_stats_round_trip_without_the_in_memory_attempt_time() {
        let mut s = complete_stats(10);
        s.attempted_at = Some(Utc::now());
        let back: Stats = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.counts, s.counts);
        assert_eq!(back.source_key, "k");
        assert!(back.updated_at.is_some());
        assert!(back.attempted_at.is_none());
    }
}
