//! Zero-IO multi-computer execution environment router, host-machine grant matcher,
//! ACP enterprise admission gate, disk pressure hysteresis FSM, and voice assist helpers
//! (`Spec 007` `FP-055`, `FP-056`, `FP-057`, `FP-058`).

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::{ComputerLifecycleState, ComputerRole, SpaceType};
use crate::error::CoreError;
use crate::models::{Computer, HostMachine, HostMachineGrant};

/// Four bot execution environment modes (`FP-056`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BotEnvironmentMode {
    #[default]
    DefaultShared,
    DedicatedIsolated,
    EphemeralPerTask,
    HeadlessOnly,
}

impl BotEnvironmentMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DefaultShared => "default_shared",
            Self::DedicatedIsolated => "dedicated_isolated",
            Self::EphemeralPerTask => "ephemeral_per_task",
            Self::HeadlessOnly => "headless_only",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "default_shared" => Ok(Self::DefaultShared),
            "dedicated_isolated" => Ok(Self::DedicatedIsolated),
            "ephemeral_per_task" => Ok(Self::EphemeralPerTask),
            "headless_only" => Ok(Self::HeadlessOnly),
            other => Err(CoreError::validation(
                "invalid_environment_mode",
                format!("Unsupported bot environment_mode '{other}'"),
            )),
        }
    }
}

/// Validate 7-state `computers.lifecycle_state` transitions (`Spec 007` §4.2).
pub fn validate_computer_lifecycle_transition(
    from: ComputerLifecycleState,
    to: ComputerLifecycleState,
) -> Result<(), CoreError> {
    if from == to {
        return Ok(());
    }
    let allowed = matches!(
        (from, to),
        (
            ComputerLifecycleState::Provisioning,
            ComputerLifecycleState::Ready
                | ComputerLifecycleState::Degraded
                | ComputerLifecycleState::Frozen
        ) | (
            ComputerLifecycleState::Ready,
            ComputerLifecycleState::Degraded
                | ComputerLifecycleState::Draining
                | ComputerLifecycleState::Frozen
        ) | (
            ComputerLifecycleState::Degraded,
            ComputerLifecycleState::Ready
                | ComputerLifecycleState::Draining
                | ComputerLifecycleState::Frozen
        ) | (
            ComputerLifecycleState::Draining,
            ComputerLifecycleState::Revoked | ComputerLifecycleState::Frozen
        ) | (
            ComputerLifecycleState::Frozen,
            ComputerLifecycleState::Ready | ComputerLifecycleState::Revoked
        ) | (
            ComputerLifecycleState::Revoked,
            ComputerLifecycleState::Reclaimed
        )
    );
    if allowed {
        Ok(())
    } else {
        Err(CoreError::conflict(
            "invalid_computer_lifecycle_transition",
            format!(
                "Cannot transition computer from '{}' to '{}'",
                from.as_str(),
                to.as_str()
            ),
        ))
    }
}

/// Input to the pure Fail-Closed `ExecutionEnvironmentRouter`.
#[derive(Debug, Clone)]
pub struct RouteExecutionRequest<'a> {
    pub space_type: SpaceType,
    pub bot_environment_mode: BotEnvironmentMode,
    pub bot_target_computer_id: Option<Uuid>,
    pub task_target_computer_id: Option<Uuid>,
    pub bot_required_isolation_rank: i32,
    pub task_required_isolation_rank: i32,
    pub desktop_required: bool,
    pub expected_policy_revision: Option<i64>,
    pub enterprise_hub_reachable: bool,
    pub computers: &'a [Computer],
}

/// Successful routing decision from `ExecutionEnvironmentRouter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteExecutionDecision {
    /// Headless / pure-Q&A fast path: allocates ZERO desktop slots and touches NO Xvfb/x11vnc/Chromium.
    HeadlessNoDesktop,
    /// Routed to a verified `Computer` satisfying monotonic isolation and policy alignment.
    Computer {
        computer_id: Uuid,
        isolation_rank: i32,
        browser_profile_mode: String,
    },
}

/// Pure Fail-Closed multi-computer execution environment router (`FP-056`).
pub struct ExecutionEnvironmentRouter;

