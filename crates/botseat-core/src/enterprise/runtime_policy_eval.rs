//! Pure, zero-IO runtime enforcement helpers for Hub Spec 017 `EffectivePolicySnapshot`.
//!
//! Consumed by `botseat-server`, `botseat-worker`, `botseat-daemon`, and `botseat-computer`
//! through `EnterpriseRuntimePolicy`. Personal mode (`is_enterprise == false`) always bypasses
//! these enterprise policy checks.

use botseat_hub_protocol::errors::{
    ERR_POLICY_AUTOMATION_LIMIT, ERR_POLICY_CALENDAR_FORBIDDEN,
    ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN, ERR_POLICY_CREDENTIAL_FORBIDDEN, ERR_POLICY_FORBIDDEN,
    ERR_POLICY_HOST_BRIDGE_FORBIDDEN, ERR_POLICY_OUTBOUND_FORBIDDEN, ERR_POLICY_TOOL_FORBIDDEN,
};
use botseat_hub_protocol::policy::{ClientScopedPolicyBucket, EffectivePolicySnapshot};

/// Structured policy enforcement denial returned by `EnterpriseRuntimePolicy` checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDenial {
    pub code: &'static str,
    pub message: String,
    pub policy_key: &'static str,
}

impl PolicyDenial {
    pub fn new(code: &'static str, policy_key: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            policy_key,
        }
    }
}

/// Active mandatory enterprise policy directives received via Hub `/policy-directives`.
/// Ensures `KNOWN_MANDATORY_POLICY_TYPES` (`external_egress_restricted`, `approval_gate_required`,
/// `compliance_rule_updated`) are enforced rather than silently ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MandatoryDirectiveOverlay {
    pub external_egress_restricted: bool,
    pub approval_gate_required: bool,
    pub compliance_rules: Vec<String>,
}

