use url::Url;

use crate::error::{DesktopError, DesktopResult};

pub const ALLOWED_SANDBOX_PROVIDERS: &[&str] = &[
    "none",
    "os-sandbox",
    "docker",
    "local-vm",
    "e2b",
    "daytona",
    "boat",
    "wuying",
];

pub const CORE_SERVICES: &[&str] = &["worker", "computer", "caddy"];

/// Verifies that the target server URL points strictly to a local loopback address matching
/// the managed installation's port (`canManageLocalInstallation`, Spec 012 Req 6.1 & §6.5).
pub fn can_manage_local_installation(server_url: &str, expected_port: u16) -> bool {
    let Ok(parsed) = Url::parse(server_url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let host = parsed.host_str().unwrap_or("");
    let is_loopback = host == "127.0.0.1"
        || host.eq_ignore_ascii_case("localhost")
        || host == "[::1]"
        || host == "::1";
    if !is_loopback {
        return false;
    }
    let port = parsed.port_or_known_default().unwrap_or(0);
    port == expected_port
}

pub fn validate_sandbox_provider(provider: &str) -> DesktopResult<String> {
    let normalized = provider.trim().to_ascii_lowercase();
    if ALLOWED_SANDBOX_PROVIDERS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(DesktopError::invalid_input(format!(
            "Unsupported sandbox provider '{provider}'"
        )))
    }
}

/// Validates local service names for restart/logs operations:
/// - `worker`, `computer`, `caddy` allowed in both spaces;
/// - `voice-local` allowed ONLY in personal space (strictly blocked in enterprise space!).
pub fn validate_local_service_name(service: &str, is_enterprise: bool) -> DesktopResult<String> {
    let normalized = service.trim().to_ascii_lowercase();
    if CORE_SERVICES.contains(&normalized.as_str()) {
        return Ok(normalized);
    }
    if normalized == "voice-local" {
        if is_enterprise {
            return Err(DesktopError::new(
                "ENTERPRISE_POLICY_BLOCKED",
                "Local voice-local service is disabled in Enterprise space",
            ));
        }
        return Ok(normalized);
    }
    Err(DesktopError::invalid_input(format!(
        "Service '{service}' is not in the allowed local service list"
    )))
}

/// Returns expected core containers for a given sandbox provider:
/// - `docker` orchestrates `worker` + `computer`;
/// - `none` or cloud sandboxes (`e2b`/`daytona`/`boat`/`wuying`) orchestrate only `worker`
///   so missing local `computer` is never reported as an error.
pub fn expected_core_services_for_sandbox(sandbox_provider: &str) -> Vec<&'static str> {
    match sandbox_provider.trim().to_ascii_lowercase().as_str() {
        "docker" => vec!["worker", "computer"],
        _ => vec!["worker"],
    }
}
