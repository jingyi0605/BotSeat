//! Display settings fetcher & 30-second cache preserving last valid dimensions on
//! transient Server outages (`FP-052`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use botseat_core::network_policy::ComputerDisplayConfig;

const DISPLAY_CACHE_TTL: Duration = Duration::from_secs(30);

struct CachedDisplay {
    fetched_at: Instant,
    config: ComputerDisplayConfig,
}

pub struct DisplaySettingsCache {
    server_url: Option<String>,
    control_token: Option<String>,
    computer_id: Option<String>,
    http: reqwest::Client,
    cached: Mutex<CachedDisplay>,
}

impl DisplaySettingsCache {
    pub fn new(
        server_url: Option<String>,
        control_token: Option<String>,
        computer_id: Option<String>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            server_url,
            control_token,
            computer_id,
            http,
            cached: Mutex::new(CachedDisplay {
                fetched_at: Instant::now() - DISPLAY_CACHE_TTL,
                config: ComputerDisplayConfig::default(),
            }),
        }
    }

    /// Return cached display resolution (`640..=7680` x `480..=4320`, default `1280x800`),
    /// refreshing at most every 30s and retaining the last known good value on errors.
    pub async fn get(&self) -> ComputerDisplayConfig {
        {
            let guard = self.cached.lock().expect("display cache poisoned");
            if guard.fetched_at.elapsed() < DISPLAY_CACHE_TTL {
                return guard.config;
            }
        }

        if let Some(base) = &self.server_url {
            let mut url = format!(
                "{}/api/v0/internal/computer-display",
                base.trim_end_matches('/')
            );
            if let Some(cid) = &self.computer_id {
                url.push_str(&format!("?computerId={cid}"));
            }
            let mut req = self.http.get(&url);
            if let Some(tok) = &self.control_token {
                req = req.bearer_auth(tok);
            }
            if let Ok(resp) = req.send().await
                && resp.status().is_success()
                && let Ok(parsed) = resp.json::<ComputerDisplayConfig>().await
                && parsed.validate().is_ok()
            {
                let mut guard = self.cached.lock().expect("display cache poisoned");
                guard.config = parsed;
                guard.fetched_at = Instant::now();
                return parsed;
            }
        }

        let mut guard = self.cached.lock().expect("display cache poisoned");
        guard.fetched_at = Instant::now();
        guard.config
    }

    /// Manually update the cached resolution (e.g., from local config or tests).
    pub fn set_local(&self, cfg: ComputerDisplayConfig) -> Result<(), botseat_core::CoreError> {
        cfg.validate()?;
        let mut guard = self.cached.lock().expect("display cache poisoned");
        guard.config = cfg;
        guard.fetched_at = Instant::now();
        Ok(())
    }
}