/// Outcome of a tool invocation check (`FindTools` / `CallTool`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPolicyDecision {
    Allow,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileTransferAction {
    Download,
    Upload,
    ShareInternal,
    ShareExternal,
    ClipboardCopy,
    ClipboardPaste,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostBridgeOp<'a> {
    Enroll {
        device_kind: Option<&'a str>,
        current_device_count: u32,
    },
    CreateGrant {
        scope: &'a str,
        requested_capabilities: &'a [String],
        allow_shell: bool,
        allow_file_transfer: bool,
        allow_browser_egress: bool,
        is_permanent: bool,
    },
    UseShell,
    UseFileTransfer,
    UseBrowserEgress,
    ImportCookie {
        origin_host: Option<&'a str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessagingOp<'a> {
    BindConnector {
        connector_key: &'a str,
        is_personal_account: bool,
        current_binding_count: u32,
    },
    Inbound {
        connector_key: &'a str,
    },
    Outbound {
        connector_key: &'a str,
        is_unattended: bool,
        has_media: bool,
        is_auto_reply: bool,
        is_proactive_reminder: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialOp<'a> {
    CreateGrant {
        provider: &'a str,
        grant_mode: &'a str,
    },
    ReadCredential {
        provider: Option<&'a str>,
        is_routine_unattended: bool,
        requested_fields: &'a [String],
    },
    BrowserAutofill,
    DesktopAutofill,
    ProcessSecretInjection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationOp<'a> {
    CreateOrEnableRoutine {
        schedule_kind: &'a str,
        current_active_count: u32,
        cron_count: u32,
        interval_seconds: Option<u32>,
    },
    ExecuteBackground,
    InboundWebhook {
        source: &'a str,
    },
    ExternalImTrigger,
    ProjectSchedule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputerAccessOp {
    View,
    Control,
    Takeover,
    FrameCapture,
    Vnc,
    Handoff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputerNetworkOp<'a> {
    SetLanMode,
    BotProposal,
    AllowCidr(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPolicyOp<'a> {
    CreateCompanionBot {
        current_companion_count: u32,
    },
    SpawnSubagent {
        subagent_type: &'a str,
        current_concurrent_subagents: u32,
    },
    StartTask {
        current_concurrent_tasks: u32,
    },
    UseGraphicalWorker,
    CoordinatedGroup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoragePolicyOp<'a> {
    Connect {
        connector_key: &'a str,
    },
    Operation {
        connector_key: &'a str,
        operation: &'a str,
        is_unapproved_write: bool,
    },
    ExternalImport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarPolicyOp {
    IcsFeed,
    CalDavRead,
    CalDavWrite,
    ExternalCalendarSync { current_sync_accounts: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushNotifyOp<'a> {
    ExternalSubscription {
        connector_key: &'a str,
    },
    DevicePush {
        provider: &'a str,
        route_mode: &'a str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPolicyOp {
    AutomaticLearning,
    Dream,
    DreamAutoApply,
    UserScope,
    NoteSync,
    CrossBotTranscript,
    CrossChannelTranscript,
    SiblingActivityRead,
    VoiceMemoryDigest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoicePolicyOp {
    Realtime { current_concurrent_sessions: u32 },
    GroupCall { requested_participants: u32 },
    NoteTranscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivacyPolicyOp {
    LocationSubmission,
    LocationUseByBots,
}

fn contains_ci(list: &[String], needle: &str) -> bool {
    let n = needle.trim();
    list.iter().any(|item| item.trim().eq_ignore_ascii_case(n))
}

fn bucket_for(
    snap: &EffectivePolicySnapshot,
    client_type: Option<&str>,
) -> ClientScopedPolicyBucket {
    snap.bucket_for_client_type(client_type).clone()
}

pub fn eval_tool_policy(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    namespace: &str,
    tool_name: &str,
) -> Result<ToolPolicyDecision, PolicyDenial> {
    let t = &snap.tools;
    let ns = namespace.trim();
    let tn = tool_name.trim();
    let qualified = if ns.is_empty() {
        tn.to_owned()
    } else {
        format!("{ns}:{tn}")
    };
    let matches_tool_entry = |list: &[String]| {
        contains_ci(list, tn) || (!ns.is_empty() && contains_ci(list, &qualified))
    };

    if !ns.is_empty() && contains_ci(&t.disabled_namespaces, ns) {
        return Err(PolicyDenial::new(
            ERR_POLICY_TOOL_FORBIDDEN,
            "tools.disabled_namespaces",
            format!("Tool namespace '{ns}' is disabled by enterprise policy"),
        ));
    }
    if matches_tool_entry(&t.disabled_tools) {
        return Err(PolicyDenial::new(
            ERR_POLICY_TOOL_FORBIDDEN,
            "tools.disabled_tools",
            format!("Tool '{tn}' is disabled by enterprise policy"),
        ));
    }
    if t.default_mode.eq_ignore_ascii_case("allowlist_only") {
        let allowed = t
            .allowed_tools
            .as_ref()
            .is_some_and(|list| matches_tool_entry(list));
        if !allowed {
            return Err(PolicyDenial::new(
                ERR_POLICY_TOOL_FORBIDDEN,
                "tools.allowed_tools",
                format!("Tool '{tn}' is not in the enterprise allowlist"),
            ));
        }
    } else if let Some(ref allowed) = t.allowed_tools
        && !matches_tool_entry(allowed)
    {
        return Err(PolicyDenial::new(
            ERR_POLICY_TOOL_FORBIDDEN,
            "tools.allowed_tools",
            format!("Tool '{tn}' is outside the enterprise permitted tool set"),
        ));
    }

    if mandatory.approval_gate_required || matches_tool_entry(&t.require_approval_tools) {
        return Ok(ToolPolicyDecision::RequireApproval);
    }

    Ok(ToolPolicyDecision::Allow)
}

pub fn eval_file_transfer(
    snap: &EffectivePolicySnapshot,
    client_type: Option<&str>,
    action: FileTransferAction,
    size_bytes: Option<u64>,
    filename_or_ext: Option<&str>,
) -> Result<(), PolicyDenial> {
    let ft = bucket_for(snap, client_type).file_transfer;
    match action {
        FileTransferAction::Download => {
            if !ft.allow_file_download {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_file_download",
                    "Enterprise policy prohibits downloading files on this client",
                ));
            }
            if let (Some(max_mb), Some(bytes)) = (ft.max_download_size_mb, size_bytes) {
                let limit_bytes = u64::from(max_mb) * 1024 * 1024;
                if bytes > limit_bytes {
                    return Err(PolicyDenial::new(
                        ERR_POLICY_FORBIDDEN,
                        "file_transfer.max_download_size_mb",
                        format!("File exceeds enterprise download size limit ({max_mb} MB)"),
                    ));
                }
            }
        }
        FileTransferAction::Upload => {
            if !ft.allow_file_upload {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_file_upload",
                    "Enterprise policy prohibits uploading files on this client",
                ));
            }
        }
        FileTransferAction::ShareInternal => {
            if !ft.allow_file_share_internal {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_file_share_internal",
                    "Enterprise policy prohibits internal file sharing",
                ));
            }
        }
        FileTransferAction::ShareExternal => {
            if !ft.allow_file_share_external {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_file_share_external",
                    "Enterprise policy prohibits external file sharing",
                ));
            }
        }
        FileTransferAction::ClipboardCopy => {
            if !ft.allow_clipboard_copy {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_clipboard_copy",
                    "Enterprise policy prohibits copying from remote clipboard",
                ));
            }
        }
        FileTransferAction::ClipboardPaste => {
            if !ft.allow_clipboard_paste {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.allow_clipboard_paste",
                    "Enterprise policy prohibits pasting into remote clipboard",
                ));
            }
        }
    }

    if matches!(
        action,
        FileTransferAction::Download | FileTransferAction::Upload
    ) && let Some(name) = filename_or_ext
    {
        let lower = name.trim().to_ascii_lowercase();
        for blocked in &ft.blocked_extensions {
            let ext = blocked.trim().to_ascii_lowercase();
            if ext.is_empty() {
                continue;
            }
            let normalized_ext = if ext.starts_with('.') {
                ext
            } else {
                format!(".{ext}")
            };
            if lower.ends_with(&normalized_ext) {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "file_transfer.blocked_extensions",
                    format!("File extension '{normalized_ext}' is blocked by enterprise policy"),
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_host_bridge(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: HostBridgeOp<'_>,
) -> Result<Option<u32>, PolicyDenial> {
    let hb = &snap.host_bridge;
    if !hb.enabled {
        return Err(PolicyDenial::new(
            ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
            "host_bridge.enabled",
            "Host machine bridge is disabled by enterprise policy",
        ));
    }

    match op {
        HostBridgeOp::Enroll {
            device_kind,
            current_device_count,
        } => {
            if !hb.allow_enrollment {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_enrollment",
                    "Enrolling new host machines is prohibited by enterprise policy",
                ));
            }
            if let (Some(allowed), Some(kind)) = (&hb.allowed_device_kinds, device_kind)
                && !contains_ci(allowed, kind)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allowed_device_kinds",
                    format!("Host device kind '{kind}' is not permitted by enterprise policy"),
                ));
            }
            if let Some(max_dev) = hb.max_enrolled_devices
                && current_device_count >= max_dev
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.max_enrolled_devices",
                    format!("Maximum enrolled host devices ({max_dev}) reached"),
                ));
            }
        }
        HostBridgeOp::CreateGrant {
            scope,
            requested_capabilities,
            allow_shell,
            allow_file_transfer,
            allow_browser_egress,
            is_permanent,
        } => {
            if let Some(ref allowed_scopes) = hb.allowed_grant_scopes
                && !contains_ci(allowed_scopes, scope)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allowed_grant_scopes",
                    format!("Host grant scope '{scope}' is not permitted by enterprise policy"),
                ));
            }
            if allow_shell && !hb.allow_shell {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_shell",
                    "Host shell execution is prohibited by enterprise policy",
                ));
            }
            if allow_file_transfer && !hb.allow_file_transfer {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_file_transfer",
                    "Host bridge file transfer is prohibited by enterprise policy",
                ));
            }
            if allow_browser_egress
                && (!hb.allow_browser_egress || mandatory.external_egress_restricted)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_browser_egress",
                    "Host browser egress is prohibited by enterprise policy",
                ));
            }
            if is_permanent && !hb.allow_permanent_grants {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_permanent_grants",
                    "Permanent host machine grants are prohibited by enterprise policy",
                ));
            }
            for cap in requested_capabilities {
                if contains_ci(&hb.denied_capabilities, cap) {
                    return Err(PolicyDenial::new(
                        ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                        "host_bridge.denied_capabilities",
                        format!("Host capability '{cap}' is denied by enterprise policy"),
                    ));
                }
                if let Some(ref allowed) = hb.allowed_capabilities
                    && !contains_ci(allowed, cap)
                {
                    return Err(PolicyDenial::new(
                        ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                        "host_bridge.allowed_capabilities",
                        format!("Host capability '{cap}' is outside enterprise allowlist"),
                    ));
                }
            }
        }
        HostBridgeOp::UseShell => {
            if !hb.allow_shell {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_shell",
                    "Host shell execution is prohibited by enterprise policy",
                ));
            }
        }
        HostBridgeOp::UseFileTransfer => {
            if !hb.allow_file_transfer {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_file_transfer",
                    "Host bridge file transfer is prohibited by enterprise policy",
                ));
            }
        }
        HostBridgeOp::UseBrowserEgress => {
            if !hb.allow_browser_egress || mandatory.external_egress_restricted {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_browser_egress",
                    "Host browser egress is prohibited by enterprise policy",
                ));
            }
        }
        HostBridgeOp::ImportCookie { origin_host } => {
            if !hb.allow_cookie_import {
                return Err(PolicyDenial::new(
                    ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                    "host_bridge.allow_cookie_import",
                    "Importing browser cookies from host machine is prohibited by enterprise policy",
                ));
            }
            if let (Some(allowed_domains), Some(host)) = (&hb.cookie_allowed_domains, origin_host) {
                let h = host.trim().to_ascii_lowercase();
                let matched = allowed_domains.iter().any(|d| {
                    let dom = d.trim().trim_start_matches('.').to_ascii_lowercase();
                    !dom.is_empty() && (h == dom || h.ends_with(&format!(".{dom}")))
                });
                if !matched {
                    return Err(PolicyDenial::new(
                        ERR_POLICY_HOST_BRIDGE_FORBIDDEN,
                        "host_bridge.cookie_allowed_domains",
                        format!("Cookie domain '{host}' is not allowed by enterprise policy"),
                    ));
                }
            }
        }
    }

    Ok(hb.max_grant_ttl_hours)
}

