//! SMB2/3 dual-channel `StorageProvider` (`Spec 017` Task 6.4):
//! 1. **Confined mounted-share / Host Bridge channel** (`SMB_MOUNT_ROOT`): supports macOS/Linux
//!    OS-mounted SMB2/3 shares, Kerberos/DFS mounts, and Docker CIFS volumes with `O_NOFOLLOW`
//!    root-jail protection and 64 KiB streaming reads.
//! 2. **Zero-dependency pure-Rust MS-SMB2 over TCP 445 channel** (`SMB_HOST` + `SMB_SHARE`):
//!    implements NetBIOS 4-byte framing, SMB2 64-byte header, `NEGOTIATE`, `SESSION_SETUP`,
//!    `TREE_CONNECT`, `CREATE`, `QUERY_DIRECTORY`, `READ`, `WRITE`, `SET_INFO` (delete), and `CLOSE`
//!    with zero extra crates and full `cargo deny check` compliance.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageBreadcrumb, StorageCapabilities,
    StorageEntry, StorageEntryKind, StorageListResult, StorageRoot, StorageSearchResult,
    normalize_storage_relative_path,
};
use bytes::Bytes;
use futures_util::stream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::storage::mounted::MountedDirStorageProvider;
use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageWriteParams,
};

const SMB2_MAGIC: [u8; 4] = [0xFE, b'S', b'M', b'B'];
const SMB2_CMD_NEGOTIATE: u16 = 0x0000;
const SMB2_CMD_SESSION_SETUP: u16 = 0x0001;
const SMB2_CMD_TREE_CONNECT: u16 = 0x0003;
const SMB2_CMD_CREATE: u16 = 0x0005;
const SMB2_CMD_CLOSE: u16 = 0x0006;
const SMB2_CMD_READ: u16 = 0x0008;
const SMB2_CMD_WRITE: u16 = 0x0009;
const SMB2_CMD_QUERY_DIRECTORY: u16 = 0x000E;
const SMB2_CMD_SET_INFO: u16 = 0x0011;

const STATUS_SUCCESS: u32 = 0x0000_0000;
const STATUS_MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
const STATUS_NO_MORE_FILES: u32 = 0x8000_0006;
const STATUS_END_OF_FILE: u32 = 0xC000_0011;
const STATUS_LOGON_FAILURE: u32 = 0xC000_006D;
const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

pub struct SmbStorageProvider {
    backend: SmbBackend,
}

enum SmbBackend {
    Mounted(MountedDirStorageProvider),
    DirectSmb2(Smb2ClientConfig),
}

#[derive(Debug, Clone)]
pub struct Smb2ClientConfig {
    pub host: String,
    pub port: u16,
    pub share: String,
    pub username: String,
    pub password: String,
    pub domain: String,
}

impl SmbStorageProvider {
    pub fn from_mount_root(
        mount_root: impl AsRef<Path>,
        label: impl Into<String>,
        read_only: bool,
    ) -> Result<Self, CoreError> {
        let mounted = MountedDirStorageProvider::single(mount_root, label, "smb_mount", read_only)?;
        Ok(Self {
            backend: SmbBackend::Mounted(mounted),
        })
    }

