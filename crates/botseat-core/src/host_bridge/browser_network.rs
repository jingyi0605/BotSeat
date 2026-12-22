//! Zero-IO `botseat-browser-network.v1` 12-byte big-endian binary mux protocol,
//! Public-Only host/IP/IPv6-transition/mixed-DNS policy, Happy Eyeballs ordering,
//! and `sourceOrder` normalization (`FP-092`).

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const NETWORK_PROTOCOL: &str = "botseat-browser-network.v1";
pub const FRAME_HEADER_LEN: usize = 12;
pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_CONTROL_BYTES: usize = 4_096;
pub const MAX_DATA_BYTES: usize = 65_536;
pub const MAX_STREAMS: usize = 64;
pub const DEFAULT_STREAM_WINDOW: u32 = 128 * 1024;
pub const MAX_STREAM_WINDOW: u32 = 256 * 1024;
pub const MAX_QUEUE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SOURCE_ORDER_LEN: usize = 17;
pub const MAX_CONTROL_MSGS_PER_SEC: u32 = 32;
pub const MAX_PROVIDERS: usize = 16;

pub const LEASE_MS: u64 = 6_000;
pub const RENEW_MS: u64 = 2_000;
pub const FAILBACK_MS: u64 = 30_000;
pub const RECONNECT_MAX_MS: u64 = 4_000;
pub const DNS_TIMEOUT_MS: u64 = 5_000;
pub const TCP_DIAL_TIMEOUT_MS: u64 = 3_000;
pub const HAPPY_EYEBALLS_DELAY_MS: u64 = 250;
pub const TOTAL_DIAL_TIMEOUT_MS: u64 = 15_000;
pub const MAX_DIAL_ADDRESSES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(u8)]
pub enum MuxFrameType {
    Control = 0,
    Open = 1,
    Ready = 2,
    Error = 3,
    Data = 4,
    Window = 5,
    Fin = 6,
    Reset = 7,
}

impl MuxFrameType {
    pub fn from_u8(v: u8) -> Result<Self, CoreError> {
        match v {
            0 => Ok(Self::Control),
            1 => Ok(Self::Open),
            2 => Ok(Self::Ready),
            3 => Ok(Self::Error),
            4 => Ok(Self::Data),
            5 => Ok(Self::Window),
            6 => Ok(Self::Fin),
            7 => Ok(Self::Reset),
            other => Err(CoreError::validation(
                "invalid_mux_frame_type",
                format!("Unsupported mux frame type {other}"),
            )),
        }
    }
}

/// 12-byte big-endian binary mux frame for `botseat-browser-network.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxFrame {
    pub frame_type: MuxFrameType,
    pub stream_id: u32,
    pub payload: Vec<u8>,
}