pub fn eval_messaging(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: MessagingOp<'_>,
) -> Result<bool, PolicyDenial> {
    let m = &snap.messaging;
    let check_connector = |key: &str| -> Result<(), PolicyDenial> {
        if contains_ci(&m.denied_connectors, key) {
            return Err(PolicyDenial::new(
                ERR_POLICY_OUTBOUND_FORBIDDEN,
                "messaging.denied_connectors",
                format!("External messaging connector '{key}' is denied by enterprise policy"),
            ));
        }
        if let Some(ref allowed) = m.allowed_connectors
            && !contains_ci(allowed, key)
        {
            return Err(PolicyDenial::new(
                ERR_POLICY_OUTBOUND_FORBIDDEN,
                "messaging.allowed_connectors",
                format!(
                    "External messaging connector '{key}' is not permitted by enterprise policy"
                ),
            ));
        }
        Ok(())
    };

    match op {
        MessagingOp::BindConnector {
            connector_key,
            is_personal_account,
            current_binding_count,
        } => {
            if !m.allow_external_bindings {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_external_bindings",
                    "External IM bindings are disabled by enterprise policy",
                ));
            }
            check_connector(connector_key)?;
            if is_personal_account && !m.allow_personal_account_connectors {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_personal_account_connectors",
                    format!(
                        "Personal-account connector '{connector_key}' is prohibited by enterprise policy"
                    ),
                ));
            }
            if let Some(max_b) = m.max_bindings
                && current_binding_count >= max_b
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.max_bindings",
                    format!("Maximum external IM bindings ({max_b}) reached"),
                ));
            }
            Ok(false)
        }
        MessagingOp::Inbound { connector_key } => {
            if !m.allow_external_bindings || !m.allow_inbound {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_inbound",
                    "External IM inbound messages are disabled by enterprise policy",
                ));
            }
            check_connector(connector_key)?;
            Ok(false)
        }
        MessagingOp::Outbound {
            connector_key,
            is_unattended,
            has_media,
            is_auto_reply,
            is_proactive_reminder,
        } => {
            if mandatory.external_egress_restricted || !m.allow_outbound {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_outbound",
                    "External IM outbound delivery is prohibited by enterprise policy",
                ));
            }
            check_connector(connector_key)?;
            if is_unattended && !m.allow_unattended_send {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_unattended_send",
                    "Unattended external messaging from background routines is prohibited",
                ));
            }
            if has_media && !m.allow_outbound_media {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_outbound_media",
                    "Sending media attachments to external IM is prohibited by enterprise policy",
                ));
            }
            if is_auto_reply && !m.allow_automatic_replies {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_automatic_replies",
                    "Automatic external IM replies are prohibited by enterprise policy",
                ));
            }
            if is_proactive_reminder && !m.allow_proactive_reminders {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "messaging.allow_proactive_reminders",
                    "Proactive external IM reminders are prohibited by enterprise policy",
                ));
            }
            // Returns `requires_manual_review` boolean
            Ok(mandatory.approval_gate_required || !m.allow_send_without_review)
        }
    }
}

