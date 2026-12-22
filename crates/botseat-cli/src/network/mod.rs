//! Remote access networking: Tailscale private HTTPS Serve orchestration (NO Funnel)
//! and public readiness probes (DNS, TLS certificate, HTTP health).

pub mod readiness;
pub mod tailscale;
