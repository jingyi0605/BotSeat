//! Server configuration resolved from environment variables (supporting `BOTSEAT_*`
//! and legacy `OUTCOMEGO_*` fallbacks).

use std::path::PathBuf;

use botseat_core::{
    AuthMode, CoreError, DbMode, ResolvedSpaceEnv, ServerKind, SpaceEnvResolver, SpacePolicyState,
    SpaceType,
};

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
            Some("proxy") => Self::Proxy,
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
    pub access_mode: AccessMode,
    pub trusted_origins: Vec<String>,
    pub computer_base_url: Option<String>,
    pub computer_control_token: Option<String>,
    pub inference_probe_url: Option<String>,
    pub asset_root: PathBuf,
    pub web_root: Option<PathBuf>,
    pub location_enabled: bool,
    pub release_version: String,
    pub api_protocol_version: String,
    pub minimum_client_version: String,
    pub maximum_client_version_exclusive: String,
    pub recommended_client_version: String,
    pub default_update_channel: String,
    pub enterprise_policy_state: SpacePolicyState,
    pub extra_mandatory_client_capabilities: Vec<String>,
    pub cookie_secure: bool,
}

impl ServerConfig {
    /// Load configuration from process environment variables.
    pub fn from_env() -> Result<Self, CoreError> {
        let space_env = SpaceEnvResolver::resolve(|k| std::env::var(k).ok())?;
        let env_or_legacy = |primary: &str, legacy: &str| -> Option<String> {
            std::env::var(primary)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var(legacy).ok().filter(|s| !s.trim().is_empty()))
        };

        let host = std::env::var("BOTSEAT_SERVER_HOST")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_owned());
        let port = std::env::var("BOTSEAT_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8787);

        let asset_root = std::env::var("BOTSEAT_ASSET_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data/assets"));

        let auth_secret = match env_or_legacy("BOTSEAT_AUTH_SECRET", "OUTCOMEGO_AUTH_SECRET") {
            Some(s) => s.into_bytes(),
            None => load_or_generate_auth_secret(&asset_root),
        };

        let control_token = env_or_legacy("BOTSEAT_CONTROL_TOKEN", "OUTCOMEGO_CONTROL_TOKEN");

        let hub_public_key_pem =
            env_or_legacy("BOTSEAT_HUB_PUBLIC_KEY_PEM", "OUTCOMEGO_HUB_PUBLIC_KEY_PEM");

        let access_mode = AccessMode::parse(
            env_or_legacy("BOTSEAT_ACCESS_MODE", "OUTCOMEGO_ACCESS_MODE").as_deref(),
        );

        let trusted_origins = env_or_legacy("BOTSEAT_TRUSTED_ORIGINS", "OUTCOMEGO_TRUSTED_ORIGINS")
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|o| !o.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let computer_base_url = env_or_legacy("BOTSEAT_COMPUTER_URL", "OUTCOMEGO_COMPUTER_URL");
        let computer_control_token = env_or_legacy(
            "BOTSEAT_COMPUTER_CONTROL_TOKEN",
            "OUTCOMEGO_COMPUTER_CONTROL_TOKEN",
        );
        let inference_probe_url = env_or_legacy(
            "BOTSEAT_INFERENCE_PROBE_URL",
            "OUTCOMEGO_INFERENCE_PROBE_URL",
        );

        let web_root = std::env::var("BOTSEAT_WEB_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);

        let location_enabled = std::env::var("BOTSEAT_LOCATION_ENABLED")
            .ok()
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);

        let release_version = std::env::var("BOTSEAT_RELEASE_VERSION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let default_update_channel = std::env::var("BOTSEAT_UPDATE_CHANNEL")
            .ok()
            .filter(|s| matches!(s.as_str(), "stable" | "beta"))
            .unwrap_or_else(|| "stable".to_owned());

        let cookie_secure = std::env::var("BOTSEAT_COOKIE_SECURE")
            .ok()
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);

        Ok(Self {
            host,
            port,
            space_env,
            auth_secret,
            control_token,
            hub_public_key_pem,
            access_mode,
            trusted_origins,
            computer_base_url,
            computer_control_token,
            inference_probe_url,
            asset_root,
            web_root,
            location_enabled,
            release_version,
            api_protocol_version: "0".to_owned(),
            minimum_client_version: "0.1.0".to_owned(),
            maximum_client_version_exclusive: "2.0.0".to_owned(),
            recommended_client_version: env!("CARGO_PKG_VERSION").to_owned(),
            default_update_channel,
            enterprise_policy_state: SpacePolicyState::Active,
            extra_mandatory_client_capabilities: Vec::new(),
            cookie_secure,
        })
    }

    /// Build a deterministic configuration for unit/integration tests.
    pub fn for_tests(asset_root: PathBuf) -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 0,
            space_env: ResolvedSpaceEnv {
                server_kind: ServerKind::Personal,
                space_type: SpaceType::Personal,
                db_mode: DbMode::External,
                database_url: None,
                auth_mode: AuthMode::Required,
                enterprise_id: None,
                enterprise_name: None,
                hub_url: None,
                hub_instance_token: None,
                has_enterprise_signal: false,
            },
            auth_secret: b"test-auth-secret-32-bytes-minimum!!".to_vec(),
            control_token: Some("test-control-token-secret".to_owned()),
            hub_public_key_pem: None,
            access_mode: AccessMode::Direct,
            trusted_origins: Vec::new(),
            computer_base_url: None,
            computer_control_token: None,
            inference_probe_url: None,
            asset_root,
            web_root: None,
            location_enabled: true,
            release_version: "0.1.0".to_owned(),
            api_protocol_version: "0".to_owned(),
            minimum_client_version: "0.1.0".to_owned(),
            maximum_client_version_exclusive: "2.0.0".to_owned(),
            recommended_client_version: "0.1.0".to_owned(),
            default_update_channel: "stable".to_owned(),
            enterprise_policy_state: SpacePolicyState::Active,
            extra_mandatory_client_capabilities: Vec::new(),
            cookie_secure: false,
        }
    }

    pub fn is_enterprise(&self) -> bool {
        self.space_env.space_type == SpaceType::Enterprise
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
            vec![
                "enterprise_bot_handover_v1".to_owned(),
                "multi_computer_routing_v1".to_owned(),
                "enterprise_model_governance_v1".to_owned(),
            ]
        } else {
            Vec::new()
        }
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
