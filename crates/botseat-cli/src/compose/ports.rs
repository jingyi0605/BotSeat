//! Host port conflict detection, viewer port range overlap guard (`6200..=6299`),
//! and foreign service detection.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};

use crate::errors::{CliError, CliResult, DeployErrorCode};

pub const DEFAULT_VIEWER_PORT_START: u16 = 6200;
pub const DEFAULT_VIEWER_PORT_END: u16 = 6299;

/// Validate that `api_port` is non-zero and does not overlap with screen viewer port range.
pub fn validate_api_port(api_port: u16, viewer_start: u16, viewer_end: u16) -> CliResult<()> {
    if api_port == 0 {
        return Err(CliError::invalid_input("API port must be in 1..65535").with_field("apiPort"));
    }
    if api_port >= viewer_start && api_port <= viewer_end {
        return Err(CliError::new(
            DeployErrorCode::PortInUse,
            format!(
                "API port {api_port} overlaps screen-viewer port range {viewer_start}-{viewer_end}."
            ),
        )
        .with_field("apiPort")
        .with_action(
            "free-port",
            Some(format!(
                "Choose an API port outside the screen-viewer port range ({viewer_start}-{viewer_end})."
            )),
        ));
    }
    Ok(())
}

/// Check if a local TCP port can be bound on `bind_host` (defaults to `127.0.0.1`).
pub fn is_port_free(bind_host: &str, port: u16) -> bool {
    let ip: IpAddr = bind_host
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    TcpListener::bind(SocketAddr::new(ip, port)).is_ok()
}

/// Ensure the API port is available before starting a dual-container stack (`docker` sandbox),
/// checking both the screen-viewer port range and local TCP bind availability.
pub fn ensure_api_port_available(
    bind_host: &str,
    api_port: u16,
    viewer_start: u16,
    viewer_end: u16,
) -> CliResult<()> {
    validate_api_port(api_port, viewer_start, viewer_end)?;
    ensure_worker_only_port_available(bind_host, api_port)
}

/// Ensure the API port is valid and free on `bind_host` without checking the local `computer`
/// screen-viewer port range (used by non-Docker BYO sandbox modes).
pub fn ensure_worker_only_port_available(bind_host: &str, api_port: u16) -> CliResult<()> {
    if api_port == 0 {
        return Err(CliError::invalid_input("API port must be in 1..65535").with_field("apiPort"));
    }
    if !is_port_free(bind_host, api_port) {
        return Err(CliError::new(
            DeployErrorCode::PortInUse,
            format!("Port {api_port} on {bind_host} is already in use by another process."),
        )
        .with_field("apiPort")
        .with_action(
            "free-port",
            Some(format!(
                "Free port {api_port} or choose another API port with --api-port."
            )),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_viewer_range_overlap_and_occupied_port() {
        let err = validate_api_port(6250, 6200, 6299).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::PortInUse);
        assert_eq!(err.exit_code(), 2);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let occupied = listener.local_addr().unwrap().port();
        let err2 = ensure_api_port_available("127.0.0.1", occupied, 6200, 6299).unwrap_err();
        assert_eq!(err2.code, DeployErrorCode::PortInUse);
    }
}