pub fn eval_credentials(
    snap: &EffectivePolicySnapshot,
    op: CredentialOp<'_>,
) -> Result<Option<u32>, PolicyDenial> {
    let c = &snap.credentials;
    match op {
        CredentialOp::CreateGrant {
            provider,
            grant_mode,
        } => {
            if let Some(ref providers) = c.allowed_providers
                && !contains_ci(providers, provider)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allowed_providers",
                    format!(
                        "Credential provider '{provider}' is not permitted by enterprise policy"
                    ),
                ));
            }
            if grant_mode.eq_ignore_ascii_case("permanent") && !c.allow_permanent_grants {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allow_permanent_grants",
                    "Permanent credential grants are prohibited by enterprise policy",
                ));
            }
            if let Some(ref modes) = c.allowed_grant_modes
                && !contains_ci(modes, grant_mode)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allowed_grant_modes",
                    format!(
                        "Credential grant mode '{grant_mode}' is not allowed by enterprise policy"
                    ),
                ));
            }
        }
        CredentialOp::ReadCredential {
            provider,
            is_routine_unattended,
            requested_fields,
        } => {
            if let (Some(providers), Some(p)) = (&c.allowed_providers, provider)
                && !contains_ci(providers, p)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allowed_providers",
                    format!("Credential provider '{p}' is not permitted by enterprise policy"),
                ));
            }
            if is_routine_unattended && !c.allow_routine_unattended_read {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allow_routine_unattended_read",
                    "Unattended credential access in routines is prohibited by enterprise policy",
                ));
            }
            if let Some(ref allowed_fields) = c.allowed_fields {
                for field in requested_fields {
                    if !contains_ci(allowed_fields, field) {
                        return Err(PolicyDenial::new(
                            ERR_POLICY_CREDENTIAL_FORBIDDEN,
                            "credentials.allowed_fields",
                            format!(
                                "Credential field '{field}' is prohibited by enterprise policy"
                            ),
                        ));
                    }
                }
            }
        }
        CredentialOp::BrowserAutofill => {
            if !c.allow_browser_autofill {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allow_browser_autofill",
                    "Browser credential autofill is prohibited by enterprise policy",
                ));
            }
        }
        CredentialOp::DesktopAutofill => {
            if !c.allow_desktop_autofill {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allow_desktop_autofill",
                    "Desktop credential autofill is prohibited by enterprise policy",
                ));
            }
        }
        CredentialOp::ProcessSecretInjection => {
            if !c.allow_process_secret_injection {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CREDENTIAL_FORBIDDEN,
                    "credentials.allow_process_secret_injection",
                    "Process secret injection is prohibited by enterprise policy",
                ));
            }
        }
    }
    Ok(c.max_temporary_grant_hours)
}