impl ExecutionEnvironmentRouter {
    pub fn route(req: &RouteExecutionRequest<'_>) -> Result<RouteExecutionDecision, CoreError> {
        let required_rank = req
            .bot_required_isolation_rank
            .max(req.task_required_isolation_rank)
            .max(0);

        // 1. Headless / pure Q&A fast path: zero graphical slots unless a dedicated/high-isolation
        //    environment is explicitly mandated and frozen.
        if req.bot_environment_mode == BotEnvironmentMode::HeadlessOnly || !req.desktop_required {
            // Still enforce Hub reachability for enterprise high-isolation tasks.
            if req.space_type == SpaceType::Enterprise
                && required_rank > 0
                && !req.enterprise_hub_reachable
            {
                return Err(CoreError::conflict(
                    "env_isolation_policy_unverified",
                    "Enterprise Hub is unreachable; pausing high-isolation task without fallback",
                ));
            }
            return Ok(RouteExecutionDecision::HeadlessNoDesktop);
        }

        // 2. Enterprise Hub reachability check when isolation policy verification is required.
        if req.space_type == SpaceType::Enterprise && !req.enterprise_hub_reachable {
            return Err(CoreError::conflict(
                "env_isolation_policy_unverified",
                "Enterprise Hub unreachable; cannot verify computer isolation policy",
            ));
        }

        // 3. Resolve candidate computer strictly by explicit binding or mode.
        let explicit_id = req.task_target_computer_id.or(req.bot_target_computer_id);

        let candidate: Option<&Computer> = match req.bot_environment_mode {
            BotEnvironmentMode::DedicatedIsolated => {
                if let Some(id) = explicit_id {
                    req.computers.iter().find(|c| c.id == id)
                } else {
                    req.computers.iter().find(|c| {
                        c.role == ComputerRole::Dedicated && c.isolation_rank >= required_rank
                    })
                }
            }
            BotEnvironmentMode::EphemeralPerTask => {
                if let Some(id) = explicit_id {
                    req.computers.iter().find(|c| c.id == id)
                } else {
                    req.computers.iter().find(|c| {
                        c.role == ComputerRole::Ephemeral
                            && c.lifecycle_state == ComputerLifecycleState::Ready
                            && c.isolation_rank >= required_rank
                    })
                }
            }
            BotEnvironmentMode::DefaultShared => {
                if let Some(id) = explicit_id {
                    req.computers.iter().find(|c| c.id == id)
                } else {
                    req.computers
                        .iter()
                        .find(|c| c.role == ComputerRole::Default)
                        .or_else(|| req.computers.first())
                }
            }
            BotEnvironmentMode::HeadlessOnly => unreachable!(),
        };

        let Some(target) = candidate else {
            return Err(CoreError::conflict(
                "env_dedicated_unavailable",
                "Target virtual computer is unavailable; task paused without fallback",
            ));
        };

        // 4. Lifecycle state check (Fail-Closed: never fall back from degraded/draining/frozen/revoked).
        if target.lifecycle_state != ComputerLifecycleState::Ready {
            return Err(CoreError::conflict(
                "env_dedicated_unavailable",
                format!(
                    "Target computer '{}' is in '{}' state; refusing fallback",
                    target.id,
                    target.lifecycle_state.as_str()
                ),
            )
            .with_details(serde_json::json!({
                "computerId": target.id,
                "lifecycleState": target.lifecycle_state.as_str(),
                "requiredIsolationRank": required_rank,
            })));
        }

        // 5. Monotonic isolation rank check (NEVER downgrade to lower isolation).
        if target.isolation_rank < required_rank {
            return Err(CoreError::conflict(
                "env_isolation_policy_unverified",
                format!(
                    "Target computer isolation rank {} is below required {}; refusing downgrade",
                    target.isolation_rank, required_rank
                ),
            ));
        }

        // 6. Dedicated mode must use isolated browser profile.
        if req.bot_environment_mode == BotEnvironmentMode::DedicatedIsolated
            && target.browser_profile_mode != "isolated"
        {
            return Err(CoreError::conflict(
                "env_isolation_policy_unverified",
                "Dedicated isolated environment requires browser_profile_mode='isolated'",
            ));
        }

        // 7. Policy revision alignment check.
        if let Some(expected_rev) = req.expected_policy_revision {
            let applied_rev = target
                .capabilities
                .get("policyRevision")
                .or_else(|| target.capabilities.get("policy_revision"))
                .and_then(|v| v.as_i64());
            if applied_rev != Some(expected_rev) {
                return Err(CoreError::conflict(
                    "env_isolation_policy_unverified",
                    format!(
                        "Computer policy revision {:?} does not match expected {}",
                        applied_rev, expected_rev
                    ),
                ));
            }
        }

        Ok(RouteExecutionDecision::Computer {
            computer_id: target.id,
            isolation_rank: target.isolation_rank,
            browser_profile_mode: target.browser_profile_mode.clone(),
        })
    }
}

