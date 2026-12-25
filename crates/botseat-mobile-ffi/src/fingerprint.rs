//! Byte-exact device machine ID derivation and dual partition key hashing
//! (`botseat-core::SpacePartitionKey` + legacy Kotlin `SpaceAccess.kt` hash).

use botseat_core::enterprise::SpacePartitionKey;
use botseat_core::ids::sha256_hex;
use sha2::{Digest, Sha256};

use crate::error::MobileError;
use crate::types::MobileSpaceKind;

/// Derive hardware fingerprint (`64`-char lowercase hex SHA-256) matching `Spec 013` & `Spec 014` §2.3:
/// `hex(SHA-256("botseat:host-machine:fingerprint:v1:<platform>:<raw_lower>"))`
pub fn derive_hardware_fingerprint(platform: &str, raw_hardware_id: &str) -> String {
    let plat = platform.trim().to_ascii_lowercase();
    let raw_norm = raw_hardware_id.trim().to_ascii_lowercase();
    let preimage = format!("botseat:host-machine:fingerprint:v1:{plat}:{raw_norm}");
    sha256_hex(preimage.as_bytes())
}

/// Derive deterministic RFC 4122 v5-shaped `machineId` UUID from `(platform, raw_hardware_id)`
/// using the exact byte-level SHA-256 truncation algorithm (`screen-and-ffi-contract.md` §2.3).
pub fn derive_mobile_machine_id(platform: &str, raw_hardware_id: &str) -> String {
    let fingerprint = derive_hardware_fingerprint(platform, raw_hardware_id);
    derive_machine_id_from_fingerprint(&fingerprint)
}

/// Derive `machineId` from an already-computed 64-char hex hardware fingerprint.
pub fn derive_machine_id_from_fingerprint(fingerprint: &str) -> String {
    let preimage = format!("botseat:host-machine:id:v1:{fingerprint}");
    let digest = Sha256::digest(preimage.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format_uuid_bytes(&bytes)
}

fn format_uuid_bytes(b: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Canonical `botseat-core::SpacePartitionKey` used for all new mobile storage directories.
pub fn compute_space_partition_key(
    space_kind: MobileSpaceKind,
    server_url: &str,
    enterprise_id: Option<&str>,
    user_id: Option<&str>,
) -> Result<SpacePartitionKey, MobileError> {
    SpacePartitionKey::build(space_kind.to_core(), server_url, enterprise_id, user_id).map_err(
        |e| {
            MobileError::validation(
                e.code(),
                format!("无效的空间分区参数：{}", e.message()),
                e.message().to_owned(),
            )
        },
    )
}

/// Normalize server origin using the exact legacy Kotlin `SpaceAccess.kt::normalizeSpaceServerOrigin`
/// rules (splits authority on `/`, `?`, `#`, handles `[IPv6]:port` and default ports 80/443).
pub fn normalize_legacy_kotlin_origin(server_url: &str) -> Result<String, MobileError> {
    let trimmed = server_url.trim();
    if trimmed.is_empty() {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "服务器地址不能为空",
            "Server URL is required",
        ));
    }
    let scheme_sep = trimmed.find("://").ok_or_else(|| {
        MobileError::validation(
            "invalid_space_origin",
            "服务器地址格式无效",
            format!("Invalid server URL: {server_url}"),
        )
    })?;
    if scheme_sep == 0 {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "服务器地址缺少协议",
            format!("Invalid server URL: {server_url}"),
        ));
    }
    let scheme = trimmed[..scheme_sep].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "仅支持 http 或 https 协议",
            format!("Unsupported server URL scheme: {scheme}:"),
        ));
    }
    let after_scheme = &trimmed[scheme_sep + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "服务器主机不能为空",
            format!("Invalid server URL: {server_url}"),
        ));
    }
    if authority.contains('@') {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "服务器地址不得包含内嵌凭据",
            "Server URL must not contain embedded credentials",
        ));
    }

    let (host, port_raw): (String, Option<&str>) = if authority.starts_with('[') {
        let close_bracket = authority.find(']').ok_or_else(|| {
            MobileError::validation(
                "invalid_space_origin",
                "IPv6 地址格式无效",
                format!("Invalid server URL: {server_url}"),
            )
        })?;
        if close_bracket <= 1 {
            return Err(MobileError::validation(
                "invalid_space_origin",
                "IPv6 地址不能为空",
                format!("Invalid server URL: {server_url}"),
            ));
        }
        let host = authority[..=close_bracket].to_ascii_lowercase();
        let rem = &authority[close_bracket + 1..];
        let port = if rem.is_empty() {
            None
        } else if let Some(stripped) = rem.strip_prefix(':') {
            Some(stripped)
        } else {
            return Err(MobileError::validation(
                "invalid_space_origin",
                "服务器端口格式无效",
                format!("Invalid server URL: {server_url}"),
            ));
        };
        (host, port)
    } else if let Some(colon_idx) = authority.find(':') {
        if authority[colon_idx + 1..].contains(':') {
            return Err(MobileError::validation(
                "invalid_space_origin",
                "服务器主机端口格式无效",
                format!("Invalid server URL: {server_url}"),
            ));
        }
        (
            authority[..colon_idx].to_ascii_lowercase(),
            Some(&authority[colon_idx + 1..]),
        )
    } else {
        (authority.to_ascii_lowercase(), None)
    };

    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || (c as u32) < 0x20) {
        return Err(MobileError::validation(
            "invalid_space_origin",
            "服务器主机包含非法字符",
            format!("Invalid server URL: {server_url}"),
        ));
    }

    let port: Option<u16> = match port_raw {
        None | Some("") => None,
        Some(raw) => {
            if !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(MobileError::validation(
                    "invalid_space_origin",
                    "端口号必须为数字",
                    format!("Invalid server URL: {server_url}"),
                ));
            }
            let parsed = raw.parse::<u16>().ok().filter(|&p| p >= 1).ok_or_else(|| {
                MobileError::validation(
                    "invalid_space_origin",
                    "端口号超出有效范围",
                    format!("Invalid server URL: {server_url}"),
                )
            })?;
            Some(parsed)
        }
    };

    let is_default_port =
        (scheme == "http" && port == Some(80)) || (scheme == "https" && port == Some(443));
    match port {
        Some(p) if !is_default_port => Ok(format!("{scheme}://{host}:{p}")),
        _ => Ok(format!("{scheme}://{host}")),
    }
}