pub fn eval_automation(
    snap: &EffectivePolicySnapshot,
    op: AutomationOp<'_>,
) -> Result<(), PolicyDenial> {
    let a = &snap.automation;
    match op {
        AutomationOp::CreateOrEnableRoutine {
            schedule_kind,
            current_active_count,
            cron_count,
            interval_seconds,
        } => {
            if !a.allow_routines {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allow_routines",
                    "Scheduled routines are disabled by enterprise policy",
                ));
            }
            if let Some(ref kinds) = a.allowed_schedule_kinds
                && !contains_ci(kinds, schedule_kind)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allowed_schedule_kinds",
                    format!("Routine schedule kind '{schedule_kind}' is not allowed"),
                ));
            }
            if let Some(max_r) = a.max_active_routines
                && current_active_count >= max_r
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.max_active_routines",
                    format!("Active routine limit ({max_r}) reached by enterprise policy"),
                ));
            }
            if let Some(max_cron) = a.max_cron_schedules_per_routine
                && cron_count > max_cron
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.max_cron_schedules_per_routine",
                    format!("Cron schedule count exceeds enterprise limit ({max_cron})"),
                ));
            }
            let min_sec = a.min_schedule_interval_seconds.max(300);
            if let Some(interval) = interval_seconds
                && interval < min_sec
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.min_schedule_interval_seconds",
                    format!(
                        "Schedule interval ({interval}s) is below enterprise minimum ({min_sec}s)"
                    ),
                ));
            }
        }
        AutomationOp::ExecuteBackground => {
            if !a.allow_routines || !a.allow_background_execution {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allow_background_execution",
                    "Background routine execution is disabled by enterprise policy",
                ));
            }
        }
        AutomationOp::InboundWebhook { source } => {
            if !a.allow_inbound_webhooks {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allow_inbound_webhooks",
                    "Inbound automation webhooks are prohibited by enterprise policy",
                ));
            }
            if let Some(ref allowed) = a.allowed_webhook_sources
                && !contains_ci(allowed, source)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allowed_webhook_sources",
                    format!("Webhook source '{source}' is not allowed by enterprise policy"),
                ));
            }
        }
        AutomationOp::ExternalImTrigger => {
            if !a.allow_external_im_triggers {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allow_external_im_triggers",
                    "External IM event triggers are prohibited by enterprise policy",
                ));
            }
        }
        AutomationOp::ProjectSchedule => {
            if !a.allow_project_schedules {
                return Err(PolicyDenial::new(
                    ERR_POLICY_AUTOMATION_LIMIT,
                    "automation.allow_project_schedules",
                    "Project schedules are disabled by enterprise policy",
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_computer_access(
    snap: &EffectivePolicySnapshot,
    client_type: Option<&str>,
    op: ComputerAccessOp,
) -> Result<(), PolicyDenial> {
    let ca = bucket_for(snap, client_type).computer_access;
    match op {
        ComputerAccessOp::View if !ca.allow_view => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_view",
            "Viewing cloud computer screen is prohibited on this client",
        )),
        ComputerAccessOp::Control if !ca.allow_control => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_control",
            "Controlling cloud computer input is prohibited on this client",
        )),
        ComputerAccessOp::Takeover if !ca.allow_takeover => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_takeover",
            "Manual cloud computer takeover is prohibited on this client",
        )),
        ComputerAccessOp::FrameCapture if !ca.allow_frame_capture => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_frame_capture",
            "Cloud computer frame capture is prohibited on this client",
        )),
        ComputerAccessOp::Vnc if !ca.allow_vnc => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_vnc",
            "VNC remote access is prohibited on this client",
        )),
        ComputerAccessOp::Handoff if !ca.allow_handoff => Err(PolicyDenial::new(
            ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN,
            "computer.allow_handoff",
            "Human handoff on cloud computer is prohibited on this client",
        )),
        _ => Ok(()),
    }
}