/// Request to validate whether a controlled host machine grant authorizes a specific action (`FP-056`).
#[derive(Debug, Clone)]
pub struct HostGrantCheck<'a> {
    pub enterprise_host_machines_allowed: bool,
    pub required_isolation_rank: i32,
    pub scope_type: &'a str,
    pub scope_id: &'a str,
    pub capability: &'a str,
    pub wants_browser_egress: bool,
    pub wants_host_shell: bool,
    pub wants_file_transfer: bool,
    pub now: DateTime<Utc>,
}

/// Verify a `HostMachine` + `HostMachineGrant` pair under Fail-Closed isolation rules.
pub fn validate_host_machine_grant(
    machine: &HostMachine,
    grant: &HostMachineGrant,
    check: &HostGrantCheck<'_>,
) -> Result<(), CoreError> {
    if !check.enterprise_host_machines_allowed {
        return Err(CoreError::forbidden(
            "host_machine_disabled_by_policy",
            "Controlled host machine access is disabled by enterprise policy",
        ));
    }
    if !machine.enabled {
        return Err(CoreError::forbidden(
            "host_machine_disabled",
            "Target host machine is currently disabled",
        ));
    }
    if grant.machine_id != machine.id {
        return Err(CoreError::forbidden(
            "host_machine_grant_mismatch",
            "Grant does not belong to target host machine",
        ));
    }
    if grant.revoked_at.is_some() {
        return Err(CoreError::forbidden(
            "host_machine_grant_revoked",
            "Host machine grant has been revoked",
        ));
    }
    if let Some(exp) = grant.expires_at
        && exp <= check.now
    {
        return Err(CoreError::forbidden(
            "host_machine_grant_expired",
            "Host machine grant has expired",
        ));
    }
    if grant.scope_type != check.scope_type || grant.scope_id != check.scope_id {
        return Err(CoreError::forbidden(
            "host_machine_grant_scope_mismatch",
            "Grant scope does not match the requested task or bot",
        ));
    }
    if check.wants_browser_egress {
        if check.required_isolation_rank > 0 {
            return Err(CoreError::forbidden(
                "high_isolation_host_egress_forbidden",
                "High-isolation tasks are strictly forbidden from using host browser egress",
            ));
        }
        if !grant.allow_browser_egress {
            return Err(CoreError::forbidden(
                "host_browser_egress_not_granted",
                "Grant does not authorize browser egress",
            ));
        }
    }
    if check.wants_host_shell && !grant.allow_host_shell {
        return Err(CoreError::forbidden(
            "host_shell_not_granted",
            "Grant does not authorize host shell execution",
        ));
    }
    if check.wants_file_transfer && !grant.allow_file_transfer {
        return Err(CoreError::forbidden(
            "host_file_transfer_not_granted",
            "Grant does not authorize host file transfer",
        ));
    }
    if !check.capability.is_empty()
        && !grant
            .allowed_capabilities
            .iter()
            .any(|c| c == check.capability || c == "*")
    {
        return Err(CoreError::forbidden(
            "host_capability_not_granted",
            format!(
                "Capability '{}' is not authorized by grant",
                check.capability
            ),
        ));
    }
    Ok(())
}

/// Supported internal runtime engines (2026-12-22: canonical `native` and `acp` ONLY — no legacy `pi` mapping!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEngineKind {
    #[default]
    Native,
    Acp,
}

impl RuntimeEngineKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Acp => "acp",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "" | "native" => Ok(Self::Native),
            "acp" => Ok(Self::Acp),
            other => Err(CoreError::validation(
                "invalid_runtime_engine",
                format!("Unsupported runtime_engine '{other}'; expected 'native' or 'acp'"),
            )),
        }
    }
}