impl MuxFrame {
    pub fn control_json(msg: &ControlMessage) -> Result<Self, CoreError> {
        let payload = serde_json::to_vec(msg).map_err(|e| {
            CoreError::validation("invalid_control_frame", format!("Serialize error: {e}"))
        })?;
        let frame = Self {
            frame_type: MuxFrameType::Control,
            stream_id: 0,
            payload,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn open(stream_id: u32, target: &OpenTarget) -> Result<Self, CoreError> {
        target.validate()?;
        let payload = serde_json::to_vec(target).map_err(|e| {
            CoreError::validation("invalid_open_frame", format!("Serialize error: {e}"))
        })?;
        let frame = Self {
            frame_type: MuxFrameType::Open,
            stream_id,
            payload,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn ready(stream_id: u32) -> Result<Self, CoreError> {
        let frame = Self {
            frame_type: MuxFrameType::Ready,
            stream_id,
            payload: Vec::new(),
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn stream_error(stream_id: u32, code: impl Into<String>) -> Result<Self, CoreError> {
        let payload = serde_json::to_vec(&StreamErrorPayload { code: code.into() })
            .map_err(|e| CoreError::validation("invalid_error_frame", e.to_string()))?;
        let frame = Self {
            frame_type: MuxFrameType::Error,
            stream_id,
            payload,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn data(stream_id: u32, payload: Vec<u8>) -> Result<Self, CoreError> {
        let frame = Self {
            frame_type: MuxFrameType::Data,
            stream_id,
            payload,
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn window(stream_id: u32, increment: u32) -> Result<Self, CoreError> {
        let frame = Self {
            frame_type: MuxFrameType::Window,
            stream_id,
            payload: increment.to_be_bytes().to_vec(),
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn fin(stream_id: u32) -> Result<Self, CoreError> {
        let frame = Self {
            frame_type: MuxFrameType::Fin,
            stream_id,
            payload: Vec::new(),
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn reset(stream_id: u32) -> Result<Self, CoreError> {
        let frame = Self {
            frame_type: MuxFrameType::Reset,
            stream_id,
            payload: Vec::new(),
        };
        frame.validate()?;
        Ok(frame)
    }

    /// Validate protocol invariants (`docs/host-bridge-and-screen-protocol.md` §3.1).
    pub fn validate(&self) -> Result<(), CoreError> {
        match self.frame_type {
            MuxFrameType::Control => {
                if self.stream_id != 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Control frame must have stream_id = 0",
                    ));
                }
                if self.payload.len() > MAX_CONTROL_BYTES {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        format!("Control frame payload exceeds {MAX_CONTROL_BYTES} bytes"),
                    ));
                }
            }
            MuxFrameType::Open => {
                if self.stream_id == 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Open frame must have stream_id > 0",
                    ));
                }
                if self.payload.len() > MAX_CONTROL_BYTES {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Open frame payload too large",
                    ));
                }
            }
            MuxFrameType::Ready => {
                if self.stream_id == 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Ready frame must have stream_id > 0",
                    ));
                }
            }
            MuxFrameType::Error => {
                if self.stream_id == 0 || self.payload.len() > MAX_CONTROL_BYTES {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Error frame must have stream_id > 0 and bounded payload",
                    ));
                }
            }
            MuxFrameType::Data => {
                if self.stream_id == 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Data frame must have stream_id > 0",
                    ));
                }
                if self.payload.len() > MAX_DATA_BYTES {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        format!("Data frame payload exceeds {MAX_DATA_BYTES} bytes"),
                    ));
                }
            }
            MuxFrameType::Window => {
                if self.stream_id == 0 || self.payload.len() != 4 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Window frame must have stream_id > 0 and exact 4-byte payload",
                    ));
                }
                let inc = u32::from_be_bytes([
                    self.payload[0],
                    self.payload[1],
                    self.payload[2],
                    self.payload[3],
                ]);
                if inc == 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Window increment must be greater than zero",
                    ));
                }
            }
            MuxFrameType::Fin => {
                if self.stream_id == 0 || !self.payload.is_empty() {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Fin frame must have stream_id > 0 and empty payload",
                    ));
                }
            }
            MuxFrameType::Reset => {
                if self.stream_id == 0 {
                    return Err(CoreError::validation(
                        "invalid_mux_frame",
                        "Reset frame must have stream_id > 0",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, CoreError> {
        self.validate()?;
        let payload_len = u32::try_from(self.payload.len()).map_err(|_| {
            CoreError::validation("invalid_mux_frame", "Frame payload length overflow")
        })?;
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN + self.payload.len());
        out.push(PROTOCOL_VERSION);
        out.push(self.frame_type as u8);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&self.stream_id.to_be_bytes());
        out.extend_from_slice(&payload_len.to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn decode(raw: &[u8]) -> Result<Self, CoreError> {
        if raw.len() < FRAME_HEADER_LEN {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Mux frame shorter than 12-byte header",
            ));
        }
        let version = raw[0];
        if version != PROTOCOL_VERSION {
            return Err(CoreError::validation(
                "invalid_mux_version",
                format!("Unsupported mux version {version}; expected {PROTOCOL_VERSION}"),
            ));
        }
        let frame_type = MuxFrameType::from_u8(raw[1])?;
        if raw[2] != 0 || raw[3] != 0 {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Reserved header bytes must be zero",
            ));
        }
        let stream_id = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let payload_len = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
        if raw.len() != FRAME_HEADER_LEN + payload_len {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                format!(
                    "Payload length mismatch: header declares {payload_len} bytes, actual {}",
                    raw.len() - FRAME_HEADER_LEN
                ),
            ));
        }
        let frame = Self {
            frame_type,
            stream_id,
            payload: raw[FRAME_HEADER_LEN..].to_vec(),
        };
        frame.validate()?;
        Ok(frame)
    }

    pub fn parse_control(&self) -> Result<ControlMessage, CoreError> {
        if self.frame_type != MuxFrameType::Control {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Expected Control frame",
            ));
        }
        serde_json::from_slice(&self.payload).map_err(|e| {
            CoreError::validation("invalid_control_frame", format!("Invalid JSON: {e}"))
        })
    }

    pub fn parse_open(&self) -> Result<OpenTarget, CoreError> {
        if self.frame_type != MuxFrameType::Open {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Expected Open frame",
            ));
        }
        let target: OpenTarget = serde_json::from_slice(&self.payload).map_err(|e| {
            CoreError::validation("invalid_open_frame", format!("Invalid Open JSON: {e}"))
        })?;
        target.validate()?;
        Ok(target)
    }

    pub fn parse_window_increment(&self) -> Result<u32, CoreError> {
        if self.frame_type != MuxFrameType::Window || self.payload.len() != 4 {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Expected valid Window frame",
            ));
        }
        Ok(u32::from_be_bytes([
            self.payload[0],
            self.payload[1],
            self.payload[2],
            self.payload[3],
        ]))
    }

    pub fn parse_error(&self) -> Result<StreamErrorPayload, CoreError> {
        if self.frame_type != MuxFrameType::Error {
            return Err(CoreError::validation(
                "invalid_mux_frame",
                "Expected Error frame",
            ));
        }
        serde_json::from_slice(&self.payload)
            .map_err(|e| CoreError::validation("invalid_error_frame", e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlMessage {
    #[serde(rename_all = "camelCase")]
    Lease {
        sequence: u64,
        nonce: String,
        deployment_id: String,
        max_window: u32,
    },
    #[serde(rename_all = "camelCase")]
    Route {
        sequence: u64,
        deployment_id: String,
        mode: String,
        machine_id: Option<String>,
        revision: i64,
        source_order: Vec<String>,
        epoch: String,
        stream_window: u32,
        available: bool,
    },
    #[serde(rename_all = "camelCase")]
    Applied { sequence: u64, epoch: String },
    #[serde(rename_all = "camelCase")]
    Invalidate { sequence: u64 },
}

impl ControlMessage {
    pub fn sequence(&self) -> u64 {
        match self {
            Self::Lease { sequence, .. }
            | Self::Route { sequence, .. }
            | Self::Applied { sequence, .. }
            | Self::Invalidate { sequence } => *sequence,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenTarget {
    pub host: String,
    pub port: u16,
    pub epoch: String,
}

impl OpenTarget {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.host.is_empty() || self.host.len() > 253 {
            return Err(CoreError::validation(
                "destination_blocked",
                "Target host must be 1..=253 bytes",
            ));
        }
        if self.port == 0 {
            return Err(CoreError::validation(
                "destination_blocked",
                "Target port must be in 1..=65535",
            ));
        }
        if self.epoch.is_empty() || self.epoch.len() > 100 {
            return Err(CoreError::validation(
                "network_epoch_stale",
                "Target epoch must be 1..=100 bytes",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StreamErrorPayload {
    pub code: String,
}

/// Canonicalize and validate a destination hostname or IP literal under strict Public-Only policy.
pub fn canonicalize_public_host(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(CoreError::forbidden(
            "destination_blocked",
            "Target host is empty or exceeds 253 bytes",
        ));
    }
    if trimmed.bytes().any(|b| {
        b.is_ascii_control()
            || b.is_ascii_whitespace()
            || matches!(b, b'/' | b'@' | b'?' | b'#' | b'%' | b'\\')
    }) {
        return Err(CoreError::forbidden(
            "destination_blocked",
            "Target host contains forbidden URL, control, or zone characters",
        ));
    }

    // Strip optional brackets around IPv6 literals
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);

    // Literal IP check
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if !is_public_unicast_ip(ip) {
            return Err(CoreError::forbidden(
                "destination_blocked",
                format!("Non-public literal IP '{ip}' is blocked by Public-Only policy"),
            ));
        }
        return Ok(ip.to_string());
    }

    let lower = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return Err(CoreError::forbidden(
            "destination_blocked",
            "Target host must not be root dot only",
        ));
    }
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".localdomain")
        || lower.ends_with(".internal")
    {
        return Err(CoreError::forbidden(
            "destination_blocked",
            format!("Local/internal domain '{lower}' is blocked"),
        ));
    }

    // Reject obfuscated integer, hex, or octal IPv4 literals (e.g., 2130706433, 0x7f000001, 0177.0.0.1)
    if is_obfuscated_numeric_host(&lower) {
        return Err(CoreError::forbidden(
            "destination_blocked",
            "Obfuscated numeric/hex/octal IP literals are blocked",
        ));
    }

    for label in lower.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(CoreError::forbidden(
                "destination_blocked",
                format!("Invalid DNS label '{label}'"),
            ));
        }
    }

    Ok(lower)
}

fn is_obfuscated_numeric_host(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return false;
    }
    parts.iter().all(|p| {
        if p.is_empty() {
            return false;
        }
        if let Some(hex_part) = p.strip_prefix("0x") {
            !hex_part.is_empty() && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            p.bytes().all(|b| b.is_ascii_digit())
        }
    })
}

/// Strictly verify an IP address is a globally routable public unicast address.
///
/// Blocks loopback, private, link-local, CGNAT, multicast, broadcast, unspecified,
/// documentation/benchmark ranges, IPv4-mapped non-public, and all IPv6 transition prefixes
/// (`64:ff9b::/96`, `64:ff9b:1::/48`, `2001::/23`, `2002::/16`, `3fff::/20`, `2001:db8::/32`).
pub fn is_public_unicast_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_unicast_v4(v4),
        IpAddr::V6(v6) => is_public_unicast_v6(v6),
    }
}

