//! NFS dual-channel `StorageProvider` (`Spec 017` Task 6.4):
//! 1. **Confined mounted-volume / Host Bridge channel** (`NFS_MOUNT_ROOT`): supports NFSv3/v4,
//!    Kerberos mounts, macOS/Linux OS mounts, and unprivileged Docker bind mounts with `O_NOFOLLOW`
//!    root-jail protection and 64 KiB streaming reads.
//! 2. **Pure-Rust user-space NFSv3 / ONC-RPC (RFC 1831 + RFC 1813) TCP channel** (`NFS_HOST` +
//!    `NFS_EXPORT`): zero external C bindings or extra crates, direct TCP record-marking XDR
//!    framing for `MOUNT MNT` and `NFSv3` (`LOOKUP`, `GETATTR`, `READDIRPLUS`, `READ`, `CREATE`,
//!    `WRITE`, `MKDIR`, `REMOVE`).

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

const RPC_VERSION: u32 = 2;
const RPC_CALL: u32 = 0;
const RPC_REPLY: u32 = 1;
const AUTH_UNIX: u32 = 1;

const MOUNT_PROG: u32 = 100005;
const MOUNT_VERS: u32 = 3;
const MOUNT_PROC_MNT: u32 = 1;

const NFS_PROG: u32 = 100003;
const NFS_VERS: u32 = 3;
const NFS3_PROC_GETATTR: u32 = 1;
const NFS3_PROC_LOOKUP: u32 = 3;
const NFS3_PROC_READ: u32 = 6;
const NFS3_PROC_WRITE: u32 = 7;
const NFS3_PROC_CREATE: u32 = 8;
const NFS3_PROC_MKDIR: u32 = 9;
const NFS3_PROC_REMOVE: u32 = 12;
const NFS3_PROC_READDIRPLUS: u32 = 17;

const NFS3_FTYPE_DIR: u32 = 2;

pub struct NfsStorageProvider {
    backend: NfsBackend,
}

enum NfsBackend {
    Mounted(MountedDirStorageProvider),
    RpcV3(NfsV3RpcClient),
}

#[derive(Debug, Clone)]
pub struct NfsV3Config {
    pub host: String,
    pub export_path: String,
    pub nfs_port: u16,
    pub mount_port: u16,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Clone)]
struct NfsV3RpcClient {
    cfg: NfsV3Config,
}

impl NfsStorageProvider {
    pub fn from_mount_root(
        mount_root: impl AsRef<Path>,
        label: impl Into<String>,
        read_only: bool,
    ) -> Result<Self, CoreError> {
        let mounted = MountedDirStorageProvider::single(mount_root, label, "nfs_mount", read_only)?;
        Ok(Self {
            backend: NfsBackend::Mounted(mounted),
        })
    }

    pub fn from_nfsv3(cfg: NfsV3Config) -> Result<Self, CoreError> {
        if cfg.host.trim().is_empty() || cfg.export_path.trim().is_empty() {
            return Err(CoreError::validation(
                "connector_config_missing",
                "NFS_HOST and NFS_EXPORT are required for direct NFSv3 mode",
            ));
        }
        Ok(Self {
            backend: NfsBackend::RpcV3(NfsV3RpcClient { cfg }),
        })
    }
}

fn xdr_push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn xdr_push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn xdr_push_opaque(buf: &mut Vec<u8>, data: &[u8]) {
    xdr_push_u32(buf, data.len() as u32);
    buf.extend_from_slice(data);
    let pad = (4 - (data.len() % 4)) % 4;
    buf.extend(std::iter::repeat_n(0u8, pad));
}

fn xdr_push_string(buf: &mut Vec<u8>, s: &str) {
    xdr_push_opaque(buf, s.as_bytes());
}