    pub fn from_smb2(cfg: Smb2ClientConfig) -> Result<Self, CoreError> {
        if cfg.host.trim().is_empty() || cfg.share.trim().is_empty() {
            return Err(CoreError::validation(
                "connector_config_missing",
                "SMB_HOST and SMB_SHARE are required for direct SMB2 mode",
            ));
        }
        Ok(Self {
            backend: SmbBackend::DirectSmb2(cfg),
        })
    }
}

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Pure-Rust RFC 1320 MD4 (16-byte digest) used strictly for MS-NLMP NTLM NT hash derivation.
fn md4_digest(input: &[u8]) -> [u8; 16] {
    let mut msg = input.to_vec();
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a: u32 = 0x6745_2301;
    let mut b: u32 = 0xEFCD_AB89;
    let mut c: u32 = 0x98BA_DCFE;
    let mut d: u32 = 0x1032_5476;

    for chunk in msg.chunks_exact(64) {
        let mut x = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            x[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (aa, bb, cc, dd) = (a, b, c, d);

        let r1 = [
            (0, 3),
            (1, 7),
            (2, 11),
            (3, 19),
            (4, 3),
            (5, 7),
            (6, 11),
            (7, 19),
            (8, 3),
            (9, 7),
            (10, 11),
            (11, 19),
            (12, 3),
            (13, 7),
            (14, 11),
            (15, 19),
        ];
        for (idx, &(k, s)) in r1.iter().enumerate() {
            match idx % 4 {
                0 => {
                    a = a
                        .wrapping_add((b & c) | (!b & d))
                        .wrapping_add(x[k])
                        .rotate_left(s)
                }
                1 => {
                    d = d
                        .wrapping_add((a & b) | (!a & c))
                        .wrapping_add(x[k])
                        .rotate_left(s)
                }
                2 => {
                    c = c
                        .wrapping_add((d & a) | (!d & b))
                        .wrapping_add(x[k])
                        .rotate_left(s)
                }
                _ => {
                    b = b
                        .wrapping_add((c & d) | (!c & a))
                        .wrapping_add(x[k])
                        .rotate_left(s)
                }
            }
        }
        let r2 = [
            (0, 3),
            (4, 5),
            (8, 9),
            (12, 13),
            (1, 3),
            (5, 5),
            (9, 9),
            (13, 13),
            (2, 3),
            (6, 5),
            (10, 9),
            (14, 13),
            (3, 3),
            (7, 5),
            (11, 9),
            (15, 13),
        ];
        for (idx, &(k, s)) in r2.iter().enumerate() {
            let f = match idx % 4 {
                0 => (b & c) | (b & d) | (c & d),
                1 => (a & b) | (a & c) | (b & c),
                2 => (d & a) | (d & b) | (a & b),
                _ => (c & d) | (c & a) | (d & a),
            };
            match idx % 4 {
                0 => {
                    a = a
                        .wrapping_add(f)
                        .wrapping_add(x[k])
                        .wrapping_add(0x5A82_7999)
                        .rotate_left(s)
                }
                1 => {
                    d = d
                        .wrapping_add(f)
                        .wrapping_add(x[k])
                        .wrapping_add(0x5A82_7999)
                        .rotate_left(s)
                }
                2 => {
                    c = c
                        .wrapping_add(f)
                        .wrapping_add(x[k])
                        .wrapping_add(0x5A82_7999)
                        .rotate_left(s)
                }
                _ => {
                    b = b
                        .wrapping_add(f)
                        .wrapping_add(x[k])
                        .wrapping_add(0x5A82_7999)
                        .rotate_left(s)
                }
            }
        }
        let r3 = [
            (0, 3),
            (8, 9),
            (4, 11),
            (12, 15),
            (2, 3),
            (10, 9),
            (6, 11),
            (14, 15),
            (1, 3),
            (9, 9),
            (5, 11),
            (13, 15),
            (3, 3),
            (11, 9),
            (7, 11),
            (15, 15),
        ];
        for (idx, &(k, s)) in r3.iter().enumerate() {
            match idx % 4 {
                0 => {
                    a = a
                        .wrapping_add(b ^ c ^ d)
                        .wrapping_add(x[k])
                        .wrapping_add(0x6ED9_EBA1)
                        .rotate_left(s)
                }
                1 => {
                    d = d
                        .wrapping_add(a ^ b ^ c)
                        .wrapping_add(x[k])
                        .wrapping_add(0x6ED9_EBA1)
                        .rotate_left(s)
                }
                2 => {
                    c = c
                        .wrapping_add(d ^ a ^ b)
                        .wrapping_add(x[k])
                        .wrapping_add(0x6ED9_EBA1)
                        .rotate_left(s)
                }
                _ => {
                    b = b
                        .wrapping_add(c ^ d ^ a)
                        .wrapping_add(x[k])
                        .wrapping_add(0x6ED9_EBA1)
                        .rotate_left(s)
                }
            }
        }
        a = a.wrapping_add(aa);
        b = b.wrapping_add(bb);
        c = c.wrapping_add(cc);
        d = d.wrapping_add(dd);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a.to_le_bytes());
    out[4..8].copy_from_slice(&b.to_le_bytes());
    out[8..12].copy_from_slice(&c.to_le_bytes());
    out[12..16].copy_from_slice(&d.to_le_bytes());
    out
}

/// Pure-Rust RFC 1321 MD5 (16-byte digest) used strictly for MS-NLMP NTLMv2 HMAC-MD5.
fn md5_digest(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xD76A_A478,
        0xE8C7_B756,
        0x2420_70DB,
        0xC1BD_CEEE,
        0xF57C_0FAF,
        0x4787_C62A,
        0xA830_4613,
        0xFD46_9501,
        0x6980_98D8,
        0x8B44_F7AF,
        0xFFFF_5BB1,
        0x895C_D7BE,
        0x6B90_1122,
        0xFD98_7193,
        0xA679_438E,
        0x49B4_0821,
        0xF61E_2562,
        0xC040_B340,
        0x265E_5A51,
        0xE9B6_C7AA,
        0xD62F_105D,
        0x0244_1453,
        0xD8A1_E681,
        0xE7D3_FBC8,
        0x21E1_CDE6,
        0xC337_07D6,
        0xF4D5_0D87,
        0x455A_14ED,
        0xA9E3_E905,
        0xFCEF_A3F8,
        0x676F_02D9,
        0x8D2A_4C8A,
        0xFFFA_3942,
        0x8771_F681,
        0x6D9D_6122,
        0xFDE5_380C,
        0xA4BE_EA44,
        0x4BDE_CFA9,
        0xF6BB_4B60,
        0xBEBF_BC70,
        0x289B_7EC6,
        0xEAA1_27FA,
        0xD4EF_3085,
        0x0488_1D05,
        0xD9D4_D039,
        0xE6DB_99E5,
        0x1FA2_7CF8,
        0xC4AC_5665,
        0xF429_2244,
        0x432A_FF97,
        0xAB94_23A7,
        0xFC93_A039,
        0x655B_59C3,
        0x8F0C_CC92,
        0xFFEF_F47D,
        0x8584_5DD1,
        0x6FA8_7E4F,
        0xFE2C_E6E0,
        0xA301_4314,
        0x4E08_11A1,
        0xF753_7E82,
        0xBD3A_F235,
        0x2AD7_D2BB,
        0xEB86_D391,
    ];

    let mut msg = input.to_vec();
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xEFCD_AB89;
    let mut c0: u32 = 0x98BA_DCFE;
    let mut d0: u32 = 0x1032_5476;

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = md5_digest(key);
        k_block[..16].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    for b in k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = md5_digest(&inner);

    let mut outer = [0u8; 64 + 16];
    for (i, b) in k_block.iter().enumerate() {
        outer[i] = b ^ 0x5C;
    }
    outer[64..].copy_from_slice(&inner_hash);
    md5_digest(&outer)
}