fn is_public_unicast_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || v4.is_unspecified()
    {
        return false;
    }
    // 0.0.0.0/8 ("this network")
    if o[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 (CGNAT / RFC 6598 / Tailscale)
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 (Benchmarking)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 (Reserved / future use)
    if o[0] >= 240 {
        return false;
    }
    true
}

fn is_public_unicast_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_public_unicast_v4(v4);
    }
    if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
        return false;
    }
    let seg = v6.segments();
    // ::ffff:0:0/96 or ::/96 IPv4-compatible deprecated
    if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 {
        return false;
    }
    // ULA fc00::/7
    if (seg[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    // Link-local fe80::/10
    if (seg[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    // Site-local fec0::/10 (deprecated)
    if (seg[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    // NAT64 well-known 64:ff9b::/96 & local-use 64:ff9b:1::/48
    if seg[0] == 0x0064 && seg[1] == 0xff9b {
        if seg[2] == 0x0001 {
            return false;
        }
        if seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
            return false;
        }
    }
    // 2001::/23 (IETF protocol assignments including Teredo 2001::/32 and Benchmarking 2001:2::/48)
    if seg[0] == 0x2001 && (seg[1] & 0xfe00) == 0x0000 {
        return false;
    }
    // 2001:db8::/32 (Documentation)
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return false;
    }
    // 2002::/16 (6to4 transition)
    if seg[0] == 0x2002 {
        return false;
    }
    // 3fff::/20 (Documentation RFC 9637)
    if seg[0] == 0x3fff && (seg[1] & 0xf000) == 0x0000 {
        return false;
    }
    // Must be in global unicast 2000::/3
    (seg[0] & 0xe000) == 0x2000
}

/// Validate ALL DNS answers for a target host.
///
/// If empty -> `dns_failed`. If ANY single IP is non-public (mixed DNS) -> `destination_blocked`.
pub fn validate_public_dns_results(ips: &[IpAddr]) -> Result<Vec<IpAddr>, CoreError> {
    if ips.is_empty() {
        return Err(CoreError::unavailable(
            "dns_failed",
            "DNS resolution returned no addresses",
        ));
    }
    for ip in ips {
        if !is_public_unicast_ip(*ip) {
            return Err(CoreError::forbidden(
                "destination_blocked",
                format!("Mixed or private DNS answer '{ip}' blocked by Public-Only policy"),
            ));
        }
    }
    Ok(ips.to_vec())
}

/// Order resolved addresses for RFC 8305 Happy Eyeballs (alternating IPv6/IPv4, capped at `max_addrs`).
pub fn interleave_happy_eyeballs(ips: &[IpAddr], max_addrs: usize) -> Vec<IpAddr> {
    let mut v6 = Vec::new();
    let mut v4 = Vec::new();
    for &ip in ips {
        match ip {
            IpAddr::V6(_) if !v6.contains(&ip) => v6.push(ip),
            IpAddr::V4(_) if !v4.contains(&ip) => v4.push(ip),
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(max_addrs.min(v6.len() + v4.len()));
    let mut i6 = 0;
    let mut i4 = 0;
    while out.len() < max_addrs && (i6 < v6.len() || i4 < v4.len()) {
        if i6 < v6.len() {
            out.push(v6[i6]);
            i6 += 1;
        }
        if out.len() < max_addrs && i4 < v4.len() {
            out.push(v4[i4]);
            i4 += 1;
        }
    }
    out
}

/// Normalize `sourceOrder`: deduplicate, trim, require `"server"`, enforce `<= 17` entries.
pub fn normalize_source_order(order: &[String]) -> Result<Vec<String>, CoreError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(order.len());
    for raw in order {
        let s = raw.trim();
        if s.is_empty() {
            return Err(CoreError::validation(
                "invalid_source_order",
                "sourceOrder entries must not be empty",
            ));
        }
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    if out.is_empty() {
        return Err(CoreError::validation(
            "invalid_source_order",
            "sourceOrder must not be empty",
        ));
    }
    if !seen.contains("server") {
        return Err(CoreError::validation(
            "invalid_source_order",
            "sourceOrder must include 'server'",
        ));
    }
    if out.len() > MAX_SOURCE_ORDER_LEN {
        return Err(CoreError::validation(
            "invalid_source_order",
            format!("sourceOrder exceeds maximum {MAX_SOURCE_ORDER_LEN} entries"),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mux_frame_12_byte_header_round_trip_and_invariants() {
        let ctrl = MuxFrame::control_json(&ControlMessage::Lease {
            sequence: 1,
            nonce: "a".repeat(43),
            deployment_id: "550e8400-e29b-41d4-a716-446655440000".into(),
            max_window: DEFAULT_STREAM_WINDOW,
        })
        .unwrap();
        let bytes = ctrl.encode().unwrap();
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[1], 0);
        assert_eq!(&bytes[2..4], &[0, 0]);
        assert_eq!(&bytes[4..8], &0u32.to_be_bytes());
        let decoded = MuxFrame::decode(&bytes).unwrap();
        assert_eq!(decoded, ctrl);

        let win = MuxFrame::window(7, 32768).unwrap();
        let win_bytes = win.encode().unwrap();
        assert_eq!(win_bytes.len(), 16);
        assert_eq!(
            MuxFrame::decode(&win_bytes)
                .unwrap()
                .parse_window_increment()
                .unwrap(),
            32768
        );

        // Reject invalid reserved bytes, bad stream_id, zero window, non-empty fin
        let mut bad_reserved = win_bytes.clone();
        bad_reserved[2] = 1;
        assert!(MuxFrame::decode(&bad_reserved).is_err());

        assert!(MuxFrame::window(7, 0).is_err());
        assert!(MuxFrame::fin(0).is_err());
        assert!(MuxFrame::data(1, vec![0u8; MAX_DATA_BYTES + 1]).is_err());
        assert!(
            MuxFrame {
                frame_type: MuxFrameType::Fin,
                stream_id: 1,
                payload: vec![1],
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn public_only_policy_blocks_private_transition_and_mixed_dns() {
        // Allowed public hosts & IPs
        assert_eq!(
            canonicalize_public_host("Example.COM.").unwrap(),
            "example.com"
        );
        assert!(is_public_unicast_ip("1.1.1.1".parse().unwrap()));
        assert!(is_public_unicast_ip("8.8.8.8".parse().unwrap()));
        assert!(is_public_unicast_ip(
            "2606:4700:4700::1111".parse().unwrap()
        ));

        // Blocked hosts
        for h in [
            "localhost",
            "sub.localhost",
            "printer.local",
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.5",
            "100.64.0.1",
            "169.254.169.254",
            "2130706433",
            "0x7f000001",
            "0177.0.0.1",
            "fe80::1%en0",
            "example.com/path",
        ] {
            assert!(
                canonicalize_public_host(h).is_err(),
                "Expected host '{h}' to be blocked"
            );
        }

        // Blocked IPv6 transition & reserved prefixes
        for ip_s in [
            "::1",
            "fc00::1",
            "fe80::1",
            "64:ff9b::1.1.1.1",
            "64:ff9b:1::1",
            "2001::1",
            "2001:1ff::1",
            "2001:db8::1",
            "2002:c000:0204::1",
            "3fff::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.5",
        ] {
            let ip: IpAddr = ip_s.parse().unwrap();
            assert!(
                !is_public_unicast_ip(ip),
                "Expected IP '{ip_s}' to be blocked"
            );
        }

        // Mixed DNS (one public + one private) MUST fail entire target!
        let mixed = vec!["1.1.1.1".parse().unwrap(), "10.0.0.2".parse().unwrap()];
        assert_eq!(
            validate_public_dns_results(&mixed).unwrap_err().code(),
            "destination_blocked"
        );

        // Interleave Happy Eyeballs
        let clean = vec![
            "1.1.1.1".parse().unwrap(),
            "8.8.8.8".parse().unwrap(),
            "2606:4700:4700::1111".parse().unwrap(),
            "2001:4860:4860::8888".parse().unwrap(),
        ];
        let ordered = interleave_happy_eyeballs(&clean, 8);
        assert!(ordered[0].is_ipv6());
        assert!(ordered[1].is_ipv4());
        assert!(ordered[2].is_ipv6());
        assert!(ordered[3].is_ipv4());
    }
}
