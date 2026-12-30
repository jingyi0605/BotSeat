//! Server configuration resolved strictly from canonical `BOTSEAT_*` environment variables.

use std::path::PathBuf;

use botseat_core::enterprise::{
    EXECUTION_ENVIRONMENT_CAPABILITIES, MANDATORY_ENTERPRISE_COLLAB_CAPABILITIES,
    MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES, clamp_plugin_policy_ttl_ms,
};
use botseat_core::{
    AuthMode, CoreError, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind,
    SpaceEnvResolver, SpacePolicyState, SpaceType,
};
use botseat_plugins::EnterprisePluginHubConfig;

pub const DEFAULT_PI_BRIDGE_SOCKET: &str = "/run/botseat/pi-bridge.sock";
pub const DEFAULT_PI_BRIDGE_IDLE_TIMEOUT_SECS: u64 = 300;
pub const DEFAULT_VOICE_LOCAL_IDLE_TIMEOUT_SECS: u64 = 300;

/// Remote access proxy mode (`BOTSEAT_ACCESS_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    Direct,
    Proxy,
    Tailscale,
}

impl AccessMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("proxy" | "https") => Self::Proxy,
            Some("tailscale") => Self::Tailscale,
            _ => Self::Direct,
        }
    }
}

/// Complete configuration for `botseat-server`.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub space_env: ResolvedSpaceEnv,
    pub auth_secret: Vec<u8>,
    pub control_token: Option<String>,
    pub hub_public_key_pem: Option<String>,
    pub instance_id: Option<String>,
    pub enterprise_owner_user_id: Option<String>,
    pub public_url: Option<String>,
    pub enterprise_plugin_policy_ttl_ms: u64,
    pub enterprise_sensitive_terms: Vec<String>,
    pub access_mode: AccessMode,
    pub proxy_secret: Option<String>,
    pub trusted_origins: Vec<String>,
    pub computer_base_url: Option<String>,
    pub computer_control_token: Option<String>,
    /// Spec 014.1: `BOTSEAT_PUSH_RELAY_URL` replaces the official relay URL (staging / tests).
    pub push_relay_url_override: Option<String>,
    pub computer_name: Option<String>,
    pub computer_viewer_port_base: Option<u16>,
    pub inference_probe_url: Option<String>,
    pub pi_bridge_socket_path: PathBuf,
    pub pi_bridge_idle_timeout_secs: u64,
    pub asset_root: PathBuf,
    pub workspace_root: PathBuf,
    pub plugin_state_root: PathBuf,
    pub plugin_media_root: PathBuf,
    pub voice_models_dir: PathBuf,
    pub voice_runtime_dir: PathBuf,
    pub voice_local_idle_timeout_secs: u64,
    pub web_root: Option<PathBuf>,
    pub location_enabled: bool,
    pub release_version: String,
    pub api_protocol_version: String,
    pub minimum_client_version: String,
    pub maximum_client_version_exclusive: String,
    pub recommended_client_version: String,
    pub default_update_channel: String,
    pub update_state_dir: PathBuf,
    pub enterprise_policy_state: SpacePolicyState,
    pub extra_mandatory_client_capabilities: Vec<String>,
    pub cookie_secure: bool,
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|s| !s.trim().is_empty())
}