fn sanitize_legacy_segment(value: &str, field: &str) -> Result<String, MobileError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| matches!(c, '|' | '\r' | '\n' | '\0'))
    {
        return Err(MobileError::validation(
            "invalid_partition_segment",
            format!("分区字段 {field} 无效"),
            format!("Invalid space partition {field}"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Compute legacy Kotlin `SpaceAccess.kt::SpacePartitionKey.sha256()` for migration compatibility.
pub fn compute_legacy_kotlin_partition_hash(
    space_kind: MobileSpaceKind,
    server_url: &str,
    enterprise_id: Option<&str>,
    user_id: Option<&str>,
) -> Result<(String, String), MobileError> {
    let origin = normalize_legacy_kotlin_origin(server_url)?;
    let raw = match space_kind {
        MobileSpaceKind::Personal => {
            let user_seg = match user_id
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "auth-disabled")
            {
                Some(u) => sanitize_legacy_segment(u, "userId")?,
                None => "__local__".to_owned(),
            };
            format!("personal|{origin}|__personal__|{user_seg}")
        }
        MobileSpaceKind::Enterprise => {
            let ent = enterprise_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    MobileError::validation(
                        "invalid_partition_segment",
                        "企业分区缺少 enterpriseId",
                        "Enterprise space partition key requires enterpriseId",
                    )
                })?;
            let user = user_id
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "auth-disabled")
                .ok_or_else(|| {
                    MobileError::validation(
                        "invalid_partition_segment",
                        "企业分区缺少 userId",
                        "Enterprise space partition key requires userId",
                    )
                })?;
            format!(
                "enterprise|{origin}|{}|{}",
                sanitize_legacy_segment(ent, "enterpriseId")?,
                sanitize_legacy_segment(user, "userId")?
            )
        }
    };
    let hash = sha256_hex(raw.as_bytes());
    Ok((raw, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_cross_platform_machine_id_vectors_match_contract() {
        // Android fixed vector (`docs/screen-and-ffi-contract.md` §2.3)
        let android_fp = derive_hardware_fingerprint("android", "9774d56d682e549c");
        assert_eq!(
            android_fp,
            "fcc457f07aa98df3b4173ff82a87112036b3899462bfcab374068750c2f778ae"
        );
        let android_mid = derive_mobile_machine_id("android", "9774d56d682e549c");
        assert_eq!(android_mid, "eba99b06-b59e-5338-b49a-7ddb2b07a55b");

        // iOS fixed vector (mixed case & whitespace trimmed/lowercased)
        let ios_fp = derive_hardware_fingerprint("ios", "  A1B2C3D4-E5F6-47A8-9B0C-1234567890AB ");
        assert_eq!(
            ios_fp,
            "23cf8cff1b781ce83e999db51c4fed6c92a6b59dbb244515d32a22eb26500a81"
        );
        let ios_mid = derive_mobile_machine_id("ios", "A1B2C3D4-E5F6-47A8-9B0C-1234567890AB");
        assert_eq!(ios_mid, "99add0ee-38b6-5d10-b3b8-ea90cff6b9ee");
    }

    #[test]
    fn partition_hashes_cover_default_ports_ipv6_query_fragment_and_spaces() {
        // 1. Default ports + trailing path: Rust botseat-core & legacy Kotlin agree
        let core_p1 = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "HTTPS://Home.BotSeat.Dev:443/api",
            None,
            None,
        )
        .unwrap();
        let (kt_raw_p1, kt_hash_p1) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Personal,
            "HTTPS://Home.BotSeat.Dev:443/api",
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            core_p1.raw,
            "personal|https://home.botseat.dev|__personal__|__local__"
        );
        assert_eq!(core_p1.raw, kt_raw_p1);
        assert_eq!(core_p1.sha256, kt_hash_p1);

        // 2. HTTP default port 80
        let core_http = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "http://example.local:80",
            None,
            Some("user-1"),
        )
        .unwrap();
        let (kt_raw_http, kt_hash_http) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Personal,
            "http://example.local:80",
            None,
            Some("user-1"),
        )
        .unwrap();
        assert_eq!(
            core_http.raw,
            "personal|http://example.local|__personal__|user-1"
        );
        assert_eq!(core_http.sha256, kt_hash_http);
        assert_eq!(core_http.raw, kt_raw_http);

        // 3. IPv6 with default and non-default port
        let core_v6 = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "http://[::1]:8080/chat",
            None,
            Some("u-v6"),
        )
        .unwrap();
        let (kt_raw_v6, kt_hash_v6) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Personal,
            "http://[::1]:8080/chat",
            None,
            Some("u-v6"),
        )
        .unwrap();
        assert_eq!(core_v6.raw, "personal|http://[::1]:8080|__personal__|u-v6");
        assert_eq!(core_v6.raw, kt_raw_v6);
        assert_eq!(core_v6.sha256, kt_hash_v6);

        let (kt_raw_v6_def, _) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Personal,
            "https://[2001:db8::1]:443",
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            kt_raw_v6_def,
            "personal|https://[2001:db8::1]|__personal__|__local__"
        );

        // 4. Query string & fragment without slash: known intentional difference (`design.md` §4.1)
        // Kotlin splits authority on `?` and `#`, while botseat-core splits on `/`.
        let (kt_raw_q, kt_hash_q) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev?foo=1#bar",
            None,
            Some("u1"),
        )
        .unwrap();
        assert_eq!(
            kt_raw_q,
            "personal|https://home.botseat.dev|__personal__|u1"
        );
        let core_q = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev?foo=1#bar",
            None,
            Some("u1"),
        )
        .unwrap();
        assert_ne!(core_q.sha256, kt_hash_q);

        // 5. Enterprise user partition
        let core_ent = compute_space_partition_key(
            MobileSpaceKind::Enterprise,
            "https://hub.corp.example:443/",
            Some("ent-42"),
            Some("emp-7"),
        )
        .unwrap();
        let (kt_raw_ent, kt_hash_ent) = compute_legacy_kotlin_partition_hash(
            MobileSpaceKind::Enterprise,
            "https://hub.corp.example:443/",
            Some("ent-42"),
            Some("emp-7"),
        )
        .unwrap();
        assert_eq!(
            core_ent.raw,
            "enterprise|https://hub.corp.example|ent-42|emp-7"
        );
        assert_eq!(core_ent.raw, kt_raw_ent);
        assert_eq!(core_ent.sha256, kt_hash_ent);

        // Same server, different enterprise/user never collide
        let core_ent_other = compute_space_partition_key(
            MobileSpaceKind::Enterprise,
            "https://hub.corp.example",
            Some("ent-42"),
            Some("emp-8"),
        )
        .unwrap();
        assert_ne!(core_ent.sha256, core_ent_other.sha256);
    }
}