struct XdrReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> XdrReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u32(&mut self) -> Result<u32, CoreError> {
        if self.pos + 4 > self.data.len() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Truncated XDR u32 from NFSv3 server",
            ));
        }
        let v = u32::from_be_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn read_u64(&mut self) -> Result<u64, CoreError> {
        if self.pos + 8 > self.data.len() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Truncated XDR u64 from NFSv3 server",
            ));
        }
        let v = u64::from_be_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    fn read_opaque(&mut self) -> Result<Vec<u8>, CoreError> {
        let len = self.read_u32()? as usize;
        let pad = (4 - (len % 4)) % 4;
        if self.pos + len + pad > self.data.len() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Truncated XDR opaque from NFSv3 server",
            ));
        }
        let out = self.data[self.pos..self.pos + len].to_vec();
        self.pos += len + pad;
        Ok(out)
    }

    fn read_string(&mut self) -> Result<String, CoreError> {
        let raw = self.read_opaque()?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    fn skip(&mut self, bytes: usize) -> Result<(), CoreError> {
        if self.pos + bytes > self.data.len() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "Truncated XDR payload from NFSv3 server",
            ));
        }
        self.pos += bytes;
        Ok(())
    }

    fn read_post_op_attr(&mut self) -> Result<Option<(bool, u64)>, CoreError> {
        let present = self.read_u32()?;
        if present == 0 {
            return Ok(None);
        }
        let ftype = self.read_u32()?;
        let _mode = self.read_u32()?;
        let _nlink = self.read_u32()?;
        let _uid = self.read_u32()?;
        let _gid = self.read_u32()?;
        let size = self.read_u64()?;
        self.skip(56)?;
        Ok(Some((ftype == NFS3_FTYPE_DIR, size)))
    }
}