pub fn eval_computer_network(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: ComputerNetworkOp<'_>,
) -> Result<(), PolicyDenial> {
    let cn = &snap.computer_network;
    match op {
        ComputerNetworkOp::SetLanMode => {
            if !cn.allow_lan_mode || mandatory.external_egress_restricted {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "computer_network.allow_lan_mode",
                    "Full LAN access mode is prohibited by enterprise policy",
                ));
            }
        }
        ComputerNetworkOp::BotProposal => {
            if !cn.allow_bot_proposals {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "computer_network.allow_bot_proposals",
                    "Bot-initiated network policy expansion proposals are disabled",
                ));
            }
        }
        ComputerNetworkOp::AllowCidr(cidr) => {
            let trimmed = cidr.trim();
            if cn
                .blocked_cidrs
                .iter()
                .any(|b| cidr_overlaps_str(trimmed, b))
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "computer_network.blocked_cidrs",
                    format!("CIDR '{trimmed}' overlaps enterprise blocked range"),
                ));
            }
            if let Some(ref permitted) = cn.permitted_cidrs {
                let inside = permitted.iter().any(|p| cidr_is_subset_str(trimmed, p));
                if !inside {
                    return Err(PolicyDenial::new(
                        ERR_POLICY_FORBIDDEN,
                        "computer_network.permitted_cidrs",
                        format!("CIDR '{trimmed}' is outside enterprise permitted subnets"),
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn eval_agents(
    snap: &EffectivePolicySnapshot,
    op: AgentPolicyOp<'_>,
) -> Result<(), PolicyDenial> {
    let ag = &snap.agents;
    match op {
        AgentPolicyOp::CreateCompanionBot {
            current_companion_count,
        } => {
            if !ag.allow_companion_creation {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.allow_companion_creation",
                    "Creating companion bots is prohibited by enterprise policy",
                ));
            }
            if let Some(max_bots) = ag.max_companion_bots
                && current_companion_count >= max_bots
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.max_companion_bots",
                    format!("Companion bot limit ({max_bots}) reached by enterprise policy"),
                ));
            }
        }
        AgentPolicyOp::SpawnSubagent {
            subagent_type,
            current_concurrent_subagents,
        } => {
            if !ag.allow_subagents {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.allow_subagents",
                    "Spawning subagents is disabled by enterprise policy",
                ));
            }
            if let Some(ref allowed) = ag.allowed_subagent_types
                && !contains_ci(allowed, subagent_type)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.allowed_subagent_types",
                    format!("Subagent type '{subagent_type}' is not allowed by enterprise policy"),
                ));
            }
            if let Some(max_sub) = ag.max_concurrent_subagents
                && current_concurrent_subagents >= max_sub
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.max_concurrent_subagents",
                    format!("Concurrent subagent limit ({max_sub}) reached"),
                ));
            }
        }
        AgentPolicyOp::StartTask {
            current_concurrent_tasks,
        } => {
            if let Some(max_t) = ag.max_concurrent_tasks
                && current_concurrent_tasks >= max_t
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.max_concurrent_tasks",
                    format!("Concurrent task limit ({max_t}) reached by enterprise policy"),
                ));
            }
        }
        AgentPolicyOp::UseGraphicalWorker => {
            if !ag.allow_graphical_workers {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.allow_graphical_workers",
                    "Graphical GUI workers are disabled by enterprise policy",
                ));
            }
        }
        AgentPolicyOp::CoordinatedGroup => {
            if !ag.allow_coordinated_groups {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "agents.allow_coordinated_groups",
                    "Multi-agent coordinated groups are disabled by enterprise policy",
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_storage(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: StoragePolicyOp<'_>,
) -> Result<(), PolicyDenial> {
    let st = &snap.storage;
    match op {
        StoragePolicyOp::Connect { connector_key } => {
            if !st.allow_external_connections {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allow_external_connections",
                    "External cloud storage connections are disabled by enterprise policy",
                ));
            }
            if let Some(ref allowed) = st.allowed_connectors
                && !contains_ci(allowed, connector_key)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allowed_connectors",
                    format!("External storage connector '{connector_key}' is not permitted"),
                ));
            }
        }
        StoragePolicyOp::Operation {
            connector_key,
            operation,
            is_unapproved_write,
        } => {
            if !st.allow_external_connections {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allow_external_connections",
                    "External cloud storage is disabled by enterprise policy",
                ));
            }
            if let Some(ref allowed) = st.allowed_connectors
                && !contains_ci(allowed, connector_key)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allowed_connectors",
                    format!("External storage connector '{connector_key}' is not permitted"),
                ));
            }
            if contains_ci(&st.denied_operations, operation) {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.denied_operations",
                    format!(
                        "External storage operation '{operation}' is denied by enterprise policy"
                    ),
                ));
            }
            if let Some(ref allowed_ops) = st.allowed_operations
                && !contains_ci(allowed_ops, operation)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allowed_operations",
                    format!("External storage operation '{operation}' is not permitted"),
                ));
            }
            if is_unapproved_write
                && (!st.allow_unapproved_writes
                    || mandatory.approval_gate_required
                    || mandatory.external_egress_restricted)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allow_unapproved_writes",
                    "Unapproved writes to external storage are prohibited by enterprise policy",
                ));
            }
        }
        StoragePolicyOp::ExternalImport => {
            if !st.allow_external_import {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "storage.allow_external_import",
                    "Importing files from external storage is disabled by enterprise policy",
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_calendar(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: CalendarPolicyOp,
) -> Result<(), PolicyDenial> {
    let cal = &snap.calendar;
    match op {
        CalendarPolicyOp::IcsFeed => {
            if !cal.allow_ics_feeds || mandatory.external_egress_restricted {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CALENDAR_FORBIDDEN,
                    "calendar.allow_ics_feeds",
                    "Calendar ICS feeds are disabled by enterprise policy",
                ));
            }
        }
        CalendarPolicyOp::CalDavRead => {
            if !cal.allow_caldav || mandatory.external_egress_restricted {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CALENDAR_FORBIDDEN,
                    "calendar.allow_caldav",
                    "CalDAV access is disabled by enterprise policy",
                ));
            }
        }
        CalendarPolicyOp::CalDavWrite => {
            if !cal.allow_caldav
                || !cal.allow_caldav_writeback
                || mandatory.external_egress_restricted
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CALENDAR_FORBIDDEN,
                    "calendar.allow_caldav_writeback",
                    "CalDAV writeback is prohibited by enterprise policy",
                ));
            }
        }
        CalendarPolicyOp::ExternalCalendarSync {
            current_sync_accounts,
        } => {
            if !cal.allow_external_calendar {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CALENDAR_FORBIDDEN,
                    "calendar.allow_external_calendar",
                    "External calendar synchronization is disabled by enterprise policy",
                ));
            }
            if let Some(max_acc) = cal.max_sync_accounts
                && current_sync_accounts >= max_acc
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_CALENDAR_FORBIDDEN,
                    "calendar.max_sync_accounts",
                    format!("External calendar sync account limit ({max_acc}) reached"),
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_push_notify(
    snap: &EffectivePolicySnapshot,
    mandatory: &MandatoryDirectiveOverlay,
    op: PushNotifyOp<'_>,
) -> Result<(), PolicyDenial> {
    let pn = &snap.push;
    match op {
        PushNotifyOp::ExternalSubscription { connector_key } => {
            if !pn.allow_external_subscriptions || mandatory.external_egress_restricted {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "notifications.allow_external_subscriptions",
                    "External notification subscriptions are prohibited by enterprise policy",
                ));
            }
            if contains_ci(&pn.denied_connectors, connector_key) {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "notifications.denied_connectors",
                    format!(
                        "Notification connector '{connector_key}' is denied by enterprise policy"
                    ),
                ));
            }
            if let Some(ref allowed) = pn.allowed_connectors
                && !contains_ci(allowed, connector_key)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "notifications.allowed_connectors",
                    format!("Notification connector '{connector_key}' is not permitted"),
                ));
            }
        }
        PushNotifyOp::DevicePush {
            provider,
            route_mode,
        } => {
            let prov = provider.trim().to_ascii_lowercase();
            let mode = route_mode.trim().to_ascii_lowercase();
            if prov == "unifiedpush" && !pn.allow_unifiedpush {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "push.allow_unifiedpush",
                    "UnifiedPush delivery is prohibited by enterprise policy",
                ));
            }
            if matches!(prov.as_str(), "apns" | "fcm") && !pn.allow_vendor_delivery {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "push.allow_vendor_delivery",
                    "Vendor push (APNs/FCM) delivery is prohibited by enterprise policy",
                ));
            }
            if let Some(ref allowed_p) = pn.allowed_providers
                && !contains_ci(allowed_p, &prov)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "push.allowed_providers",
                    format!("Push provider '{provider}' is not permitted by enterprise policy"),
                ));
            }
            if let Some(ref allowed_m) = pn.allowed_route_modes
                && !contains_ci(allowed_m, &mode)
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_OUTBOUND_FORBIDDEN,
                    "push.allowed_route_modes",
                    format!("Push route mode '{route_mode}' is not permitted by enterprise policy"),
                ));
            }
        }
    }
    Ok(())
}