impl ServerConfig {
    /// Load configuration from process environment variables.
    pub fn from_env() -> Result<Self, CoreError> {
        let space_env = SpaceEnvResolver::resolve(|k| std::env::var(k).ok())?;

        let host = env_non_empty("BOTSEAT_SERVER_HOST").unwrap_or_else(|| "0.0.0.0".to_owned());
        let port = std::env::var("BOTSEAT_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8787);

        let asset_root = env_non_empty("BOTSEAT_ASSET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data/assets"));

        // Keep private persistent connector state OUTSIDE `asset_root` so Portable Archive
        // never accidentally exports live WhatsApp Signal session keys (`Spec 010.5`).
        let data_parent = asset_root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data"));
        let workspace_root = env_non_empty("BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if data_parent == std::path::Path::new("/data")
                    && std::path::Path::new("/workspace").exists()
                {
                    PathBuf::from("/workspace")
                } else {
                    data_parent.join("os-sandbox")
                }
            });
        let plugin_state_root = env_non_empty("BOTSEAT_PLUGIN_STATE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_parent.join("plugin-state"));
        let plugin_media_root = env_non_empty("WHATSAPP_MEDIA_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_parent.join("plugin-media"));
        let voice_models_dir = env_non_empty("BOTSEAT_VOICE_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_parent.join("voice-models"));
        let voice_runtime_dir = env_non_empty("BOTSEAT_VOICE_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| voice_models_dir.join("_runtime"));
        let voice_local_idle_timeout_secs = env_non_empty("BOTSEAT_VOICE_LOCAL_IDLE_TIMEOUT_SECS")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .unwrap_or(DEFAULT_VOICE_LOCAL_IDLE_TIMEOUT_SECS);

        let auth_secret = match env_non_empty("BOTSEAT_AUTH_SECRET") {
            Some(s) => s.into_bytes(),
            None => load_or_generate_auth_secret(&asset_root),
        };

        let control_token = env_non_empty("BOTSEAT_CONTROL_TOKEN");
        let hub_public_key_pem =
            env_non_empty("BOTSEAT_HUB_PUBLIC_KEY_PEM").map(|s| s.replace("\\n", "\n"));
        let instance_id = env_non_empty("BOTSEAT_INSTANCE_ID");
        let enterprise_owner_user_id = env_non_empty("BOTSEAT_ENTERPRISE_OWNER_USER_ID")
            .or_else(|| env_non_empty("BOTSEAT_MEMBER_ID"));
        let public_url = env_non_empty("BOTSEAT_PUBLIC_URL");
        let enterprise_plugin_policy_ttl_ms = clamp_plugin_policy_ttl_ms(
            env_non_empty("BOTSEAT_ENTERPRISE_PLUGIN_POLICY_TTL_MS")
                .and_then(|s| s.trim().parse::<u64>().ok()),
        );
        let enterprise_sensitive_terms = env_non_empty("BOTSEAT_ENTERPRISE_SENSITIVE_TERMS")
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|t| t.chars().count() >= 2)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let access_mode = AccessMode::parse(env_non_empty("BOTSEAT_ACCESS_MODE").as_deref());
        let proxy_secret = env_non_empty("BOTSEAT_PROXY_SECRET");

        let trusted_origins = env_non_empty("BOTSEAT_TRUSTED_ORIGINS")
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|o| !o.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let computer_base_url = env_non_empty("BOTSEAT_COMPUTER_URL");
        let computer_control_token =
            env_non_empty("BOTSEAT_COMPUTER_CONTROL_TOKEN").or_else(|| control_token.clone());
        let computer_name = env_non_empty("BOTSEAT_COMPUTER_NAME");
        let computer_viewer_port_base = env_non_empty("BOTSEAT_COMPUTER_VIEWER_PORT_BASE")
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|&p| p > 0);
        let inference_probe_url = env_non_empty("BOTSEAT_INFERENCE_PROBE_URL");

        let pi_bridge_socket_path = env_non_empty("BOTSEAT_PI_BRIDGE_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_PI_BRIDGE_SOCKET));
        let pi_bridge_idle_timeout_secs = env_non_empty("BOTSEAT_PI_BRIDGE_IDLE_TIMEOUT_SECS")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .unwrap_or(DEFAULT_PI_BRIDGE_IDLE_TIMEOUT_SECS);

        let web_root = env_non_empty("BOTSEAT_WEB_ROOT").map(PathBuf::from);

        let location_enabled = std::env::var("BOTSEAT_LOCATION_ENABLED")
            .ok()
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);

        let release_version = env_non_empty("BOTSEAT_RELEASE_VERSION")
            .or_else(|| env_non_empty("BOTSEAT_VERSION"))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let (default_min_client, default_max_client) =
            default_compatibility_window(&release_version);

        let api_protocol_version =
            env_non_empty("BOTSEAT_API_PROTOCOL_VERSION").unwrap_or_else(|| "0".to_owned());
        let minimum_client_version = env_non_empty("BOTSEAT_MINIMUM_CLIENT_VERSION")
            .or_else(|| env_non_empty("BOTSEAT_MIN_CLIENT_VERSION"))
            .unwrap_or(default_min_client);
        let maximum_client_version_exclusive =
            env_non_empty("BOTSEAT_MAXIMUM_CLIENT_VERSION_EXCLUSIVE")
                .or_else(|| env_non_empty("BOTSEAT_MAX_CLIENT_VERSION_EXCLUSIVE"))
                .unwrap_or(default_max_client);
        let recommended_client_version = env_non_empty("BOTSEAT_RECOMMENDED_CLIENT_VERSION")
            .unwrap_or_else(|| release_version.clone());

        let default_update_channel = std::env::var("BOTSEAT_UPDATE_CHANNEL")
            .ok()
            .filter(|s| matches!(s.as_str(), "stable" | "beta"))
            .unwrap_or_else(|| "stable".to_owned());

        let update_state_dir = env_non_empty("BOTSEAT_UPDATE_STATE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_parent.clone());

        let cookie_secure = std::env::var("BOTSEAT_COOKIE_SECURE")
            .ok()
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);

        let enterprise_policy_state = if space_env.space_type == SpaceType::Enterprise
            && (space_env.hub_url.is_none() || space_env.enterprise_id.is_none())
        {
            SpacePolicyState::PausedUnverified
        } else {
            SpacePolicyState::Active
        };

        Ok(Self {
            host,
            port,
            space_env,
            auth_secret,
            control_token,
            hub_public_key_pem,
            instance_id,
            enterprise_owner_user_id,
            public_url,
            enterprise_plugin_policy_ttl_ms,
            enterprise_sensitive_terms,
            access_mode,
            proxy_secret,
            trusted_origins,
            computer_base_url,
            computer_control_token,
            push_relay_url_override: env_non_empty(botseat_core::push::PUSH_RELAY_URL_ENV),
            computer_name,
            computer_viewer_port_base,
            inference_probe_url,
            pi_bridge_socket_path,
            pi_bridge_idle_timeout_secs,
            workspace_root,
            asset_root,
            plugin_state_root,
            plugin_media_root,
            voice_models_dir,
            voice_runtime_dir,
            voice_local_idle_timeout_secs,
            web_root,
            location_enabled,
            release_version,
            api_protocol_version,
            minimum_client_version,
            maximum_client_version_exclusive,
            recommended_client_version,
            default_update_channel,
            update_state_dir,
            enterprise_policy_state,
            extra_mandatory_client_capabilities: Vec::new(),
            cookie_secure,
        })
    }

    /// Build a deterministic configuration for unit/integration tests.
    pub fn for_tests(asset_root: PathBuf) -> Self {
        let data_parent = asset_root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| asset_root.clone());
        let workspace_root = data_parent.join("os-sandbox");
        let plugin_state_root = data_parent.join("plugin-state");
        let plugin_media_root = data_parent.join("plugin-media");
        let voice_models_dir = data_parent.join("voice-models");
        let voice_runtime_dir = voice_models_dir.join("_runtime");
        let release_version = env!("CARGO_PKG_VERSION").to_owned();
        let (minimum_client_version, maximum_client_version_exclusive) =
            default_compatibility_window(&release_version);
        let update_state_dir = asset_root.join(".update-state");
        Self {
            host: "127.0.0.1".to_owned(),
            port: 0,
            space_env: ResolvedSpaceEnv {
                server_kind: ServerKind::Personal,
                space_type: SpaceType::Personal,
                db_mode: DbMode::External,
                database_url: None,
                auth_mode: AuthMode::Required,
                sandbox_provider: SandboxProviderKind::Docker,
                enterprise_id: None,
                enterprise_name: None,
                hub_url: None,
                hub_instance_token: None,
                has_enterprise_signal: false,
            },
            auth_secret: b"test-auth-secret-32-bytes-minimum!!".to_vec(),
            control_token: Some("test-control-token-secret".to_owned()),
            hub_public_key_pem: None,
            instance_id: None,
            enterprise_owner_user_id: None,
            public_url: None,
            enterprise_plugin_policy_ttl_ms: clamp_plugin_policy_ttl_ms(None),
            enterprise_sensitive_terms: Vec::new(),
            access_mode: AccessMode::Direct,
            proxy_secret: None,
            trusted_origins: Vec::new(),
            computer_base_url: None,
            computer_control_token: None,
            push_relay_url_override: None,
            computer_name: None,
            computer_viewer_port_base: None,
            inference_probe_url: None,
            pi_bridge_socket_path: PathBuf::from(DEFAULT_PI_BRIDGE_SOCKET),
            pi_bridge_idle_timeout_secs: DEFAULT_PI_BRIDGE_IDLE_TIMEOUT_SECS,
            workspace_root,
            asset_root,
            plugin_state_root,
            plugin_media_root,
            voice_models_dir,
            voice_runtime_dir,
            voice_local_idle_timeout_secs: DEFAULT_VOICE_LOCAL_IDLE_TIMEOUT_SECS,
            web_root: None,
            location_enabled: true,
            recommended_client_version: release_version.clone(),
            release_version,
            api_protocol_version: "0".to_owned(),
            minimum_client_version,
            maximum_client_version_exclusive,
            default_update_channel: "stable".to_owned(),
            update_state_dir,
            enterprise_policy_state: SpacePolicyState::Active,
            extra_mandatory_client_capabilities: Vec::new(),
            cookie_secure: false,
        }
    }