/// Enterprise allowlist entry for an approved ACP adapter (`Hub 003` / `FP-057`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllowedAcpAdapter {
    pub adapter_id: String,
    pub allowed_versions: Vec<String>,
}

/// Enterprise ACP admission policy evaluated Fail-Closed on both server and computer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpEnterprisePolicy {
    pub enabled: bool,
    pub allowed_adapters: Vec<AllowedAcpAdapter>,
}

/// Metadata declared by an ACP turn request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AcpAdmissionRequest {
    pub space_type: SpaceType,
    pub adapter_id: String,
    pub adapter_version: String,
    pub model_source_mode: String,
    pub requires_personal_login: bool,
}

/// Dual-side Fail-Closed admission check for ACP runtime turns (`FP-057`).
pub fn validate_acp_admission(
    req: &AcpAdmissionRequest,
    policy: Option<&AcpEnterprisePolicy>,
) -> Result<(), CoreError> {
    if req.adapter_id.trim().is_empty() {
        return Err(CoreError::validation(
            "ACP_ADMISSION_DENIED",
            "ACP adapter_id must not be empty",
        ));
    }

    if req.space_type == SpaceType::Personal {
        return Ok(());
    }

    // Enterprise space: strictly Fail-Closed.
    if req.requires_personal_login {
        return Err(CoreError::forbidden(
            "ACP_ADMISSION_DENIED",
            "Enterprise ACP adapters must not require personal login or personal API keys",
        )
        .with_details(serde_json::json!({ "status": "rejected_policy" })));
    }

    if req.model_source_mode != "hub_managed" {
        return Err(CoreError::forbidden(
            "ACP_ADMISSION_DENIED",
            format!(
                "Enterprise ACP requires modelSourceMode='hub_managed', got '{}'",
                req.model_source_mode
            ),
        )
        .with_details(serde_json::json!({ "status": "rejected_policy" })));
    }

    let Some(pol) = policy.filter(|p| p.enabled) else {
        return Err(CoreError::forbidden(
            "ACP_ADMISSION_DENIED",
            "ACP runtime is not enabled by enterprise policy",
        )
        .with_details(serde_json::json!({ "status": "rejected_policy" })));
    };

    let Some(entry) = pol
        .allowed_adapters
        .iter()
        .find(|a| a.adapter_id == req.adapter_id)
    else {
        return Err(CoreError::forbidden(
            "ACP_ADMISSION_DENIED",
            format!(
                "ACP adapter '{}' is not in the enterprise allowlist",
                req.adapter_id
            ),
        )
        .with_details(serde_json::json!({ "status": "rejected_policy" })));
    };

    let version_ok = entry.allowed_versions.is_empty()
        || entry
            .allowed_versions
            .iter()
            .any(|v| v == "*" || v == &req.adapter_version);
    if !version_ok {
        return Err(CoreError::forbidden(
            "ACP_ADMISSION_DENIED",
            format!(
                "ACP adapter '{}' version '{}' is not allowed",
                req.adapter_id, req.adapter_version
            ),
        )
        .with_details(serde_json::json!({ "status": "rejected_policy" })));
    }

    Ok(())
}

/// Disk pressure severity with hysteresis (`FP-055`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskPressureLevel {
    #[default]
    Normal,
    Soft,
    Hard,
}

const GIB: u64 = 1024 * 1024 * 1024;
pub const DISK_SOFT_TRIGGER_BYTES: u64 = 8 * GIB;
pub const DISK_SOFT_TRIGGER_PCT: f64 = 15.0;
pub const DISK_SOFT_RECOVER_BYTES: u64 = 10 * GIB;
pub const DISK_SOFT_RECOVER_PCT: f64 = 20.0;
pub const DISK_HARD_TRIGGER_BYTES: u64 = 2 * GIB;
pub const DISK_HARD_TRIGGER_PCT: f64 = 5.0;
pub const DISK_HARD_RECOVER_BYTES: u64 = 3 * GIB;
pub const DISK_HARD_RECOVER_PCT: f64 = 8.0;

