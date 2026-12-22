//! Browser network `egress` (`ipwho.is` + secondary reachability, 8s timeout, 2m cache) and
//! `quality` (`speed.cloudflare.com`, 3 latency probes + 1 MiB down / 256 KiB up, 22s timeout, 1m cache)
//! probes (`FP-054`).

use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const EGRESS_TIMEOUT: Duration = Duration::from_secs(8);
const EGRESS_CACHE_TTL: Duration = Duration::from_secs(120);
const QUALITY_TIMEOUT: Duration = Duration::from_secs(22);
const QUALITY_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressProbeResult {
    pub ip: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub isp: Option<String>,
    pub secondary_reachable: bool,
    pub latency_ms: u64,
    pub checked_at: DateTime<Utc>,
    pub cached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityProbeResult {
    pub latencies_ms: Vec<u64>,
    pub median_latency_ms: u64,
    pub download_mbps: f64,
    pub upload_mbps: f64,
    pub checked_at: DateTime<Utc>,
    pub cached: bool,
}

pub struct NetworkProbeRunner {
    egress_url: String,
    secondary_url: String,
    quality_down_url: String,
    quality_up_url: String,
    socks5_proxy: Mutex<Option<SocketAddr>>,
    egress_cache: Mutex<Option<(Instant, EgressProbeResult)>>,
    quality_cache: Mutex<Option<(Instant, QualityProbeResult)>>,
}

impl Default for NetworkProbeRunner {
    fn default() -> Self {
        Self {
            egress_url: "https://ipwho.is/".to_owned(),
            secondary_url: "https://www.cloudflare.com/cdn-cgi/trace".to_owned(),
            quality_down_url: "https://speed.cloudflare.com/__down?bytes=1048576".to_owned(),
            quality_up_url: "https://speed.cloudflare.com/__up".to_owned(),
            socks5_proxy: Mutex::new(None),
            egress_cache: Mutex::new(None),
            quality_cache: Mutex::new(None),
        }
    }
}

impl NetworkProbeRunner {
    pub fn with_endpoints(
        egress_url: String,
        secondary_url: String,
        quality_down_url: String,
        quality_up_url: String,
    ) -> Self {
        Self {
            egress_url,
            secondary_url,
            quality_down_url,
            quality_up_url,
            socks5_proxy: Mutex::new(None),
            egress_cache: Mutex::new(None),
            quality_cache: Mutex::new(None),
        }
    }

    /// Route `egress` and `quality` HTTP probes through the active local SOCKS5 tunnel proxy
    /// (e.g., `127.0.0.1:18791`) so measurements reflect the real active browser egress path.
    pub fn set_socks5_proxy(&self, addr: Option<SocketAddr>) {
        *self.socks5_proxy.lock().expect("socks5_proxy") = addr;
        *self.egress_cache.lock().expect("egress cache") = None;
        *self.quality_cache.lock().expect("quality cache") = None;
    }

    fn build_http_client(&self, timeout: Duration) -> Result<reqwest::Client, String> {
        let mut builder = reqwest::Client::builder().timeout(timeout);
        if let Some(addr) = *self.socks5_proxy.lock().expect("socks5_proxy") {
            let proxy = reqwest::Proxy::all(format!("socks5h://{addr}"))
                .map_err(|e| format!("Invalid SOCKS5 proxy address '{addr}': {e}"))?;
            builder = builder.proxy(proxy);
        }
        builder.build().map_err(|e| e.to_string())
    }

    pub async fn probe_egress(&self, force_refresh: bool) -> Result<EgressProbeResult, String> {
        if !force_refresh
            && let Some((ts, res)) = self.egress_cache.lock().expect("egress cache").as_ref()
            && ts.elapsed() < EGRESS_CACHE_TTL
        {
            let mut copy = res.clone();
            copy.cached = true;
            return Ok(copy);
        }

        let client = self.build_http_client(EGRESS_TIMEOUT)?;
        let start = Instant::now();
        let resp = client
            .get(&self.egress_url)
            .send()
            .await
            .map_err(|e| format!("Egress probe failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Egress probe returned HTTP {}", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let latency_ms = start.elapsed().as_millis() as u64;

        let secondary_reachable = client
            .get(&self.secondary_url)
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());

        let result = EgressProbeResult {
            ip: body.get("ip").and_then(|v| v.as_str()).map(str::to_owned),
            country: body
                .get("country")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            city: body.get("city").and_then(|v| v.as_str()).map(str::to_owned),
            isp: body
                .get("connection")
                .and_then(|c| c.get("isp"))
                .and_then(|v| v.as_str())
                .or_else(|| body.get("isp").and_then(|v| v.as_str()))
                .map(str::to_owned),
            secondary_reachable,
            latency_ms,
            checked_at: Utc::now(),
            cached: false,
        };

        *self.egress_cache.lock().expect("egress cache") = Some((Instant::now(), result.clone()));
        Ok(result)
    }

    pub async fn probe_quality(&self, force_refresh: bool) -> Result<QualityProbeResult, String> {
        if !force_refresh
            && let Some((ts, res)) = self.quality_cache.lock().expect("quality cache").as_ref()
            && ts.elapsed() < QUALITY_CACHE_TTL
        {
            let mut copy = res.clone();
            copy.cached = true;
            return Ok(copy);
        }

        let client = self.build_http_client(QUALITY_TIMEOUT)?;

        // 3 latency probes
        let mut latencies = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            let resp = client
                .get(&self.secondary_url)
                .send()
                .await
                .map_err(|e| format!("Latency probe failed: {e}"))?;
            let _ = resp.bytes().await;
            latencies.push(t0.elapsed().as_millis() as u64);
        }
        let mut sorted_lat = latencies.clone();
        sorted_lat.sort_unstable();
        let median_latency_ms = sorted_lat[1];

        // 1 MiB download probe
        let t_down = Instant::now();
        let down_resp = client
            .get(&self.quality_down_url)
            .send()
            .await
            .map_err(|e| format!("Download probe failed: {e}"))?;
        let down_bytes = down_resp.bytes().await.map_err(|e| e.to_string())?;
        let down_secs = t_down.elapsed().as_secs_f64().max(0.001);
        let download_mbps = ((down_bytes.len() as f64) * 8.0 / 1_000_000.0) / down_secs;

        // 256 KiB upload probe
        let payload = vec![0x5Au8; 256 * 1024];
        let t_up = Instant::now();
        let up_resp = client
            .post(&self.quality_up_url)
            .body(payload.clone())
            .send()
            .await
            .map_err(|e| format!("Upload probe failed: {e}"))?;
        let _ = up_resp.bytes().await;
        let up_secs = t_up.elapsed().as_secs_f64().max(0.001);
        let upload_mbps = ((payload.len() as f64) * 8.0 / 1_000_000.0) / up_secs;

        let result = QualityProbeResult {
            latencies_ms: latencies,
            median_latency_ms,
            download_mbps: (download_mbps * 100.0).round() / 100.0,
            upload_mbps: (upload_mbps * 100.0).round() / 100.0,
            checked_at: Utc::now(),
            cached: false,
        };

        *self.quality_cache.lock().expect("quality cache") = Some((Instant::now(), result.clone()));
        Ok(result)
    }
}