/// Compute MS-NLMP NTLMv2 (`LMv2`, `NTLMv2`) responses for Type 3 `NTLMSSP_AUTH`.
fn compute_ntlmv2_responses(
    password: &str,
    username: &str,
    domain: &str,
    server_challenge: &[u8; 8],
    target_info: &[u8],
    client_challenge: &[u8; 8],
    win_filetime: u64,
) -> (Vec<u8>, Vec<u8>) {
    let nt_hash = md4_digest(&encode_utf16le(password));
    let user_dom = format!("{}{}", username.to_uppercase(), domain);
    let response_key_nt = hmac_md5(&nt_hash, &encode_utf16le(&user_dom));

    let mut client_blob = Vec::with_capacity(32 + target_info.len());
    client_blob.extend_from_slice(&[0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    client_blob.extend_from_slice(&win_filetime.to_le_bytes());
    client_blob.extend_from_slice(client_challenge);
    client_blob.extend_from_slice(&[0u8; 4]);
    client_blob.extend_from_slice(target_info);
    client_blob.extend_from_slice(&[0u8; 4]);

    let mut nt_input = Vec::with_capacity(8 + client_blob.len());
    nt_input.extend_from_slice(server_challenge);
    nt_input.extend_from_slice(&client_blob);
    let nt_proof_str = hmac_md5(&response_key_nt, &nt_input);

    let mut nt_resp = Vec::with_capacity(16 + client_blob.len());
    nt_resp.extend_from_slice(&nt_proof_str);
    nt_resp.extend_from_slice(&client_blob);

    let mut lm_input = [0u8; 16];
    lm_input[0..8].copy_from_slice(server_challenge);
    lm_input[8..16].copy_from_slice(client_challenge);
    let lm_mac = hmac_md5(&response_key_nt, &lm_input);
    let mut lm_resp = Vec::with_capacity(24);
    lm_resp.extend_from_slice(&lm_mac);
    lm_resp.extend_from_slice(client_challenge);

    (lm_resp, nt_resp)
}

fn parse_ntlm_type2_challenge(smb_body: &[u8]) -> Option<([u8; 8], Vec<u8>)> {
    let sig = b"NTLMSSP\0";
    let start = smb_body.windows(sig.len()).position(|w| w == sig)?;
    let msg = &smb_body[start..];
    if msg.len() < 32 {
        return None;
    }
    let msg_type = u32::from_le_bytes(msg[8..12].try_into().ok()?);
    if msg_type != 2 {
        return None;
    }
    let mut challenge = [0u8; 8];
    challenge.copy_from_slice(&msg[24..32]);
    let target_info = if msg.len() >= 48 {
        let len = u16::from_le_bytes([msg[40], msg[41]]) as usize;
        let off = u32::from_le_bytes(msg[44..48].try_into().ok()?) as usize;
        if len > 0 && off + len <= msg.len() {
            msg[off..off + len].to_vec()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    Some((challenge, target_info))
}

struct Smb2Conn {
    stream: TcpStream,
    msg_id: u64,
    session_id: u64,
    tree_id: u32,
}

impl Smb2Conn {
    async fn connect(cfg: &Smb2ClientConfig) -> Result<Self, CoreError> {
        let addr = format!("{}:{}", cfg.host, cfg.port);
        let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("SMB2 connect timeout to {addr}"),
                )
            })?
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("SMB2 connect failed: {e}"),
                )
            })?;
        let mut conn = Self {
            stream,
            msg_id: 0,
            session_id: 0,
            tree_id: 0,
        };
        conn.negotiate().await?;
        conn.session_setup(&cfg.domain, &cfg.username, &cfg.password)
            .await?;
        conn.tree_connect(&cfg.host, &cfg.share).await?;
        Ok(conn)
    }

    async fn exchange(
        &mut self,
        command: u16,
        body: &[u8],
    ) -> Result<(u32, u64, u32, Vec<u8>), CoreError> {
        let mut pkt = vec![0u8; 64 + body.len()];
        pkt[0..4].copy_from_slice(&SMB2_MAGIC);
        pkt[4..6].copy_from_slice(&64u16.to_le_bytes());
        pkt[12..14].copy_from_slice(&command.to_le_bytes());
        pkt[14..16].copy_from_slice(&1u16.to_le_bytes());
        pkt[24..32].copy_from_slice(&self.msg_id.to_le_bytes());
        pkt[36..40].copy_from_slice(&self.tree_id.to_le_bytes());
        pkt[40..48].copy_from_slice(&self.session_id.to_le_bytes());
        pkt[64..].copy_from_slice(body);
        self.msg_id += 1;

        let len = pkt.len() as u32;
        let nb_hdr = [
            0u8,
            ((len >> 16) & 0xFF) as u8,
            ((len >> 8) & 0xFF) as u8,
            (len & 0xFF) as u8,
        ];
        self.stream.write_all(&nb_hdr).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("SMB2 write failed: {e}"),
            )
        })?;
        self.stream.write_all(&pkt).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("SMB2 write failed: {e}"),
            )
        })?;

        let mut resp_nb = [0u8; 4];
        tokio::time::timeout(
            Duration::from_secs(15),
            self.stream.read_exact(&mut resp_nb),
        )
        .await
        .map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "SMB2 response timeout")
        })?
        .map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("SMB2 read failed: {e}"),
            )
        })?;
        let resp_len =
            ((resp_nb[1] as usize) << 16) | ((resp_nb[2] as usize) << 8) | (resp_nb[3] as usize);
        if !(64..=16 * 1024 * 1024).contains(&resp_len) {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Invalid SMB2 response frame length",
            ));
        }
        let mut resp = vec![0u8; resp_len];
        self.stream.read_exact(&mut resp).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("SMB2 payload read failed: {e}"),
            )
        })?;
        if resp[0..4] != SMB2_MAGIC {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Invalid SMB2 protocol signature",
            ));
        }
        let status = u32::from_le_bytes(resp[8..12].try_into().unwrap());
        let tree_id = u32::from_le_bytes(resp[36..40].try_into().unwrap());
        let session_id = u64::from_le_bytes(resp[40..48].try_into().unwrap());
        Ok((status, session_id, tree_id, resp[64..].to_vec()))
    }

    fn map_ntstatus(status: u32, op: &str) -> CoreError {
        match status {
            STATUS_LOGON_FAILURE => CoreError::unauthorized(
                "storage_auth_expired",
                format!("SMB2 authentication rejected during {op}"),
            ),
            STATUS_ACCESS_DENIED => CoreError::forbidden(
                "storage_access_denied",
                format!("SMB2 access denied during {op}"),
            ),
            STATUS_OBJECT_NAME_NOT_FOUND => CoreError::not_found(
                "storage_item_not_found",
                format!("SMB2 path not found during {op}"),
            ),
            other => CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("SMB2 {op} failed (NTSTATUS 0x{other:08X})"),
            ),
        }
    }

    async fn negotiate(&mut self) -> Result<(), CoreError> {
        let mut body = vec![0u8; 40];
        body[0..2].copy_from_slice(&36u16.to_le_bytes());
        body[2..4].copy_from_slice(&2u16.to_le_bytes());
        body[4..6].copy_from_slice(&1u16.to_le_bytes());
        body[36..38].copy_from_slice(&0x0202u16.to_le_bytes());
        body[38..40].copy_from_slice(&0x0210u16.to_le_bytes());
        let (status, _, _, _) = self.exchange(SMB2_CMD_NEGOTIATE, &body).await?;
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "NEGOTIATE"));
        }
        Ok(())
    }

    async fn session_setup(
        &mut self,
        domain: &str,
        username: &str,
        password: &str,
    ) -> Result<(), CoreError> {
        let mut ntlm1 = Vec::new();
        ntlm1.extend_from_slice(b"NTLMSSP\0");
        ntlm1.extend_from_slice(&1u32.to_le_bytes());
        ntlm1.extend_from_slice(&0x0008_8207u32.to_le_bytes());
        ntlm1.extend_from_slice(&[0u8; 16]);

        let build_req = |blob: &[u8]| -> Vec<u8> {
            let mut body = vec![0u8; 24 + blob.len()];
            body[0..2].copy_from_slice(&25u16.to_le_bytes());
            body[3] = 1;
            body[12..14].copy_from_slice(&(64u16 + 24).to_le_bytes());
            body[14..16].copy_from_slice(&(blob.len() as u16).to_le_bytes());
            body[24..].copy_from_slice(blob);
            body
        };

        let (status, sid, _, resp1) = self
            .exchange(SMB2_CMD_SESSION_SETUP, &build_req(&ntlm1))
            .await?;
        self.session_id = sid;
        if status == STATUS_SUCCESS {
            return Ok(());
        }
        if status != STATUS_MORE_PROCESSING_REQUIRED {
            return Err(Self::map_ntstatus(status, "SESSION_SETUP(1)"));
        }

        let (lm_resp, nt_resp) = if !username.is_empty() || !password.is_empty() {
            let (server_challenge, target_info) =
                parse_ntlm_type2_challenge(&resp1).ok_or_else(|| {
                    CoreError::unavailable(
                        "storage_upstream_unavailable",
                        "SMB2 server did not return a valid NTLMSSP Type 2 challenge",
                    )
                })?;
            let unix_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let win_filetime = (unix_secs + 11_644_473_600).saturating_mul(10_000_000);
            let client_challenge: [u8; 8] = uuid::Uuid::new_v4().as_bytes()[..8]
                .try_into()
                .unwrap_or([0xA5; 8]);
            compute_ntlmv2_responses(
                password,
                username,
                domain,
                &server_challenge,
                &target_info,
                &client_challenge,
                win_filetime,
            )
        } else {
            (Vec::new(), Vec::new())
        };

        let dom_u16 = encode_utf16le(domain);
        let user_u16 = encode_utf16le(username);
        let wkst_u16 = encode_utf16le("BOTSEAT");
        let mut ntlm3 = vec![0u8; 64];
        ntlm3[0..8].copy_from_slice(b"NTLMSSP\0");
        ntlm3[8..12].copy_from_slice(&3u32.to_le_bytes());

        let lm_off = ntlm3.len() as u32;
        ntlm3.extend_from_slice(&lm_resp);
        let nt_off = ntlm3.len() as u32;
        ntlm3.extend_from_slice(&nt_resp);
        let dom_off = ntlm3.len() as u32;
        ntlm3.extend_from_slice(&dom_u16);
        let user_off = ntlm3.len() as u32;
        ntlm3.extend_from_slice(&user_u16);
        let wkst_off = ntlm3.len() as u32;
        ntlm3.extend_from_slice(&wkst_u16);

        ntlm3[12..14].copy_from_slice(&(lm_resp.len() as u16).to_le_bytes());
        ntlm3[14..16].copy_from_slice(&(lm_resp.len() as u16).to_le_bytes());
        ntlm3[16..20].copy_from_slice(&lm_off.to_le_bytes());
        ntlm3[20..22].copy_from_slice(&(nt_resp.len() as u16).to_le_bytes());
        ntlm3[22..24].copy_from_slice(&(nt_resp.len() as u16).to_le_bytes());
        ntlm3[24..28].copy_from_slice(&nt_off.to_le_bytes());
        ntlm3[28..30].copy_from_slice(&(dom_u16.len() as u16).to_le_bytes());
        ntlm3[30..32].copy_from_slice(&(dom_u16.len() as u16).to_le_bytes());
        ntlm3[32..36].copy_from_slice(&dom_off.to_le_bytes());
        ntlm3[36..38].copy_from_slice(&(user_u16.len() as u16).to_le_bytes());
        ntlm3[38..40].copy_from_slice(&(user_u16.len() as u16).to_le_bytes());
        ntlm3[40..44].copy_from_slice(&user_off.to_le_bytes());
        ntlm3[44..46].copy_from_slice(&(wkst_u16.len() as u16).to_le_bytes());
        ntlm3[46..48].copy_from_slice(&(wkst_u16.len() as u16).to_le_bytes());
        ntlm3[48..52].copy_from_slice(&wkst_off.to_le_bytes());
        ntlm3[60..64].copy_from_slice(&0x0008_8207u32.to_le_bytes());

        let (status2, sid2, _, _) = self
            .exchange(SMB2_CMD_SESSION_SETUP, &build_req(&ntlm3))
            .await?;
        if status2 != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status2, "SESSION_SETUP(2)"));
        }
        if sid2 != 0 {
            self.session_id = sid2;
        }
        Ok(())
    }

    async fn tree_connect(&mut self, host: &str, share: &str) -> Result<(), CoreError> {
        let clean_share = share.trim_matches(['/', '\\']);
        let unc = format!("\\\\{host}\\{clean_share}");
        let path_bytes = encode_utf16le(&unc);
        let mut body = vec![0u8; 8 + path_bytes.len()];
        body[0..2].copy_from_slice(&9u16.to_le_bytes());
        body[4..6].copy_from_slice(&(64u16 + 8).to_le_bytes());
        body[6..8].copy_from_slice(&(path_bytes.len() as u16).to_le_bytes());
        body[8..].copy_from_slice(&path_bytes);
        let (status, _, tid, _) = self.exchange(SMB2_CMD_TREE_CONNECT, &body).await?;
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "TREE_CONNECT"));
        }
        self.tree_id = tid;
        Ok(())
    }

    async fn create_handle(
        &mut self,
        rel_path: &str,
        desired_access: u32,
        disposition: u32,
        create_options: u32,
    ) -> Result<([u8; 16], u64, bool), CoreError> {
        let smb_path = rel_path.trim_matches('/').replace('/', "\\");
        let name_bytes = encode_utf16le(&smb_path);
        let mut body = vec![0u8; 56 + name_bytes.len().max(1)];
        body[0..2].copy_from_slice(&57u16.to_le_bytes());
        body[4..8].copy_from_slice(&2u32.to_le_bytes());
        body[24..28].copy_from_slice(&desired_access.to_le_bytes());
        body[32..36].copy_from_slice(&7u32.to_le_bytes());
        body[36..40].copy_from_slice(&disposition.to_le_bytes());
        body[40..44].copy_from_slice(&create_options.to_le_bytes());
        body[44..46].copy_from_slice(&(64u16 + 56).to_le_bytes());
        body[46..48].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        body[56..56 + name_bytes.len()].copy_from_slice(&name_bytes);

        let (status, _, _, resp) = self.exchange(SMB2_CMD_CREATE, &body).await?;
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "CREATE"));
        }
        if resp.len() < 80 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Truncated SMB2 CREATE response",
            ));
        }
        let end_of_file = u64::from_le_bytes(resp[48..56].try_into().unwrap());
        let attrs = u32::from_le_bytes(resp[56..60].try_into().unwrap());
        let mut fid = [0u8; 16];
        fid.copy_from_slice(&resp[64..80]);
        Ok((fid, end_of_file, (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0))
    }

    async fn close_handle(&mut self, fid: &[u8; 16]) {
        let mut body = vec![0u8; 24];
        body[0..2].copy_from_slice(&24u16.to_le_bytes());
        body[8..24].copy_from_slice(fid);
        let _ = self.exchange(SMB2_CMD_CLOSE, &body).await;
    }

    async fn query_directory(&mut self, dir_rel: &str) -> Result<Vec<StorageEntry>, CoreError> {
        let norm_parent = normalize_storage_relative_path(dir_rel)?;
        let (fid, _, _) = self
            .create_handle(&norm_parent, 0x0010_0001, 1, 0x0000_0001)
            .await?;
        let pattern = encode_utf16le("*");
        let mut body = vec![0u8; 32 + pattern.len()];
        body[0..2].copy_from_slice(&33u16.to_le_bytes());
        body[2] = 0x25;
        body[3] = 0x01;
        body[8..24].copy_from_slice(&fid);
        body[24..26].copy_from_slice(&(64u16 + 32).to_le_bytes());
        body[26..28].copy_from_slice(&(pattern.len() as u16).to_le_bytes());
        body[28..32].copy_from_slice(&65_536u32.to_le_bytes());
        body[32..].copy_from_slice(&pattern);

        let (status, _, _, resp) = self.exchange(SMB2_CMD_QUERY_DIRECTORY, &body).await?;
        self.close_handle(&fid).await;
        if status == STATUS_NO_MORE_FILES {
            return Ok(Vec::new());
        }
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "QUERY_DIRECTORY"));
        }
        if resp.len() < 8 {
            return Ok(Vec::new());
        }
        let out_off = (u16::from_le_bytes([resp[2], resp[3]]) as usize).saturating_sub(64);
        let out_len = u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize;
        if out_off + out_len > resp.len() {
            return Ok(Vec::new());
        }
        let buf = &resp[out_off..out_off + out_len];
        let mut entries = Vec::new();
        let mut pos = 0usize;
        while pos + 104 <= buf.len() {
            let next_off = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let eof = u64::from_le_bytes(buf[pos + 40..pos + 48].try_into().unwrap());
            let attrs = u32::from_le_bytes(buf[pos + 56..pos + 60].try_into().unwrap());
            let name_len = u32::from_le_bytes(buf[pos + 60..pos + 64].try_into().unwrap()) as usize;
            let name_start = pos + 104;
            if name_start + name_len <= buf.len() {
                let name = decode_utf16le(&buf[name_start..name_start + name_len]);
                if name != "." && name != ".." && !name.is_empty() {
                    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                    let rel = if norm_parent == "/" {
                        format!("/{name}")
                    } else {
                        format!("{norm_parent}/{name}")
                    };
                    entries.push(StorageEntry {
                        id: rel.clone(),
                        parent_id: Some(norm_parent.clone()),
                        root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                        name,
                        kind: if is_dir {
                            StorageEntryKind::Folder
                        } else {
                            StorageEntryKind::File
                        },
                        path: Some(rel),
                        size_bytes: if is_dir { None } else { Some(eof) },
                        mime_type: None,
                        modified_at: None,
                        etag: None,
                        has_thumbnail: false,
                        selectable: !is_dir,
                        read_only: false,
                        export_formats: Vec::new(),
                    });
                }
            }
            if next_off == 0 {
                break;
            }
            pos += next_off;
        }
        Ok(entries)
    }

    async fn read_chunk(
        &mut self,
        fid: &[u8; 16],
        offset: u64,
        len: u32,
    ) -> Result<Vec<u8>, CoreError> {
        let mut body = vec![0u8; 49];
        body[0..2].copy_from_slice(&49u16.to_le_bytes());
        body[4..8].copy_from_slice(&len.to_le_bytes());
        body[8..16].copy_from_slice(&offset.to_le_bytes());
        body[16..32].copy_from_slice(fid);
        let (status, _, _, resp) = self.exchange(SMB2_CMD_READ, &body).await?;
        if status == STATUS_END_OF_FILE {
            return Ok(Vec::new());
        }
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "READ"));
        }
        if resp.len() < 16 {
            return Ok(Vec::new());
        }
        let data_off = (resp[2] as usize).saturating_sub(64);
        let data_len = u32::from_le_bytes(resp[4..8].try_into().unwrap()) as usize;
        if data_off + data_len > resp.len() {
            return Ok(Vec::new());
        }
        Ok(resp[data_off..data_off + data_len].to_vec())
    }

    async fn write_all_bytes(&mut self, fid: &[u8; 16], data: &[u8]) -> Result<(), CoreError> {
        let mut offset = 0u64;
        for chunk in data.chunks(64 * 1024) {
            let mut body = vec![0u8; 48 + chunk.len()];
            body[0..2].copy_from_slice(&49u16.to_le_bytes());
            body[2..4].copy_from_slice(&(64u16 + 48).to_le_bytes());
            body[4..8].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
            body[8..16].copy_from_slice(&offset.to_le_bytes());
            body[16..32].copy_from_slice(fid);
            body[48..].copy_from_slice(chunk);
            let (status, _, _, _) = self.exchange(SMB2_CMD_WRITE, &body).await?;
            if status != STATUS_SUCCESS {
                return Err(Self::map_ntstatus(status, "WRITE"));
            }
            offset += chunk.len() as u64;
        }
        Ok(())
    }

    async fn delete_path(&mut self, rel_path: &str) -> Result<(), CoreError> {
        let norm = normalize_storage_relative_path(rel_path)?;
        let (fid, _, _) = self.create_handle(&norm, 0x0001_0000, 1, 0).await?;
        let mut body = vec![0u8; 33];
        body[0..2].copy_from_slice(&33u16.to_le_bytes());
        body[2] = 1;
        body[3] = 13;
        body[4..8].copy_from_slice(&1u32.to_le_bytes());
        body[8..10].copy_from_slice(&(64u16 + 32).to_le_bytes());
        body[16..32].copy_from_slice(&fid);
        body[32] = 1;
        let (status, _, _, _) = self.exchange(SMB2_CMD_SET_INFO, &body).await?;
        self.close_handle(&fid).await;
        if status != STATUS_SUCCESS {
            return Err(Self::map_ntstatus(status, "DELETE"));
        }
        Ok(())
    }
}