impl NfsV3RpcClient {
    async fn rpc_call(
        &self,
        port: u16,
        program: u32,
        version: u32,
        procedure: u32,
        args: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        let addr = format!("{}:{}", self.cfg.host, port);
        let mut stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("NFS TCP connect timeout to {addr}"),
                )
            })?
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("NFS TCP connect failed: {e}"),
                )
            })?;

        let xid: u32 = rand::random();
        let mut msg = Vec::with_capacity(128 + args.len());
        xdr_push_u32(&mut msg, xid);
        xdr_push_u32(&mut msg, RPC_CALL);
        xdr_push_u32(&mut msg, RPC_VERSION);
        xdr_push_u32(&mut msg, program);
        xdr_push_u32(&mut msg, version);
        xdr_push_u32(&mut msg, procedure);

        let mut auth_body = Vec::new();
        xdr_push_u32(&mut auth_body, 0);
        xdr_push_string(&mut auth_body, "botseat");
        xdr_push_u32(&mut auth_body, self.cfg.uid);
        xdr_push_u32(&mut auth_body, self.cfg.gid);
        xdr_push_u32(&mut auth_body, 0);
        xdr_push_u32(&mut msg, AUTH_UNIX);
        xdr_push_opaque(&mut msg, &auth_body);
        xdr_push_u32(&mut msg, 0);
        xdr_push_u32(&mut msg, 0);
        msg.extend_from_slice(args);

        let header = (0x8000_0000u32 | (msg.len() as u32)).to_be_bytes();
        stream.write_all(&header).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS RPC write failed: {e}"),
            )
        })?;
        stream.write_all(&msg).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS RPC write failed: {e}"),
            )
        })?;

        let mut reply = Vec::new();
        loop {
            let mut hdr = [0u8; 4];
            tokio::time::timeout(Duration::from_secs(15), stream.read_exact(&mut hdr))
                .await
                .map_err(|_| {
                    CoreError::unavailable("storage_upstream_unavailable", "NFS RPC reply timeout")
                })?
                .map_err(|e| {
                    CoreError::unavailable(
                        "storage_upstream_unavailable",
                        format!("NFS RPC read failed: {e}"),
                    )
                })?;
            let word = u32::from_be_bytes(hdr);
            let last = (word & 0x8000_0000) != 0;
            let len = (word & 0x7FFF_FFFF) as usize;
            if len > 8 * 1024 * 1024 {
                return Err(CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "NFS RPC fragment exceeds 8 MiB limit",
                ));
            }
            let start = reply.len();
            reply.resize(start + len, 0);
            stream.read_exact(&mut reply[start..]).await.map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("NFS RPC fragment read failed: {e}"),
                )
            })?;
            if last {
                break;
            }
        }

        let mut rd = XdrReader::new(&reply);
        let reply_xid = rd.read_u32()?;
        if reply_xid != xid {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "NFS RPC xid mismatch",
            ));
        }
        let msg_type = rd.read_u32()?;
        let reply_stat = rd.read_u32()?;
        if msg_type != RPC_REPLY || reply_stat != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "NFS RPC call rejected by server",
            ));
        }
        let _verf_flavor = rd.read_u32()?;
        let _verf_body = rd.read_opaque()?;
        let accept_stat = rd.read_u32()?;
        if accept_stat != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS RPC accept_stat error {accept_stat}"),
            ));
        }
        Ok(reply[rd.pos..].to_vec())
    }

    async fn mount_root_fh(&self) -> Result<Vec<u8>, CoreError> {
        let mut args = Vec::new();
        xdr_push_string(&mut args, &self.cfg.export_path);
        let body = self
            .rpc_call(
                self.cfg.mount_port,
                MOUNT_PROG,
                MOUNT_VERS,
                MOUNT_PROC_MNT,
                &args,
            )
            .await?;
        let mut rd = XdrReader::new(&body);
        let status = rd.read_u32()?;
        if status != 0 {
            return Err(CoreError::forbidden(
                "storage_access_denied",
                format!(
                    "NFS MOUNT '{}' rejected with status {status}",
                    self.cfg.export_path
                ),
            ));
        }
        rd.read_opaque()
    }

    async fn lookup_path(
        &self,
        rel_path: &str,
    ) -> Result<(Vec<u8>, Option<(bool, u64)>), CoreError> {
        let norm = normalize_storage_relative_path(rel_path)?;
        let mut fh = self.mount_root_fh().await?;
        if norm == "/" {
            let mut ga_args = Vec::new();
            xdr_push_opaque(&mut ga_args, &fh);
            let ga_body = self
                .rpc_call(
                    self.cfg.nfs_port,
                    NFS_PROG,
                    NFS_VERS,
                    NFS3_PROC_GETATTR,
                    &ga_args,
                )
                .await?;
            let mut rd = XdrReader::new(&ga_body);
            let status = rd.read_u32()?;
            if status != 0 {
                return Err(CoreError::not_found(
                    "storage_item_not_found",
                    format!("NFS GETATTR root status {status}"),
                ));
            }
            let ftype = rd.read_u32()?;
            rd.skip(16)?;
            let size = rd.read_u64()?;
            return Ok((fh, Some((ftype == NFS3_FTYPE_DIR, size))));
        }

        let mut last_attr = None;
        for seg in norm
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
        {
            let mut args = Vec::new();
            xdr_push_opaque(&mut args, &fh);
            xdr_push_string(&mut args, seg);
            let body = self
                .rpc_call(
                    self.cfg.nfs_port,
                    NFS_PROG,
                    NFS_VERS,
                    NFS3_PROC_LOOKUP,
                    &args,
                )
                .await?;
            let mut rd = XdrReader::new(&body);
            let status = rd.read_u32()?;
            if status != 0 {
                return Err(CoreError::not_found(
                    "storage_item_not_found",
                    format!("NFS LOOKUP '{seg}' failed with status {status}"),
                ));
            }
            fh = rd.read_opaque()?;
            last_attr = rd.read_post_op_attr()?;
        }
        Ok((fh, last_attr))
    }

    async fn readdirplus(&self, parent_rel: &str) -> Result<Vec<StorageEntry>, CoreError> {
        const MAX_PAGES: usize = 64;
        let norm_parent = normalize_storage_relative_path(parent_rel)?;
        let (dir_fh, _) = self.lookup_path(&norm_parent).await?;

        let mut entries = Vec::new();
        let mut cookie: u64 = 0;
        let mut cookieverf: u64 = 0;

        for _page in 0..MAX_PAGES {
            let mut args = Vec::new();
            xdr_push_opaque(&mut args, &dir_fh);
            xdr_push_u64(&mut args, cookie);
            xdr_push_u64(&mut args, cookieverf);
            xdr_push_u32(&mut args, 65_536);
            xdr_push_u32(&mut args, 262_144);

            let body = self
                .rpc_call(
                    self.cfg.nfs_port,
                    NFS_PROG,
                    NFS_VERS,
                    NFS3_PROC_READDIRPLUS,
                    &args,
                )
                .await?;
            let mut rd = XdrReader::new(&body);
            let status = rd.read_u32()?;
            if status != 0 {
                return Err(CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("NFS READDIRPLUS failed with status {status}"),
                ));
            }
            let _dir_attr = rd.read_post_op_attr()?;
            cookieverf = rd.read_u64()?;

            let mut page_count = 0usize;
            let mut last_cookie = cookie;
            while rd.read_u32()? == 1 {
                let _fileid = rd.read_u64()?;
                let name = rd.read_string()?;
                let entry_cookie = rd.read_u64()?;
                last_cookie = entry_cookie;
                page_count += 1;
                let attr = rd.read_post_op_attr()?;
                let has_fh = rd.read_u32()?;
                if has_fh == 1 {
                    let _ = rd.read_opaque()?;
                }
                if name == "." || name == ".." {
                    continue;
                }
                let rel = if norm_parent == "/" {
                    format!("/{name}")
                } else {
                    format!("{norm_parent}/{name}")
                };
                let (is_dir, size) = attr.unwrap_or((false, 0));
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
                    size_bytes: if is_dir { None } else { Some(size) },
                    mime_type: None,
                    modified_at: None,
                    etag: None,
                    has_thumbnail: false,
                    selectable: !is_dir,
                    read_only: false,
                    export_formats: Vec::new(),
                });
            }
            let eof = rd.read_u32().unwrap_or(1) != 0;
            if eof || page_count == 0 || last_cookie == cookie {
                break;
            }
            cookie = last_cookie;
        }
        Ok(entries)
    }

    async fn read_chunk(
        &self,
        fh: &[u8],
        offset: u64,
        count: u32,
    ) -> Result<(Vec<u8>, bool), CoreError> {
        let mut args = Vec::new();
        xdr_push_opaque(&mut args, fh);
        xdr_push_u64(&mut args, offset);
        xdr_push_u32(&mut args, count);
        let body = self
            .rpc_call(self.cfg.nfs_port, NFS_PROG, NFS_VERS, NFS3_PROC_READ, &args)
            .await?;
        let mut rd = XdrReader::new(&body);
        let status = rd.read_u32()?;
        if status != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS READ failed status {status}"),
            ));
        }
        let _attr = rd.read_post_op_attr()?;
        let _count_ret = rd.read_u32()?;
        let eof = rd.read_u32()? != 0;
        let data = rd.read_opaque()?;
        Ok((data, eof))
    }

    async fn create_and_write(
        &self,
        parent_rel: &str,
        name: &str,
        data: &[u8],
    ) -> Result<(), CoreError> {
        let (dir_fh, _) = self.lookup_path(parent_rel).await?;
        let mut create_args = Vec::new();
        xdr_push_opaque(&mut create_args, &dir_fh);
        xdr_push_string(&mut create_args, name);
        xdr_push_u32(&mut create_args, 0);
        for _ in 0..6 {
            xdr_push_u32(&mut create_args, 0);
        }
        let cbody = self
            .rpc_call(
                self.cfg.nfs_port,
                NFS_PROG,
                NFS_VERS,
                NFS3_PROC_CREATE,
                &create_args,
            )
            .await?;
        let mut crd = XdrReader::new(&cbody);
        let cstatus = crd.read_u32()?;
        if cstatus != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS CREATE failed status {cstatus}"),
            ));
        }
        let has_fh = crd.read_u32()?;
        if has_fh == 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "NFS CREATE returned no filehandle",
            ));
        }
        let file_fh = crd.read_opaque()?;

        let mut offset = 0u64;
        for chunk in data.chunks(64 * 1024) {
            let mut wargs = Vec::new();
            xdr_push_opaque(&mut wargs, &file_fh);
            xdr_push_u64(&mut wargs, offset);
            xdr_push_u32(&mut wargs, chunk.len() as u32);
            xdr_push_u32(&mut wargs, 2);
            xdr_push_opaque(&mut wargs, chunk);
            let wbody = self
                .rpc_call(
                    self.cfg.nfs_port,
                    NFS_PROG,
                    NFS_VERS,
                    NFS3_PROC_WRITE,
                    &wargs,
                )
                .await?;
            let mut wrd = XdrReader::new(&wbody);
            let wstatus = wrd.read_u32()?;
            if wstatus != 0 {
                return Err(CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("NFS WRITE failed status {wstatus}"),
                ));
            }
            offset += chunk.len() as u64;
        }
        Ok(())
    }

    async fn mkdir_v3(&self, parent_rel: &str, name: &str) -> Result<(), CoreError> {
        let (dir_fh, _) = self.lookup_path(parent_rel).await?;
        let mut args = Vec::new();
        xdr_push_opaque(&mut args, &dir_fh);
        xdr_push_string(&mut args, name);
        for _ in 0..6 {
            xdr_push_u32(&mut args, 0);
        }
        let body = self
            .rpc_call(
                self.cfg.nfs_port,
                NFS_PROG,
                NFS_VERS,
                NFS3_PROC_MKDIR,
                &args,
            )
            .await?;
        let mut rd = XdrReader::new(&body);
        let status = rd.read_u32()?;
        if status != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS MKDIR failed status {status}"),
            ));
        }
        Ok(())
    }

    async fn remove_v3(&self, rel_path: &str) -> Result<(), CoreError> {
        let norm = normalize_storage_relative_path(rel_path)?;
        let (parent, name) = norm.rsplit_once('/').ok_or_else(|| {
            CoreError::validation("storage_path_invalid", "Invalid NFS delete path")
        })?;
        let parent_dir = if parent.is_empty() { "/" } else { parent };
        let (dir_fh, _) = self.lookup_path(parent_dir).await?;
        let mut args = Vec::new();
        xdr_push_opaque(&mut args, &dir_fh);
        xdr_push_string(&mut args, name);
        let body = self
            .rpc_call(
                self.cfg.nfs_port,
                NFS_PROG,
                NFS_VERS,
                NFS3_PROC_REMOVE,
                &args,
            )
            .await?;
        let mut rd = XdrReader::new(&body);
        let status = rd.read_u32()?;
        if status != 0 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("NFS REMOVE failed status {status}"),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl StorageProvider for NfsStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        match &self.backend {
            NfsBackend::Mounted(m) => m.capabilities(),
            NfsBackend::RpcV3(_) => StorageCapabilities {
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
            NfsBackend::Mounted(m) => m.list_roots().await,
            NfsBackend::RpcV3(rpc) => {
                let _ = rpc.mount_root_fh().await?;
                Ok(vec![StorageRoot {
                    id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                    name: format!("{}:{}", rpc.cfg.host, rpc.cfg.export_path),
                    kind: "nfs_export".to_owned(),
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
            NfsBackend::Mounted(m) => m.list_entries(params).await,
            NfsBackend::RpcV3(rpc) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                let entries = rpc.readdirplus(&parent).await?;
                Ok(StorageListResult {
                    root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                    parent_id: parent,
                    breadcrumbs: vec![StorageBreadcrumb {
                        id: "/".to_owned(),
                        name: rpc.cfg.export_path.clone(),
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
            NfsBackend::Mounted(m) => m.search(params).await,
            NfsBackend::RpcV3(_) => {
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
            NfsBackend::Mounted(m) => m.resolve_ancestors(root_id, item_id).await,
            NfsBackend::RpcV3(_) => {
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
            NfsBackend::Mounted(m) => m.fetch_file(params).await,
            NfsBackend::RpcV3(rpc) => {
                let norm = normalize_storage_relative_path(&params.item_id)?;
                let (fh, attr) = rpc.lookup_path(&norm).await?;
                let content_length = attr.map(|(_, s)| s);
                let file_name = norm
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("file")
                    .to_owned();
                let client = rpc.clone();
                let byte_stream = Box::pin(stream::unfold(
                    (client, fh, 0u64, false),
                    |(cli, handle, off, done)| async move {
                        if done {
                            return None;
                        }
                        match cli.read_chunk(&handle, off, 64 * 1024).await {
                            Ok((data, eof)) => {
                                if data.is_empty() {
                                    return None;
                                }
                                let next_off = off + data.len() as u64;
                                Some((Ok(Bytes::from(data)), (cli, handle, next_off, eof)))
                            }
                            Err(e) => Some((Err(e), (cli, handle, off, true))),
                        }
                    },
                ));
                Ok(StorageFileTransferSource::ByteStream {
                    stream: byte_stream,
                    content_length,
                    mime_type: Some("application/octet-stream".to_owned()),
                    file_name: Some(file_name),
                })
            }
        }
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        match &self.backend {
            NfsBackend::Mounted(m) => m.write_file(params).await,
            NfsBackend::RpcV3(rpc) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                rpc.create_and_write(&parent, &params.file_name, &params.bytes)
                    .await?;
                let full = if parent == "/" {
                    format!("/{}", params.file_name)
                } else {
                    format!("{parent}/{}", params.file_name)
                };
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
            NfsBackend::Mounted(m) => m.mkdir(params).await,
            NfsBackend::RpcV3(rpc) => {
                let parent = if params.parent_id.trim().is_empty() {
                    "/".to_owned()
                } else {
                    normalize_storage_relative_path(&params.parent_id)?
                };
                rpc.mkdir_v3(&parent, &params.name).await?;
                let full = if parent == "/" {
                    format!("/{}", params.name)
                } else {
                    format!("{parent}/{}", params.name)
                };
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
            NfsBackend::Mounted(m) => m.move_item(params).await,
            NfsBackend::RpcV3(_) => Err(CoreError::forbidden(
                "storage_move_unsupported",
                "move_item is supported via mounted NFS mode",
            )),
        }
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        match &self.backend {
            NfsBackend::Mounted(m) => m.delete_item(params).await,
            NfsBackend::RpcV3(rpc) => rpc.remove_v3(&params.item_id).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    fn push_fake_post_op_attr(buf: &mut Vec<u8>, is_dir: bool, size: u64) {
        xdr_push_u32(buf, 1);
        xdr_push_u32(buf, if is_dir { NFS3_FTYPE_DIR } else { 1 });
        xdr_push_u32(buf, 0o644);
        xdr_push_u32(buf, 1);
        xdr_push_u32(buf, 0);
        xdr_push_u32(buf, 0);
        xdr_push_u64(buf, size);
        buf.extend(std::iter::repeat_n(0u8, 56));
    }

    async fn spawn_mock_nfsv3_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut hdr = [0u8; 4];
                    if sock.read_exact(&mut hdr).await.is_err() {
                        return;
                    }
                    let len = (u32::from_be_bytes(hdr) & 0x7FFF_FFFF) as usize;
                    let mut req = vec![0u8; len];
                    if sock.read_exact(&mut req).await.is_err() {
                        return;
                    }
                    let mut rd = XdrReader::new(&req);
                    let xid = rd.read_u32().unwrap();
                    let _call = rd.read_u32().unwrap();
                    let _vers = rd.read_u32().unwrap();
                    let prog = rd.read_u32().unwrap();
                    let _pvers = rd.read_u32().unwrap();
                    let proc_id = rd.read_u32().unwrap();

                    let mut resp = Vec::new();
                    xdr_push_u32(&mut resp, xid);
                    xdr_push_u32(&mut resp, RPC_REPLY);
                    xdr_push_u32(&mut resp, 0);
                    xdr_push_u32(&mut resp, 0);
                    xdr_push_u32(&mut resp, 0);
                    xdr_push_u32(&mut resp, 0);

                    match (prog, proc_id) {
                        (MOUNT_PROG, MOUNT_PROC_MNT) => {
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_opaque(&mut resp, b"rootfh");
                        }
                        (NFS_PROG, NFS3_PROC_GETATTR) => {
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_u32(&mut resp, NFS3_FTYPE_DIR);
                            xdr_push_u32(&mut resp, 0o755);
                            xdr_push_u32(&mut resp, 1);
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_u64(&mut resp, 0);
                            resp.extend(std::iter::repeat_n(0u8, 56));
                        }
                        (NFS_PROG, NFS3_PROC_LOOKUP) => {
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_opaque(&mut resp, b"filefh");
                            push_fake_post_op_attr(&mut resp, false, 11);
                        }
                        (NFS_PROG, NFS3_PROC_READDIRPLUS) => {
                            xdr_push_u32(&mut resp, 0);
                            push_fake_post_op_attr(&mut resp, true, 0);
                            xdr_push_u64(&mut resp, 1);
                            xdr_push_u32(&mut resp, 1);
                            xdr_push_u64(&mut resp, 100);
                            xdr_push_string(&mut resp, "hello.txt");
                            xdr_push_u64(&mut resp, 1);
                            push_fake_post_op_attr(&mut resp, false, 11);
                            xdr_push_u32(&mut resp, 1);
                            xdr_push_opaque(&mut resp, b"filefh");
                            xdr_push_u32(&mut resp, 0);
                            xdr_push_u32(&mut resp, 1);
                        }
                        (NFS_PROG, NFS3_PROC_READ) => {
                            xdr_push_u32(&mut resp, 0);
                            push_fake_post_op_attr(&mut resp, false, 11);
                            xdr_push_u32(&mut resp, 11);
                            xdr_push_u32(&mut resp, 1);
                            xdr_push_opaque(&mut resp, b"NFS_V3_DATA");
                        }
                        _ => {
                            xdr_push_u32(&mut resp, 0);
                        }
                    }

                    let out_hdr = (0x8000_0000u32 | (resp.len() as u32)).to_be_bytes();
                    let _ = sock.write_all(&out_hdr).await;
                    let _ = sock.write_all(&resp).await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn nfs_dual_channel_mounted_and_nfsv3_rpc_both_work() {
        let dir = TempDir::new().unwrap();
        let mounted = NfsStorageProvider::from_mount_root(dir.path(), "Lab NFS", false).unwrap();
        mounted
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "/".into(),
                file_name: "note.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"MOUNT_DATA".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        let mlist = mounted
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(mlist.entries[0].name, "note.txt");

        let port = spawn_mock_nfsv3_server().await;
        let rpc = NfsStorageProvider::from_nfsv3(NfsV3Config {
            host: "127.0.0.1".into(),
            export_path: "/export/data".into(),
            nfs_port: port,
            mount_port: port,
            uid: 1000,
            gid: 1000,
        })
        .unwrap();
        let roots = rpc.list_roots().await.unwrap();
        assert_eq!(roots[0].kind, "nfs_export");
        let list = rpc
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(list.entries[0].name, "hello.txt");
        let src = rpc
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "/hello.txt".into(),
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
                assert_eq!(out, b"NFS_V3_DATA");
            }
            _ => panic!("expected ByteStream"),
        }
    }
}
