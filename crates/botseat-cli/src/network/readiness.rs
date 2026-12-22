//! Public remote-access readiness probe: DNS resolution, TLS handshake/certificate check
//! (via `tokio-rustls` + `webpki-roots`), and `/api/v0/health` HTTP check.

use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicReadinessReport {
    pub url: String,
    pub dns_ok: bool,
    pub tls_ok: bool,
    pub health_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Probe a public/Tailscale HTTPS endpoint for DNS, TLS certificate validity, and `/api/v0/health`.
pub async fn probe_public_readiness(public_url: &str, timeout: Duration) -> PublicReadinessReport {
    let parsed = match url::Url::parse(public_url) {
        Ok(u) => u,
        Err(e) => {
            return PublicReadinessReport {
                url: public_url.to_owned(),
                dns_ok: false,
                tls_ok: false,
                health_ok: false,
                error: Some(format!("Invalid public URL: {e}")),
            };
        }
    };
    let host = parsed.host_str().unwrap_or_default().to_owned();
    let port = parsed.port_or_known_default().unwrap_or(443);

    // 1. DNS lookup.
    let dns_ok = tokio::time::timeout(timeout, tokio::net::lookup_host((host.as_str(), port)))
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|mut addrs| addrs.next().is_some());
    if !dns_ok {
        return PublicReadinessReport {
            url: public_url.to_owned(),
            dns_ok: false,
            tls_ok: false,
            health_ok: false,
            error: Some(format!("DNS resolution failed for `{host}`")),
        };
    }

    // 2. TLS check when https://.
    let tls_ok = if parsed.scheme() == "https" {
        probe_tls(&host, port, timeout).await.is_ok()
    } else {
        true
    };
    if !tls_ok {
        return PublicReadinessReport {
            url: public_url.to_owned(),
            dns_ok: true,
            tls_ok: false,
            health_ok: false,
            error: Some(format!(
                "TLS certificate verification failed for `{host}:{port}`"
            )),
        };
    }

    // 3. HTTP `/api/v0/health`.
    let health_url = format!("{}/api/v0/health", public_url.trim_end_matches('/'));
    let health_ok = match Client::builder().timeout(timeout).build() {
        Ok(client) => match client.get(&health_url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        },
        Err(_) => false,
    };

    PublicReadinessReport {
        url: public_url.to_owned(),
        dns_ok,
        tls_ok,
        health_ok,
        error: if health_ok {
            None
        } else {
            Some(format!("Health endpoint `{health_url}` did not return 2xx"))
        },
    }
}

#[allow(deprecated)]
async fn probe_tls(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_root_certificates(root_store)
    .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let tcp = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| "TCP connect timeout".to_owned())?
        .map_err(|e| e.to_string())?;
    let server_name = ServerName::try_from(host.to_owned()).map_err(|e| e.to_string())?;
    tokio::time::timeout(timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| "TLS handshake timeout".to_owned())?
        .map_err(|e| e.to_string())?;
    Ok(())
}