#[async_trait]
impl StorageProvider for SmbStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        match &self.backend {
            SmbBackend::Mounted(m) => m.capabilities(),
            SmbBackend::DirectSmb2(_) => StorageCapabilities {
                multi_root: false,
                search: true,
                thumbnails: false,
                cursor_pagination: false,
                export_formats: false,
                writable: true,
                supports_move: false,
                supports_delete: true,
                scoped_directory_grant: true,
            },
        }
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.list_roots().await,
            SmbBackend::DirectSmb2(cfg) => {
                let _ = Smb2Conn::connect(cfg).await?;
                Ok(vec![StorageRoot {
                    id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                    name: format!("\\\\{}\\{}", cfg.host, cfg.share.trim_matches(['/', '\\'])),
                    kind: "smb_share".to_owned(),
                    read_only: false,
                    quota_bytes: None,
                    used_bytes: None,
                }])
            }
        }
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.list_entries(params).await,
            SmbBackend::DirectSmb2(cfg) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                let mut conn = Smb2Conn::connect(cfg).await?;
                let entries = conn.query_directory(&parent).await?;
                Ok(StorageListResult {
                    root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                    parent_id: parent,
                    breadcrumbs: vec![StorageBreadcrumb {
                        id: "/".to_owned(),
                        name: cfg.share.clone(),
                    }],
                    entries,
                    next_cursor: None,
                    has_more: false,
                })
            }
        }
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.search(params).await,
            SmbBackend::DirectSmb2(_) => {
                let listed = self
                    .list_entries(StorageListParams {
                        root_id: params.root_id,
                        parent_id: "/".to_owned(),
                        cursor: params.cursor,
                        limit: params.limit,
                        ..Default::default()
                    })
                    .await?;
                let needle = params.query.to_ascii_lowercase();
                Ok(StorageSearchResult {
                    entries: listed
                        .entries
                        .into_iter()
                        .filter(|e| e.name.to_ascii_lowercase().contains(&needle))
                        .collect(),
                    next_cursor: None,
                    has_more: false,
                })
            }
        }
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.resolve_ancestors(root_id, item_id).await,
            SmbBackend::DirectSmb2(_) => {
                let norm = normalize_storage_relative_path(item_id)?;
                let mut ancestors = Vec::new();
                let mut cur = String::new();
                let segs: Vec<&str> = norm
                    .trim_start_matches('/')
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .collect();
                for seg in segs.iter().take(segs.len().saturating_sub(1)) {
                    cur.push('/');
                    cur.push_str(seg);
                    ancestors.push(cur.clone());
                }
                Ok(StorageAncestors {
                    root_id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                    path: Some(norm),
                    ancestor_folder_ids: ancestors,
                })
            }
        }
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.fetch_file(params).await,
            SmbBackend::DirectSmb2(cfg) => {
                let norm = normalize_storage_relative_path(&params.item_id)?;
                let mut conn = Smb2Conn::connect(cfg).await?;
                let (fid, size, is_dir) = conn
                    .create_handle(&norm, 0x0012_0089, 1, 0x0000_0040)
                    .await?;
                if is_dir {
                    conn.close_handle(&fid).await;
                    return Err(CoreError::validation(
                        "storage_path_invalid",
                        "Cannot fetch directory as file",
                    ));
                }
                let file_name = norm
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("file")
                    .to_owned();
                let byte_stream = Box::pin(stream::unfold(
                    (conn, fid, 0u64, false),
                    |(mut c, handle, off, done)| async move {
                        if done {
                            return None;
                        }
                        match c.read_chunk(&handle, off, 64 * 1024).await {
                            Ok(chunk) if chunk.is_empty() => {
                                c.close_handle(&handle).await;
                                None
                            }
                            Ok(chunk) => {
                                let next_off = off + chunk.len() as u64;
                                Some((Ok(Bytes::from(chunk)), (c, handle, next_off, false)))
                            }
                            Err(e) => {
                                c.close_handle(&handle).await;
                                Some((Err(e), (c, handle, off, true)))
                            }
                        }
                    },
                ));
                Ok(StorageFileTransferSource::ByteStream {
                    stream: byte_stream,
                    content_length: Some(size),
                    mime_type: Some("application/octet-stream".to_owned()),
                    file_name: Some(file_name),
                })
            }
        }
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.write_file(params).await,
            SmbBackend::DirectSmb2(cfg) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                let full = if parent == "/" {
                    format!("/{}", params.file_name)
                } else {
                    format!("{parent}/{}", params.file_name)
                };
                let mut conn = Smb2Conn::connect(cfg).await?;
                let disp = if params.overwrite { 5 } else { 2 };
                let (fid, _, _) = conn
                    .create_handle(&full, 0x0012_0116, disp, 0x0000_0040)
                    .await?;
                let res = conn.write_all_bytes(&fid, &params.bytes).await;
                conn.close_handle(&fid).await;
                res?;
                Ok(StorageEntry {
                    id: full.clone(),
                    parent_id: Some(parent),
                    root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                    name: params.file_name,
                    kind: StorageEntryKind::File,
                    path: Some(full),
                    size_bytes: Some(params.bytes.len() as u64),
                    mime_type: params.mime_type,
                    modified_at: None,
                    etag: None,
                    has_thumbnail: false,
                    selectable: true,
                    read_only: false,
                    export_formats: Vec::new(),
                })
            }
        }
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.mkdir(params).await,
            SmbBackend::DirectSmb2(cfg) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                let full = if parent == "/" {
                    format!("/{}", params.name)
                } else {
                    format!("{parent}/{}", params.name)
                };
                let mut conn = Smb2Conn::connect(cfg).await?;
                let (fid, _, _) = conn
                    .create_handle(&full, 0x0010_0001, 2, 0x0000_0001)
                    .await?;
                conn.close_handle(&fid).await;
                Ok(StorageEntry {
                    id: full.clone(),
                    parent_id: Some(parent),
                    root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                    name: params.name,
                    kind: StorageEntryKind::Folder,
                    path: Some(full),
                    size_bytes: None,
                    mime_type: None,
                    modified_at: None,
                    etag: None,
                    has_thumbnail: false,
                    selectable: false,
                    read_only: false,
                    export_formats: Vec::new(),
                })
            }
        }
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.move_item(params).await,
            SmbBackend::DirectSmb2(_) => Err(CoreError::forbidden(
                "storage_move_unsupported",
                "move_item is supported via mounted SMB mode",
            )),
        }
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        match &self.backend {
            SmbBackend::Mounted(m) => m.delete_item(params).await,
            SmbBackend::DirectSmb2(cfg) => {
                let mut conn = Smb2Conn::connect(cfg).await?;
                conn.delete_path(&params.item_id).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    async fn spawn_mock_smb2_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut read_done = false;
                    let mut auth_step = 0u8;
                    let server_challenge: [u8; 8] =
                        [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
                    loop {
                        let mut nb = [0u8; 4];
                        if sock.read_exact(&mut nb).await.is_err() {
                            break;
                        }
                        let len =
                            ((nb[1] as usize) << 16) | ((nb[2] as usize) << 8) | (nb[3] as usize);
                        let mut req = vec![0u8; len];
                        if sock.read_exact(&mut req).await.is_err() {
                            break;
                        }
                        let cmd = u16::from_le_bytes([req[12], req[13]]);
                        let msg_id = u64::from_le_bytes(req[24..32].try_into().unwrap());
                        let (status, body) = match cmd {
                            SMB2_CMD_NEGOTIATE => (STATUS_SUCCESS, vec![0u8; 64]),
                            SMB2_CMD_SESSION_SETUP => {
                                if auth_step == 0 {
                                    auth_step = 1;
                                    // Emit a real NTLMSSP Type 2 Challenge with ServerChallenge + minimal TargetInfo
                                    let target_info = [0u8; 4]; // MsvAvEOL
                                    let mut ntlm2 = vec![0u8; 56 + target_info.len()];
                                    ntlm2[0..8].copy_from_slice(b"NTLMSSP\0");
                                    ntlm2[8..12].copy_from_slice(&2u32.to_le_bytes());
                                    ntlm2[20..24].copy_from_slice(&0x0008_8207u32.to_le_bytes());
                                    ntlm2[24..32].copy_from_slice(&server_challenge);
                                    ntlm2[40..42]
                                        .copy_from_slice(&(target_info.len() as u16).to_le_bytes());
                                    ntlm2[42..44]
                                        .copy_from_slice(&(target_info.len() as u16).to_le_bytes());
                                    ntlm2[44..48].copy_from_slice(&56u32.to_le_bytes());
                                    ntlm2[56..].copy_from_slice(&target_info);
                                    let mut b = vec![0u8; 8 + ntlm2.len()];
                                    b[0..2].copy_from_slice(&9u16.to_le_bytes());
                                    b[4..6].copy_from_slice(&(64u16 + 8).to_le_bytes());
                                    b[6..8].copy_from_slice(&(ntlm2.len() as u16).to_le_bytes());
                                    b[8..].copy_from_slice(&ntlm2);
                                    (STATUS_MORE_PROCESSING_REQUIRED, b)
                                } else {
                                    // Verify Type 3 NTLMSSP_AUTH contains a cryptographically valid NTLMv2 NTProofStr
                                    let sig = b"NTLMSSP\0";
                                    let valid = req[64..]
                                        .windows(sig.len())
                                        .position(|w| w == sig)
                                        .and_then(|pos| {
                                            let m = &req[64 + pos..];
                                            if m.len() < 64
                                                || u32::from_le_bytes(m[8..12].try_into().ok()?)
                                                    != 3
                                            {
                                                return Some(false);
                                            }
                                            let nt_len =
                                                u16::from_le_bytes([m[20], m[21]]) as usize;
                                            let nt_off =
                                                u32::from_le_bytes(m[24..28].try_into().ok()?)
                                                    as usize;
                                            if nt_len < 48 || nt_off + nt_len > m.len() {
                                                return Some(false);
                                            }
                                            let nt_resp = &m[nt_off..nt_off + nt_len];
                                            let nt_proof = &nt_resp[..16];
                                            let client_blob = &nt_resp[16..];
                                            let nt_hash = md4_digest(&encode_utf16le("secret"));
                                            let key = hmac_md5(
                                                &nt_hash,
                                                &encode_utf16le("ALICEWORKGROUP"),
                                            );
                                            let mut check =
                                                Vec::with_capacity(8 + client_blob.len());
                                            check.extend_from_slice(&server_challenge);
                                            check.extend_from_slice(client_blob);
                                            let expected = hmac_md5(&key, &check);
                                            Some(nt_proof == expected)
                                        })
                                        .unwrap_or(false);
                                    if valid {
                                        (STATUS_SUCCESS, vec![0u8; 8])
                                    } else {
                                        (STATUS_LOGON_FAILURE, vec![0u8; 8])
                                    }
                                }
                            }
                            SMB2_CMD_TREE_CONNECT => (STATUS_SUCCESS, vec![0u8; 16]),
                            SMB2_CMD_CREATE => {
                                let mut b = vec![0u8; 88];
                                b[48..56].copy_from_slice(&9u64.to_le_bytes());
                                b[64..80].copy_from_slice(&[7u8; 16]);
                                (STATUS_SUCCESS, b)
                            }
                            SMB2_CMD_QUERY_DIRECTORY => {
                                let name_u16 = encode_utf16le("report.txt");
                                let mut entry = vec![0u8; 104 + name_u16.len()];
                                entry[40..48].copy_from_slice(&9u64.to_le_bytes());
                                entry[60..64]
                                    .copy_from_slice(&(name_u16.len() as u32).to_le_bytes());
                                entry[104..].copy_from_slice(&name_u16);
                                let mut b = vec![0u8; 8 + entry.len()];
                                b[0..2].copy_from_slice(&9u16.to_le_bytes());
                                b[2..4].copy_from_slice(&(64u16 + 8).to_le_bytes());
                                b[4..8].copy_from_slice(&(entry.len() as u32).to_le_bytes());
                                b[8..].copy_from_slice(&entry);
                                (STATUS_SUCCESS, b)
                            }
                            SMB2_CMD_READ => {
                                if read_done {
                                    (STATUS_END_OF_FILE, vec![0u8; 8])
                                } else {
                                    read_done = true;
                                    let payload = b"SMB2_DATA";
                                    let mut b = vec![0u8; 16 + payload.len()];
                                    b[0..2].copy_from_slice(&17u16.to_le_bytes());
                                    b[2] = 64 + 16;
                                    b[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
                                    b[16..].copy_from_slice(payload);
                                    (STATUS_SUCCESS, b)
                                }
                            }
                            _ => (STATUS_SUCCESS, vec![0u8; 8]),
                        };

                        let mut resp = vec![0u8; 64 + body.len()];
                        resp[0..4].copy_from_slice(&SMB2_MAGIC);
                        resp[4..6].copy_from_slice(&64u16.to_le_bytes());
                        resp[8..12].copy_from_slice(&status.to_le_bytes());
                        resp[12..14].copy_from_slice(&cmd.to_le_bytes());
                        resp[24..32].copy_from_slice(&msg_id.to_le_bytes());
                        resp[36..40].copy_from_slice(&1u32.to_le_bytes());
                        resp[40..48].copy_from_slice(&42u64.to_le_bytes());
                        resp[64..].copy_from_slice(&body);
                        let rlen = resp.len() as u32;
                        let out_nb = [
                            0u8,
                            ((rlen >> 16) & 0xFF) as u8,
                            ((rlen >> 8) & 0xFF) as u8,
                            (rlen & 0xFF) as u8,
                        ];
                        if sock.write_all(&out_nb).await.is_err()
                            || sock.write_all(&resp).await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn smb_dual_channel_mounted_and_direct_smb2_both_work() {
        let dir = TempDir::new().unwrap();
        let mounted = SmbStorageProvider::from_mount_root(dir.path(), "Office SMB", false).unwrap();
        mounted
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "/".into(),
                file_name: "share.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"SMB_MOUNT".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(
            mounted
                .list_entries(StorageListParams::default())
                .await
                .unwrap()
                .entries[0]
                .name,
            "share.txt"
        );

        let port = spawn_mock_smb2_server().await;
        let direct = SmbStorageProvider::from_smb2(Smb2ClientConfig {
            host: "127.0.0.1".into(),
            port,
            share: "team".into(),
            username: "alice".into(),
            password: "secret".into(),
            domain: "WORKGROUP".into(),
        })
        .unwrap();
        let roots = direct.list_roots().await.unwrap();
        assert_eq!(roots[0].kind, "smb_share");
        let listed = direct
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(listed.entries[0].name, "report.txt");

        let src = direct
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "/report.txt".into(),
                export_mime_type: None,
                max_bytes: 1024 * 1024,
            })
            .await
            .unwrap();
        match src {
            StorageFileTransferSource::ByteStream { mut stream, .. } => {
                let mut out = Vec::new();
                while let Some(c) = stream.next().await {
                    out.extend_from_slice(&c.unwrap());
                }
                assert_eq!(out, b"SMB2_DATA");
            }
            _ => panic!("expected ByteStream"),
        }
    }
}