/// Pure hysteresis evaluator for container disk pressure (`FP-055`).
pub fn evaluate_disk_pressure(
    current: DiskPressureLevel,
    available_bytes: u64,
    total_bytes: u64,
) -> DiskPressureLevel {
    let avail_pct = if total_bytes == 0 {
        0.0
    } else {
        (available_bytes as f64 / total_bytes as f64) * 100.0
    };

    let is_hard_trigger =
        available_bytes <= DISK_HARD_TRIGGER_BYTES || avail_pct <= DISK_HARD_TRIGGER_PCT;
    let is_soft_trigger =
        available_bytes <= DISK_SOFT_TRIGGER_BYTES || avail_pct <= DISK_SOFT_TRIGGER_PCT;
    let is_hard_recovered =
        available_bytes > DISK_HARD_RECOVER_BYTES && avail_pct > DISK_HARD_RECOVER_PCT;
    let is_soft_recovered =
        available_bytes > DISK_SOFT_RECOVER_BYTES && avail_pct > DISK_SOFT_RECOVER_PCT;

    match current {
        DiskPressureLevel::Normal => {
            if is_hard_trigger {
                DiskPressureLevel::Hard
            } else if is_soft_trigger {
                DiskPressureLevel::Soft
            } else {
                DiskPressureLevel::Normal
            }
        }
        DiskPressureLevel::Soft => {
            if is_hard_trigger {
                DiskPressureLevel::Hard
            } else if is_soft_recovered {
                DiskPressureLevel::Normal
            } else {
                DiskPressureLevel::Soft
            }
        }
        DiskPressureLevel::Hard => {
            if is_soft_recovered {
                DiskPressureLevel::Normal
            } else if is_hard_recovered {
                DiskPressureLevel::Soft
            } else {
                DiskPressureLevel::Hard
            }
        }
    }
}

/// Slow-tool voice narration thresholds (`FP-058`).
pub const VOICE_NARRATION_SILENCE_MS: u64 = 3_000;
pub const VOICE_NARRATION_OPENING_RESERVE_MS: u64 = 1_500;
pub const VOICE_NARRATION_MAX_PER_TURN: usize = 5;
pub const VOICE_SAID_LOG_MAX_ENTRIES: usize = 12;

/// Convert a raw tool name into a sanitized generic action label for `VoiceNarrator`.
///
/// Strictly NEVER includes tool arguments, file paths, command text, or error details.
pub fn sanitize_voice_tool_label(tool_name: &str) -> &'static str {
    let lower = tool_name.to_ascii_lowercase();
    if lower.contains("shell") || lower.contains("command") || lower.contains("exec") {
        "running a command"
    } else if lower.contains("screen") || lower.contains("screenshot") || lower.contains("vnc") {
        "checking the screen"
    } else if lower.contains("browser") || lower.contains("web") || lower.contains("fetch") {
        "browsing the web"
    } else if lower.contains("excel") || lower.contains("sheet") || lower.contains("file") {
        "working on a file"
    } else {
        "working on a tool step"
    }
}

/// Estimate spoken playback duration in milliseconds (`max(1200ms, len * 80ms)`).
pub fn estimate_speech_duration_ms(text: &str) -> u64 {
    let char_count = text.chars().count() as u64;
    (char_count.saturating_mul(80)).max(1_200)
}

/// Ring buffer of the last 12 spoken narrations/utterances injected as hidden context (`FP-058`).
#[derive(Debug, Clone, Default)]
pub struct SaidLog {
    entries: Vec<String>,
}

impl SaidLog {
    pub fn record(&mut self, text: impl Into<String>) -> u64 {
        let text = text.into();
        let dur = estimate_speech_duration_ms(&text);
        if self.entries.len() >= VOICE_SAID_LOG_MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push(text);
        dur
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }
}

/// Streaming sentence boundary chunker for `SendToUserSpeech` (`FP-058`).
///
/// Emits chunks on CJK/Latin sentence boundaries (`。`, `！`, `？`, `；`, `.`, `!`, `?`, `;`, `\n`)
/// once at least 8 characters have accumulated, while skipping decimal numbers (`3.14`),
/// common abbreviations (`e.g.`, `i.e.`, `Mr.`, `Dr.`), and unclosed ```` ``` ```` code fences.
#[derive(Debug, Clone, Default)]
pub struct SendToUserSpeechChunker {
    buffer: String,
    in_code_fence: bool,
}

