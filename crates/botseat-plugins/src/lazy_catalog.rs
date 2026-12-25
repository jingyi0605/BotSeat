//! Intelligent `LazyToolCatalog` (`FP-075`, Requirement 9.3).
//!
//! When the total Bot-visible external tools exceed `threshold` (default 20), folds long-tail
//! tools behind 3 meta-tools (`catalog_search`, `catalog_load`, `catalog_execute`) with a
//! hard 100 KB per-load schema budget. Direct slots are filled first by user `Pin` overrides
//! (never `Lazy`), then dynamically by `AutoToolSelector` using exponentially-decayed invocation
//! frequency plus current session task context keyword relevance.

use std::collections::{BTreeMap, BTreeSet};

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::host_gate::DiscoveredMcpTool;

/// Default threshold beyond which `LazyToolCatalog` automatically activates.
pub const DEFAULT_LAZY_TOOL_THRESHOLD: usize = 20;
/// Hard per-load schema budget (100 KB) to prevent context explosion.
pub const MAX_CATALOG_LOAD_SCHEMA_BYTES: usize = 100 * 1024;
/// Half-life in hours for exponential frequency decay.
pub const USAGE_DECAY_HALF_LIFE_HOURS: f64 = 72.0;

pub const META_TOOL_CATALOG_SEARCH: &str = "catalog_search";
pub const META_TOOL_CATALOG_LOAD: &str = "catalog_load";
pub const META_TOOL_CATALOG_EXECUTE: &str = "catalog_execute";