    pub fn is_enterprise(&self) -> bool {
        self.space_env.space_type == SpaceType::Enterprise
    }

    /// Canonical space identifier for token usage and governance records:
    /// - Enterprise: configured `enterprise_id` (falling back to `"enterprise"`).
    /// - Personal: optional `BOTSEAT_SPACE_ID` override (falling back to `"personal"`).
    pub fn effective_space_id(&self) -> String {
        if self.is_enterprise() {
            self.space_env
                .enterprise_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "enterprise".to_owned())
        } else {
            env_non_empty("BOTSEAT_SPACE_ID").unwrap_or_else(|| "personal".to_owned())
        }
    }

    pub fn effective_auth_mode(&self) -> AuthMode {
        if self.is_enterprise() {
            AuthMode::Required
        } else {
            self.space_env.auth_mode
        }
    }

    pub fn instance_capabilities(&self) -> Vec<String> {
        if self.is_enterprise() {
            let mut caps: Vec<String> = MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES
                .iter()
                .chain(MANDATORY_ENTERPRISE_COLLAB_CAPABILITIES.iter())
                .chain(EXECUTION_ENVIRONMENT_CAPABILITIES.iter())
                .map(|s| (*s).to_owned())
                .collect();
            caps.sort();
            caps.dedup();
            caps
        } else {
            Vec::new()
        }
    }

    pub fn effective_policy_state(&self) -> SpacePolicyState {
        if self.is_enterprise()
            && (self.space_env.hub_url.is_none() || self.space_env.enterprise_id.is_none())
        {
            SpacePolicyState::PausedUnverified
        } else {
            self.enterprise_policy_state
        }
    }

    pub fn plugin_hub_config(&self) -> EnterprisePluginHubConfig {
        EnterprisePluginHubConfig {
            is_enterprise: self.is_enterprise(),
            hub_url: self.space_env.hub_url.clone(),
            enterprise_id: self.space_env.enterprise_id.clone(),
            hub_instance_token: self.space_env.hub_instance_token.clone(),
            policy_ttl_ms: self.enterprise_plugin_policy_ttl_ms,
        }
    }
}