pub fn eval_memory(snap: &EffectivePolicySnapshot, op: MemoryPolicyOp) -> Result<(), PolicyDenial> {
    let mem = &snap.memory;
    match op {
        MemoryPolicyOp::AutomaticLearning if !mem.allow_automatic_learning => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "memory.allow_automatic_learning",
                "Automatic memory extraction is disabled by enterprise policy",
            ))
        }
        MemoryPolicyOp::Dream if !mem.allow_dream => Err(PolicyDenial::new(
            ERR_POLICY_FORBIDDEN,
            "memory.allow_dream",
            "Background memory consolidation (Dream) is disabled by enterprise policy",
        )),
        MemoryPolicyOp::DreamAutoApply if !mem.allow_dream_auto_apply => Err(PolicyDenial::new(
            ERR_POLICY_FORBIDDEN,
            "memory.allow_dream_auto_apply",
            "Automatic applying of dream memory changes is disabled by enterprise policy",
        )),
        MemoryPolicyOp::UserScope if !mem.allow_user_scope => Err(PolicyDenial::new(
            ERR_POLICY_FORBIDDEN,
            "memory.allow_user_scope",
            "User-scoped shared memory is disabled by enterprise policy",
        )),
        MemoryPolicyOp::NoteSync if !mem.allow_note_sync => Err(PolicyDenial::new(
            ERR_POLICY_FORBIDDEN,
            "memory.allow_note_sync",
            "Memory note sync is disabled by enterprise policy",
        )),
        MemoryPolicyOp::CrossBotTranscript if !mem.allow_cross_bot_transcript => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "memory.allow_cross_bot_transcript",
                "Cross-bot transcript reading is disabled by enterprise policy",
            ))
        }
        MemoryPolicyOp::CrossChannelTranscript if !mem.allow_cross_channel_transcript => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "memory.allow_cross_channel_transcript",
                "Cross-channel transcript reading is disabled by enterprise policy",
            ))
        }
        MemoryPolicyOp::SiblingActivityRead if !mem.allow_sibling_activity_read => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "memory.allow_sibling_activity_read",
                "Reading sibling bot activity is disabled by enterprise policy",
            ))
        }
        MemoryPolicyOp::VoiceMemoryDigest if !mem.allow_voice_memory_digest => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "memory.allow_voice_memory_digest",
                "Voice memory digest extraction is disabled by enterprise policy",
            ))
        }
        _ => Ok(()),
    }
}

pub fn eval_voice(
    snap: &EffectivePolicySnapshot,
    client_type: Option<&str>,
    op: VoicePolicyOp,
) -> Result<Option<u32>, PolicyDenial> {
    let v = bucket_for(snap, client_type).voice;
    match op {
        VoicePolicyOp::Realtime {
            current_concurrent_sessions,
        } => {
            if !v.allow_realtime {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "voice.allow_realtime",
                    "Realtime voice sessions are disabled on this client by enterprise policy",
                ));
            }
            if let Some(max_c) = v.max_concurrent_sessions
                && current_concurrent_sessions >= max_c
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "voice.max_concurrent_sessions",
                    format!("Concurrent voice session limit ({max_c}) reached"),
                ));
            }
        }
        VoicePolicyOp::GroupCall {
            requested_participants,
        } => {
            if !v.allow_group_calls {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "voice.allow_group_calls",
                    "Group voice calls are disabled on this client by enterprise policy",
                ));
            }
            if let Some(max_p) = v.max_group_participants
                && requested_participants > max_p
            {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "voice.max_group_participants",
                    format!("Group voice call participants exceed limit ({max_p})"),
                ));
            }
        }
        VoicePolicyOp::NoteTranscription => {
            if !v.allow_note_transcription {
                return Err(PolicyDenial::new(
                    ERR_POLICY_FORBIDDEN,
                    "voice.allow_note_transcription",
                    "Voice note transcription is disabled on this client by enterprise policy",
                ));
            }
        }
    }
    Ok(v.max_session_minutes)
}

pub fn eval_privacy(
    snap: &EffectivePolicySnapshot,
    client_type: Option<&str>,
    op: PrivacyPolicyOp,
) -> Result<(), PolicyDenial> {
    let p = bucket_for(snap, client_type).privacy;
    match op {
        PrivacyPolicyOp::LocationSubmission if !p.allow_location_submission => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "privacy.allow_location_submission",
                "Submitting client location is prohibited by enterprise policy",
            ))
        }
        PrivacyPolicyOp::LocationUseByBots if !p.allow_location_use_by_bots => {
            Err(PolicyDenial::new(
                ERR_POLICY_FORBIDDEN,
                "privacy.allow_location_use_by_bots",
                "Bot access to user location is prohibited by enterprise policy",
            ))
        }
        _ => Ok(()),
    }
}