impl SendToUserSpeechChunker {
    pub fn push_delta(&mut self, delta: &str) -> Vec<String> {
        self.buffer.push_str(delta);
        self.drain_ready_sentences(false)
    }

    pub fn flush(&mut self) -> Option<String> {
        let rem = self.buffer.trim().to_owned();
        self.buffer.clear();
        self.in_code_fence = false;
        if rem.is_empty() { None } else { Some(rem) }
    }

    fn drain_ready_sentences(&mut self, _final_flush: bool) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let Some((split_byte_idx, end_in_fence)) = self.find_next_split_index() else {
                break;
            };
            let chunk: String = self.buffer.drain(..split_byte_idx).collect();
            self.in_code_fence = end_in_fence;
            let trimmed = chunk.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
        out
    }

    fn find_next_split_index(&self) -> Option<(usize, bool)> {
        let mut in_fence = self.in_code_fence;
        let mut chars_seen = 0usize;
        let bytes = self.buffer.as_bytes();
        let mut iter = self.buffer.char_indices().peekable();

        while let Some((idx, ch)) = iter.next() {
            // Detect ``` toggle
            if ch == '`' && bytes[idx..].starts_with(b"```") {
                in_fence = !in_fence;
                let _ = iter.next();
                let _ = iter.next();
                chars_seen += 3;
                continue;
            }

            chars_seen += 1;
            if in_fence || chars_seen < 8 {
                continue;
            }

            let is_boundary = matches!(ch, '。' | '！' | '？' | '；' | '!' | '?' | ';' | '\n')
                || (ch == '.' && self.is_sentence_period(idx, iter.peek().map(|(_, c)| *c)));

            if is_boundary {
                return Some((idx + ch.len_utf8(), in_fence));
            }
        }
        None
    }

    fn is_sentence_period(&self, dot_idx: usize, next_char: Option<char>) -> bool {
        // Decimal number like 3.14 -> not a sentence boundary.
        let prev_is_digit = self.buffer[..dot_idx]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit());
        let next_is_digit = next_char.is_some_and(|c| c.is_ascii_digit());
        if prev_is_digit && next_is_digit {
            return false;
        }
        // Require whitespace, newline, or end-of-lookahead after `.` so domains/files don't split.
        if let Some(nc) = next_char
            && !nc.is_whitespace()
            && !matches!(nc, '"' | '\'' | ')' | ']')
        {
            return false;
        }
        // Common English abbreviations.
        let prefix = &self.buffer[..dot_idx];
        let lower_tail = prefix
            .split_whitespace()
            .next_back()
            .unwrap_or_default()
            .to_ascii_lowercase();
        !matches!(
            lower_tail.as_str(),
            "mr" | "mrs" | "ms" | "dr" | "prof" | "e.g" | "i.e" | "etc" | "vs" | "st"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::new_uuid_v7;

    fn mk_computer(
        role: ComputerRole,
        state: ComputerLifecycleState,
        rank: i32,
        profile: &str,
    ) -> Computer {
        let now = Utc::now();
        Computer {
            id: new_uuid_v7(),
            owner_user_id: "u1".to_owned(),
            enterprise_id: Some("ent-1".to_owned()),
            name: "box".to_owned(),
            role,
            lifecycle_state: state,
            isolation_rank: rank,
            base_url: "http://computer:8790".to_owned(),
            control_token_enc: None,
            control_epoch: 1,
            capabilities: serde_json::json!({ "policyRevision": 5 }),
            browser_profile_mode: profile.to_owned(),
            image_ref: None,
            last_heartbeat_at: Some(now),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn router_enforces_fail_closed_no_downgrade_and_headless_fast_path() {
        let shared = mk_computer(
            ComputerRole::Default,
            ComputerLifecycleState::Ready,
            0,
            "shared",
        );
        let dedicated_down = mk_computer(
            ComputerRole::Dedicated,
            ComputerLifecycleState::Degraded,
            2,
            "isolated",
        );

        // Headless fast path skips graphical slots completely
        let headless = ExecutionEnvironmentRouter::route(&RouteExecutionRequest {
            space_type: SpaceType::Personal,
            bot_environment_mode: BotEnvironmentMode::DefaultShared,
            bot_target_computer_id: None,
            task_target_computer_id: None,
            bot_required_isolation_rank: 0,
            task_required_isolation_rank: 0,
            desktop_required: false,
            expected_policy_revision: None,
            enterprise_hub_reachable: true,
            computers: &[],
        })
        .unwrap();
        assert_eq!(headless, RouteExecutionDecision::HeadlessNoDesktop);

        // Dedicated degraded MUST NOT fall back to default shared!
        let err = ExecutionEnvironmentRouter::route(&RouteExecutionRequest {
            space_type: SpaceType::Enterprise,
            bot_environment_mode: BotEnvironmentMode::DedicatedIsolated,
            bot_target_computer_id: Some(dedicated_down.id),
            task_target_computer_id: None,
            bot_required_isolation_rank: 2,
            task_required_isolation_rank: 2,
            desktop_required: true,
            expected_policy_revision: Some(5),
            enterprise_hub_reachable: true,
            computers: &[shared.clone(), dedicated_down.clone()],
        })
        .unwrap_err();
        assert_eq!(err.code(), "env_dedicated_unavailable");

        // Isolation rank insufficient MUST fail closed
        let err_rank = ExecutionEnvironmentRouter::route(&RouteExecutionRequest {
            space_type: SpaceType::Enterprise,
            bot_environment_mode: BotEnvironmentMode::DefaultShared,
            bot_target_computer_id: Some(shared.id),
            task_target_computer_id: None,
            bot_required_isolation_rank: 0,
            task_required_isolation_rank: 2,
            desktop_required: true,
            expected_policy_revision: Some(5),
            enterprise_hub_reachable: true,
            computers: &[shared],
        })
        .unwrap_err();
        assert_eq!(err_rank.code(), "env_isolation_policy_unverified");
    }

    #[test]
    fn acp_enterprise_admission_blocks_personal_keys_and_non_whitelisted() {
        let policy = AcpEnterprisePolicy {
            enabled: true,
            allowed_adapters: vec![AllowedAcpAdapter {
                adapter_id: "codex-acp".to_owned(),
                allowed_versions: vec!["1.0.0".to_owned()],
            }],
        };

        let ok_req = AcpAdmissionRequest {
            space_type: SpaceType::Enterprise,
            adapter_id: "codex-acp".to_owned(),
            adapter_version: "1.0.0".to_owned(),
            model_source_mode: "hub_managed".to_owned(),
            requires_personal_login: false,
        };
        assert!(validate_acp_admission(&ok_req, Some(&policy)).is_ok());

        let mut bad_source = ok_req.clone();
        bad_source.model_source_mode = "user_api_key".to_owned();
        assert_eq!(
            validate_acp_admission(&bad_source, Some(&policy))
                .unwrap_err()
                .code(),
            "ACP_ADMISSION_DENIED"
        );
    }

    #[test]
    fn disk_pressure_hysteresis_and_speech_chunker_behave_accurately() {
        let total = 100 * GIB;
        assert_eq!(
            evaluate_disk_pressure(DiskPressureLevel::Normal, 7 * GIB, total),
            DiskPressureLevel::Soft
        );
        // 9 GiB is between 8 GiB trigger and 10 GiB recover -> stays Soft
        assert_eq!(
            evaluate_disk_pressure(DiskPressureLevel::Soft, 9 * GIB, total),
            DiskPressureLevel::Soft
        );
        assert_eq!(
            evaluate_disk_pressure(DiskPressureLevel::Soft, 25 * GIB, total),
            DiskPressureLevel::Normal
        );
        assert_eq!(
            evaluate_disk_pressure(DiskPressureLevel::Soft, GIB, total),
            DiskPressureLevel::Hard
        );

        let mut chunker = SendToUserSpeechChunker::default();
        let c1 =
            chunker.push_delta("The version is 3.14 now. Next sentence here! ```rust\nfn a() {}\n");
        assert_eq!(c1.len(), 2);
        assert_eq!(c1[0], "The version is 3.14 now.");
        assert_eq!(c1[1], "Next sentence here!");
        // Inside unclosed code fence -> must hold back
        let c2 = chunker.push_delta("println!(\"hi.\");\n");
        assert!(c2.is_empty());
        let c3 = chunker.push_delta("```\nAll finished now。");
        assert_eq!(c3.len(), 2);
        assert_eq!(c3[1], "All finished now。");
    }
}