/// Compute the default client compatibility window `[X.Y.0-0, X.(Y+1).0-0)` for a release.
///
/// Prereleases of a minor line sort below `X.Y.0` (`0.1.0-beta.1 < 0.1.0`), so the lower bound
/// must be `X.Y.0-0` to avoid rejecting clients running prereleases of the same minor line.
pub fn default_compatibility_window(release_version: &str) -> (String, String) {
    let cleaned = release_version.trim().trim_start_matches(['v', 'V']);
    if let Ok(parsed) = semver::Version::parse(cleaned) {
        (
            format!("{}.{}.0-0", parsed.major, parsed.minor),
            format!("{}.{}.0-0", parsed.major, parsed.minor + 1),
        )
    } else {
        (release_version.to_owned(), release_version.to_owned())
    }
}

/// Load a persisted random 32-byte auth secret from `<asset_root>/.botseat_auth_secret`
/// or generate a fresh CSPRNG secret (persisted with `0600` when the directory is writable).
fn load_or_generate_auth_secret(asset_root: &std::path::Path) -> Vec<u8> {
    use ring::rand::{SecureRandom, SystemRandom};

    let secret_file = asset_root.join(".botseat_auth_secret");
    if let Ok(raw) = std::fs::read_to_string(&secret_file) {
        let trimmed = raw.trim();
        if trimmed.len() >= 32 {
            return trimmed.as_bytes().to_vec();
        }
    }

    let mut random_bytes = [0u8; 32];
    let _ = SystemRandom::new().fill(&mut random_bytes);
    let encoded = hex::encode(random_bytes);

    if std::fs::create_dir_all(asset_root).is_ok() {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&secret_file)
            {
                let _ = file.write_all(encoded.as_bytes());
            } else if let Ok(existing) = std::fs::read_to_string(&secret_file)
                && existing.trim().len() >= 32
            {
                return existing.trim().as_bytes().to_vec();
            }
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::write(&secret_file, encoded.as_bytes());
        }
    }

    encoded.into_bytes()
}