// ============================================================================
// Pure IPv4/IPv6 CIDR helpers for `computer_network.*`
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedCidr {
    V4 { net: u32, prefix: u8 },
    V6 { net: u128, prefix: u8 },
}

fn parse_cidr(raw: &str) -> Option<ParsedCidr> {
    let trimmed = raw.trim();
    let (addr_str, prefix_opt) = match trimmed.split_once('/') {
        Some((a, p)) => (a.trim(), Some(p.trim())),
        None => (trimmed, None),
    };
    let ip: std::net::IpAddr = addr_str.parse().ok()?;
    match ip {
        std::net::IpAddr::V4(v4) => {
            let prefix = match prefix_opt {
                Some(p) => p.parse::<u8>().ok()?,
                None => 32,
            };
            if prefix > 32 {
                return None;
            }
            let mask = if prefix == 0 {
                0u32
            } else {
                !0u32 << (32 - prefix)
            };
            Some(ParsedCidr::V4 {
                net: u32::from(v4) & mask,
                prefix,
            })
        }
        std::net::IpAddr::V6(v6) => {
            let prefix = match prefix_opt {
                Some(p) => p.parse::<u8>().ok()?,
                None => 128,
            };
            if prefix > 128 {
                return None;
            }
            let mask = if prefix == 0 {
                0u128
            } else {
                !0u128 << (128 - prefix)
            };
            Some(ParsedCidr::V6 {
                net: u128::from(v6) & mask,
                prefix,
            })
        }
    }
}

fn cidr_is_subset(inner: ParsedCidr, outer: ParsedCidr) -> bool {
    match (inner, outer) {
        (ParsedCidr::V4 { net: a, prefix: pa }, ParsedCidr::V4 { net: b, prefix: pb }) => {
            if pa < pb {
                return false;
            }
            let mask = if pb == 0 { 0u32 } else { !0u32 << (32 - pb) };
            (a & mask) == b
        }
        (ParsedCidr::V6 { net: a, prefix: pa }, ParsedCidr::V6 { net: b, prefix: pb }) => {
            if pa < pb {
                return false;
            }
            let mask = if pb == 0 { 0u128 } else { !0u128 << (128 - pb) };
            (a & mask) == b
        }
        _ => false,
    }
}

fn cidr_overlaps_str(a: &str, b: &str) -> bool {
    match (parse_cidr(a), parse_cidr(b)) {
        (Some(ca), Some(cb)) => cidr_is_subset(ca, cb) || cidr_is_subset(cb, ca),
        _ => a.eq_ignore_ascii_case(b),
    }
}

fn cidr_is_subset_str(inner: &str, outer: &str) -> bool {
    match (parse_cidr(inner), parse_cidr(outer)) {
        (Some(ci), Some(co)) => cidr_is_subset(ci, co),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_and_file_and_cidr_enforcement_work_precisely() {
        let mut snap = EffectivePolicySnapshot::default();
        snap.tools.disabled_namespaces = vec!["host".to_owned()];
        snap.tools.require_approval_tools = vec!["WebFetch".to_owned()];
        let mandatory = MandatoryDirectiveOverlay::default();

        assert!(eval_tool_policy(&snap, &mandatory, "host", "Shell").is_err());
        assert_eq!(
            eval_tool_policy(&snap, &mandatory, "web", "WebFetch").unwrap(),
            ToolPolicyDecision::RequireApproval
        );
        assert_eq!(
            eval_tool_policy(&snap, &mandatory, "builtin", "ReadFile").unwrap(),
            ToolPolicyDecision::Allow
        );

        // Per-client bucket: web blocks download, desktop allows
        let mut web_bucket = ClientScopedPolicyBucket::default();
        web_bucket.file_transfer.allow_file_download = false;
        snap.by_client_type.insert("web".to_owned(), web_bucket);
        snap.by_client_type
            .insert("desktop".to_owned(), ClientScopedPolicyBucket::default());

        assert!(
            eval_file_transfer(&snap, Some("web"), FileTransferAction::Download, None, None)
                .is_err()
        );
        assert!(
            eval_file_transfer(
                &snap,
                Some("desktop"),
                FileTransferAction::Download,
                Some(1024),
                Some("report.pdf")
            )
            .is_ok()
        );
        assert!(
            eval_file_transfer(
                &snap,
                Some("desktop"),
                FileTransferAction::Download,
                Some(1024),
                Some("secret.pem")
            )
            .is_err()
        );

        // Cloud metadata CIDR blocked by default
        assert!(
            eval_computer_network(
                &snap,
                &mandatory,
                ComputerNetworkOp::AllowCidr("169.254.169.254/32")
            )
            .is_err()
        );
        assert!(eval_computer_network(&snap, &mandatory, ComputerNetworkOp::SetLanMode).is_err());
        snap.computer_network.permitted_cidrs = Some(vec!["10.20.0.0/16".to_owned()]);
        assert!(
            eval_computer_network(
                &snap,
                &mandatory,
                ComputerNetworkOp::AllowCidr("10.20.5.0/24")
            )
            .is_ok()
        );
        assert!(
            eval_computer_network(
                &snap,
                &mandatory,
                ComputerNetworkOp::AllowCidr("10.30.0.0/16")
            )
            .is_err()
        );
    }
}