/// User advanced per-tool visibility override (`Pin` / `Lazy` / `Auto`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolPinMode {
    #[default]
    Auto,
    Pin,
    Lazy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogToolEntry {
    pub tool_id: String,
    pub group: String,
    pub connection_id: String,
    pub plugin_key: String,
    pub descriptor: DiscoveredMcpTool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsageStats {
    pub call_count: u64,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LazyCatalogConfig {
    pub threshold: usize,
    pub max_load_schema_bytes: usize,
    /// Per-tool user override (`tool_id` -> `Auto` | `Pin` | `Lazy`).
    #[serde(default)]
    pub pin_overrides: BTreeMap<String, ToolPinMode>,
}

impl Default for LazyCatalogConfig {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_LAZY_TOOL_THRESHOLD,
            max_load_schema_bytes: MAX_CATALOG_LOAD_SCHEMA_BYTES,
            pin_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedCatalogView {
    pub lazy_mode_active: bool,
    pub total_tools: usize,
    pub direct_tools: Vec<CatalogToolEntry>,
    pub deferred_tools: Vec<CatalogToolEntry>,
    pub meta_tools: Vec<DiscoveredMcpTool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSearchHit {
    pub tool_id: String,
    pub group: String,
    pub name: String,
    pub description: Option<String>,
    pub read_only: bool,
    pub pin_mode: ToolPinMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogLoadResponse {
    pub loaded: Vec<CatalogToolEntry>,
    pub skipped_due_to_budget: Vec<String>,
    pub total_schema_bytes: usize,
}

/// Intelligent `LazyToolCatalog` combining auto-selection + manual overrides + meta-tools.
#[derive(Debug, Clone)]
pub struct LazyToolCatalog {
    config: LazyCatalogConfig,
    entries: BTreeMap<String, CatalogToolEntry>,
    usage: BTreeMap<String, ToolUsageStats>,
}

impl LazyToolCatalog {
    pub fn new(config: LazyCatalogConfig) -> Self {
        Self {
            config,
            entries: BTreeMap::new(),
            usage: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> &LazyCatalogConfig {
        &self.config
    }

    pub fn register_tool(&mut self, entry: CatalogToolEntry) {
        self.entries.insert(entry.tool_id.clone(), entry);
    }

    pub fn set_pin_mode(&mut self, tool_id: impl Into<String>, mode: ToolPinMode) {
        let id = tool_id.into();
        if mode == ToolPinMode::Auto {
            self.config.pin_overrides.remove(&id);
        } else {
            self.config.pin_overrides.insert(id, mode);
        }
    }

    pub fn pin_mode_of(&self, tool_id: &str) -> ToolPinMode {
        self.config
            .pin_overrides
            .get(tool_id)
            .copied()
            .unwrap_or(ToolPinMode::Auto)
    }

    pub fn record_invocation(&mut self, tool_id: &str, now: DateTime<Utc>) {
        let stat = self.usage.entry(tool_id.to_owned()).or_default();
        stat.call_count = stat.call_count.saturating_add(1);
        stat.last_used_at = Some(now);
    }

    pub fn get_entry(&self, tool_id: &str) -> Option<&CatalogToolEntry> {
        self.entries.get(tool_id)
    }

    /// Return all registered tools in deterministic key order (used by Tier 3 `FindTools` catalog).
    pub fn all_entries(&self) -> Vec<CatalogToolEntry> {
        self.entries.values().cloned().collect()
    }

    /// Compute the active direct vs deferred tool split for the current session task context.
    pub fn resolve_view(&self, task_context: &str, now: DateTime<Utc>) -> ResolvedCatalogView {
        let total = self.entries.len();
        let threshold = self.config.threshold.max(1);

        // If under or equal to threshold and no tool is explicitly forced Lazy, expose all directly
        let has_forced_lazy = self
            .entries
            .keys()
            .any(|id| self.pin_mode_of(id) == ToolPinMode::Lazy);
        if total <= threshold && !has_forced_lazy {
            return ResolvedCatalogView {
                lazy_mode_active: false,
                total_tools: total,
                direct_tools: self.entries.values().cloned().collect(),
                deferred_tools: Vec::new(),
                meta_tools: Vec::new(),
            };
        }

        // Reserve up to `threshold` direct slots (3 meta-tools are always appended in lazy mode)
        let mut direct_ids: BTreeSet<String> = BTreeSet::new();
        let mut auto_candidates: Vec<(f64, String)> = Vec::new();

        let context_tokens: BTreeSet<String> = tokenize(task_context);

        for (id, entry) in &self.entries {
            match self.pin_mode_of(id) {
                ToolPinMode::Pin => {
                    direct_ids.insert(id.clone());
                }
                ToolPinMode::Lazy => {}
                ToolPinMode::Auto => {
                    let score = self.auto_relevance_score(entry, &context_tokens, now);
                    auto_candidates.push((score, id.clone()));
                }
            }
        }

        // Fill remaining direct slots up to threshold with highest-scoring Auto tools
        let direct_budget = threshold.saturating_sub(3).max(1);
        let remaining_slots = direct_budget.saturating_sub(direct_ids.len());
        auto_candidates.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        for (_, id) in auto_candidates.into_iter().take(remaining_slots) {
            direct_ids.insert(id);
        }

        let mut direct_tools = Vec::new();
        let mut deferred_tools = Vec::new();
        for (id, entry) in &self.entries {
            if direct_ids.contains(id) {
                direct_tools.push(entry.clone());
            } else {
                deferred_tools.push(entry.clone());
            }
        }

        let lazy_mode_active = !deferred_tools.is_empty();
        let meta_tools = if lazy_mode_active {
            build_lazy_meta_tools()
        } else {
            Vec::new()
        };

        ResolvedCatalogView {
            lazy_mode_active,
            total_tools: total,
            direct_tools,
            deferred_tools,
            meta_tools,
        }
    }

    /// Execute `catalog_search(query?, group?)` across all registered tools.
    pub fn search(
        &self,
        query: Option<&str>,
        group: Option<&str>,
        limit: usize,
    ) -> Vec<CatalogSearchHit> {
        let q_lower = query.map(|q| q.trim().to_ascii_lowercase());
        let g_lower = group.map(|g| g.trim().to_ascii_lowercase());

        let mut hits: Vec<CatalogSearchHit> = self
            .entries
            .values()
            .filter(|entry| {
                if let Some(ref g) = g_lower
                    && !g.is_empty()
                    && entry.group.to_ascii_lowercase() != *g
                {
                    return false;
                }
                if let Some(ref q) = q_lower
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        entry.tool_id,
                        entry.group,
                        entry.descriptor.name,
                        entry.descriptor.description.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    return q.split_whitespace().all(|tok| hay.contains(tok));
                }
                true
            })
            .map(|entry| CatalogSearchHit {
                tool_id: entry.tool_id.clone(),
                group: entry.group.clone(),
                name: entry.descriptor.name.clone(),
                description: entry.descriptor.description.clone(),
                read_only: entry.descriptor.is_read_only(),
                pin_mode: self.pin_mode_of(&entry.tool_id),
            })
            .collect();

        hits.truncate(limit.clamp(1, 100));
        hits
    }

    /// Execute `catalog_load(tool_ids[])` strictly respecting the 100 KB schema byte budget.
    pub fn load_tools(&self, tool_ids: &[String]) -> Result<CatalogLoadResponse, CoreError> {
        let budget = self.config.max_load_schema_bytes.max(1024);
        let mut total_bytes = 0usize;
        let mut loaded = Vec::new();
        let mut skipped = Vec::new();

        for id in tool_ids {
            let Some(entry) = self.entries.get(id) else {
                return Err(CoreError::not_found(
                    "catalog_tool_not_found",
                    format!("Catalog tool '{id}' does not exist"),
                ));
            };
            let schema_bytes = serde_json::to_vec(&entry.descriptor)
                .map(|v| v.len())
                .unwrap_or(0);
            if total_bytes.saturating_add(schema_bytes) > budget {
                skipped.push(id.clone());
                continue;
            }
            total_bytes = total_bytes.saturating_add(schema_bytes);
            loaded.push(entry.clone());
        }

        Ok(CatalogLoadResponse {
            loaded,
            skipped_due_to_budget: skipped,
            total_schema_bytes: total_bytes,
        })
    }

    fn auto_relevance_score(
        &self,
        entry: &CatalogToolEntry,
        context_tokens: &BTreeSet<String>,
        now: DateTime<Utc>,
    ) -> f64 {
        let mut score = 0.0f64;

        // 1. Exponentially-decayed invocation frequency
        if let Some(stat) = self.usage.get(&entry.tool_id)
            && stat.call_count > 0
        {
            let age_hours = stat
                .last_used_at
                .map(|t| (now.signed_duration_since(t).num_seconds().max(0) as f64) / 3600.0)
                .unwrap_or(0.0);
            let decay = 0.5f64.powf(age_hours / USAGE_DECAY_HALF_LIFE_HOURS);
            score += (stat.call_count as f64).ln_1p() * 10.0 * decay;
        }

        // 2. Session task context relevance
        if !context_tokens.is_empty() {
            let tool_hay = format!(
                "{} {} {} {}",
                entry.group,
                entry.plugin_key,
                entry.descriptor.name,
                entry.descriptor.description.as_deref().unwrap_or_default()
            );
            let tool_tokens = tokenize(&tool_hay);
            let overlap = context_tokens.intersection(&tool_tokens).count();
            score += (overlap as f64) * 5.0;
        }

        score
    }
}

fn tokenize(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() >= 2)
        .collect()
}

pub fn build_lazy_meta_tools() -> Vec<DiscoveredMcpTool> {
    vec![
        DiscoveredMcpTool {
            name: META_TOOL_CATALOG_SEARCH.to_owned(),
            description: Some(
                "Search deferred external tools by keyword or application group".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "group": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
            risk: Some(crate::manifest::ToolRisk::Read),
            annotations: Some(crate::host_gate::McpToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }),
            meta: None,
        },
        DiscoveredMcpTool {
            name: META_TOOL_CATALOG_LOAD.to_owned(),
            description: Some(
                "Load full JSON input schemas for selected deferred tool IDs (max 100 KB per batch)"
                    .to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["toolIds"],
                "properties": {
                    "toolIds": { "type": "array", "items": { "type": "string" } }
                }
            }),
            risk: Some(crate::manifest::ToolRisk::Read),
            annotations: Some(crate::host_gate::McpToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }),
            meta: None,
        },
        DiscoveredMcpTool {
            name: META_TOOL_CATALOG_EXECUTE.to_owned(),
            description: Some(
                "Execute a deferred external tool by toolId and arguments (subject to read/write approval gate)"
                    .to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["toolId", "arguments"],
                "properties": {
                    "toolId": { "type": "string" },
                    "arguments": { "type": "object" }
                }
            }),
            risk: Some(crate::manifest::ToolRisk::Write),
            annotations: Some(crate::host_gate::McpToolAnnotations {
                read_only_hint: Some(false),
                ..Default::default()
            }),
            meta: None,
        },
    ]
}
