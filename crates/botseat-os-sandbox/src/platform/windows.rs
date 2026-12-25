//! Windows 10/11 zero-WSL, zero-Docker, zero-admin native process sandbox (`Spec 007.2`).
//!
//! Security primitives (all callable by a standard non-administrator user):
//! 1. **Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, optional job memory cap) so timeouts,
//!    cancellations, or revocation terminate the entire descendant process tree instantaneously.
//! 2. **Write-Restricted Token** (`CreateRestrictedToken` with `DISABLE_MAX_PRIVILEGE |
//!    WRITE_RESTRICTED` and standard built-in restricting SID `S-1-5-12` / `NT AUTHORITY\RESTRICTED`):
//!    - Read access remains compatible with system binaries, native toolchains (`cmd.exe`,
//!      `powershell.exe`, `git`, `python`, `node`, `cargo`), and Schannel TLS.
//!    - Write/delete access is kernel-enforced against BOTH the user token and `S-1-5-12`.
//! 3. **Workspace-only NTFS DACL ACE**: uses `SetNamedSecurityInfoW` exclusively on the user-owned
//!    workspace and scratch directories (`.botseat-tmp`, `.botseat-home`) to grant inheritable
//!    write permissions to `S-1-5-12` without requiring elevation.
//! 4. **Environment isolation + cooperative local proxy**: scrubs server secrets, redirects
//!    `USERPROFILE`/`HOME`/`TEMP`/`TMP`/`APPDATA`/`LOCALAPPDATA`, and points `HTTP_PROXY` /
//!    `HTTPS_PROXY` / `ALL_PROXY` to the pure-Rust local proxy when `Allowlist` or `DenyAll` is
//!    configured (honestly reported as `network_enforcement = "proxy_env"`).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::mem::{size_of, size_of_val};
use std::os::windows::io::FromRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};

use botseat_core::CoreError;
use tokio::io::AsyncWriteExt;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, GENERIC_ALL, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    GetSecurityInfo, SE_FILE_OBJECT, SE_WINDOW_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, CreateRestrictedToken, DACL_SECURITY_INFORMATION,
    DISABLE_MAX_PRIVILEGE, GetTokenInformation, OBJECT_INHERIT_ACE, PSID, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_QUERY,
    TokenDefaultDacl, TokenGroups, WRITE_RESTRICTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::StationsAndDesktops::{GetProcessWindowStation, GetThreadDesktop};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    GetCurrentProcess, GetCurrentThreadId, GetExitCodeProcess, INFINITE, OpenProcessToken,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};

use crate::launcher::{OsSandboxSpawnSpec, PreparedSandbox, SandboxedChild};
use crate::probe::OsSandboxProbeReport;

const RESTRICTED_SID_STR: &str = "S-1-5-12";
const WORLD_SID_STR: &str = "S-1-1-0";
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
// FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE
const WORKSPACE_MODIFY_MASK: u32 = 0x0013_01bf;

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    fn into_raw(self) -> HANDLE {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

// SAFETY: Win32 kernel handles are process-wide and safe to transfer across threads.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: handle is owned exclusively by this wrapper.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct LocalAllocPtr<T>(*mut T);

impl<T> Drop for LocalAllocPtr<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer was allocated by Win32 LocalAlloc-family APIs.
            unsafe {
                LocalFree(self.0.cast());
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_sid_from_str(sid_str: &str) -> Result<LocalAllocPtr<c_void>, CoreError> {
    let sid_w = to_wide(sid_str);
    let mut sid: PSID = null_mut();
    // SAFETY: `sid_w` is NUL-terminated; `sid` is freed via `LocalFree` on Drop.
    let ok = unsafe { ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid) };
    if ok == 0 || sid.is_null() {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "ConvertStringSidToSidW({sid_str}) failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(LocalAllocPtr(sid))
}

fn create_restricted_sid() -> Result<LocalAllocPtr<c_void>, CoreError> {
    create_sid_from_str(RESTRICTED_SID_STR)
}

fn query_token_groups_buffer(token: HANDLE) -> Result<Vec<u8>, CoreError> {
    let mut needed: u32 = 0;
    // SAFETY: queries required buffer size for `TokenGroups`.
    unsafe {
        GetTokenInformation(token, TokenGroups, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "GetTokenInformation(TokenGroups) size query failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "GetTokenInformation(TokenGroups) failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(buf)
}

fn find_logon_sid(groups_buf: &[u8]) -> Option<PSID> {
    if groups_buf.len() < size_of::<TOKEN_GROUPS>() {
        return None;
    }
    // SAFETY: buffer was populated by `GetTokenInformation(TokenGroups)`.
    unsafe {
        let groups = &*(groups_buf.as_ptr().cast::<TOKEN_GROUPS>());
        let count = groups.GroupCount as usize;
        let slice = std::slice::from_raw_parts(groups.Groups.as_ptr(), count);
        for entry in slice {
            if (entry.Attributes & SE_GROUP_LOGON_ID) == SE_GROUP_LOGON_ID && !entry.Sid.is_null() {
                return Some(entry.Sid);
            }
        }
    }
    None
}

fn add_sid_to_token_default_dacl(token: HANDLE, restricting_sid: PSID) -> Result<(), CoreError> {
    let mut needed: u32 = 0;
    // SAFETY: queries required buffer size for `TokenDefaultDacl`.
    unsafe {
        GetTokenInformation(token, TokenDefaultDacl, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "GetTokenInformation(TokenDefaultDacl) size query failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenDefaultDacl,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "GetTokenInformation(TokenDefaultDacl) failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    // SAFETY: buffer was populated by `GetTokenInformation(TokenDefaultDacl)`.
    let existing_dacl = unsafe { (*(buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>())).DefaultDacl };
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: restricting_sid.cast(),
        },
    };
    let mut new_dacl: *mut ACL = null_mut();
    // SAFETY: `ea` references `restricting_sid` which outlives this call; `new_dacl` is freed on drop.
    let rc = unsafe { SetEntriesInAclW(1, &ea, existing_dacl, &mut new_dacl) };
    let _dacl_guard = LocalAllocPtr(new_dacl);
    if rc != ERROR_SUCCESS || new_dacl.is_null() {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!("SetEntriesInAclW(TokenDefaultDacl) failed (win32 error {rc})"),
        ));
    }
    let new_default = TOKEN_DEFAULT_DACL {
        DefaultDacl: new_dacl,
    };
    // SAFETY: `new_dacl` remains live across `SetTokenInformation`.
    let ok = unsafe {
        SetTokenInformation(
            token,
            TokenDefaultDacl,
            (&new_default as *const TOKEN_DEFAULT_DACL).cast::<c_void>(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "SetTokenInformation(TokenDefaultDacl) failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(())
}

fn create_write_restricted_token(restricting_sid: PSID) -> Result<OwnedHandle, CoreError> {
    let mut current_token: HANDLE = null_mut();
    let access = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    // SAFETY: opens the calling process's own token (allowed for standard non-admin users).
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut current_token) };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "OpenProcessToken failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let current_token = OwnedHandle::new(current_token).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_unavailable",
            "OpenProcessToken returned null handle",
        )
    })?;

    // Include `S-1-1-0` (`Everyone`) and optional Logon SID (`S-1-5-5-...`) alongside `S-1-5-12`
    // in `SidsToRestrict` so Windows kernel devices (`\Device\Null`, `\Device\Afd`, `\Device\CNG`,
    // CLR/Schannel, WindowStation/Desktop) remain usable by `curl`, `git`, `powershell`, `node`,
    // and `python`, while standard NTFS paths (`C:\`, `C:\Users\*`, `%TEMP%`, `C:\Windows`, etc.)
    // do not grant write to `Everyone` and stay strictly non-writable outside workspace ACEs.
    let world_sid = create_sid_from_str(WORLD_SID_STR)?;
    let groups_buf = query_token_groups_buffer(current_token.raw())?;
    let mut restrict_sids = vec![
        SID_AND_ATTRIBUTES {
            Sid: restricting_sid,
            Attributes: 0,
        },
        SID_AND_ATTRIBUTES {
            Sid: world_sid.0,
            Attributes: 0,
        },
    ];
    if let Some(logon_sid) = find_logon_sid(&groups_buf) {
        restrict_sids.push(SID_AND_ATTRIBUTES {
            Sid: logon_sid,
            Attributes: 0,
        });
    }

    let mut restricted: HANDLE = null_mut();
    // SAFETY: `restrict_sids` entries point to `restricting_sid` and `groups_buf`, both live here.
    let ok = unsafe {
        CreateRestrictedToken(
            current_token.raw(),
            DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
            0,
            null(),
            0,
            null(),
            restrict_sids.len() as u32,
            restrict_sids.as_ptr(),
            &mut restricted,
        )
    };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "CreateRestrictedToken(WRITE_RESTRICTED) failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let restricted = OwnedHandle::new(restricted).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_unavailable",
            "CreateRestrictedToken returned null handle",
        )
    })?;
    // Allow objects created by the sandboxed child itself (process/thread/pipes/events/temp files)
    // to be accessed under `WRITE_RESTRICTED` (`S-1-5-12`), preventing `0xC0000142` during DLL init
    // while keeping all pre-existing files outside the workspace strictly non-writable.
    add_sid_to_token_default_dacl(restricted.raw(), restricting_sid)?;
    Ok(restricted)
}

fn grant_restricted_sid_write_access(dir: &Path, restricting_sid: PSID) -> Result<(), CoreError> {
    let path_w = to_wide(&dir.to_string_lossy());
    let mut old_dacl: *mut ACL = null_mut();
    let mut sd_raw: *mut c_void = null_mut();

    // SAFETY: `path_w` is NUL-terminated; `sd_raw` is freed via `LocalAllocPtr`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_dacl,
            null_mut(),
            &mut sd_raw,
        )
    };
    let _sd_guard = LocalAllocPtr(sd_raw);
    if rc != ERROR_SUCCESS {
        return Err(CoreError::unavailable(
            "os_sandbox_acl_failed",
            format!(
                "GetNamedSecurityInfoW failed on '{}' (win32 error {rc}); ensure workspace is on a local user-owned NTFS volume",
                dir.display()
            ),
        ));
    }

    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: WORKSPACE_MODIFY_MASK,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: restricting_sid.cast(),
        },
    };

    let mut new_dacl: *mut ACL = null_mut();
    // SAFETY: `ea` references `restricting_sid` which outlives this call; `new_dacl` is freed on drop.
    let rc = unsafe { SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl) };
    let _dacl_guard = LocalAllocPtr(new_dacl);
    if rc != ERROR_SUCCESS || new_dacl.is_null() {
        return Err(CoreError::unavailable(
            "os_sandbox_acl_failed",
            format!(
                "SetEntriesInAclW failed on '{}' (win32 error {rc})",
                dir.display()
            ),
        ));
    }

    // SAFETY: `path_w` is NUL-terminated UTF-16 as expected by `SetNamedSecurityInfoW`.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_dacl,
            null_mut(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(CoreError::unavailable(
            "os_sandbox_acl_failed",
            format!(
                "SetNamedSecurityInfoW failed on '{}' (win32 error {rc}); ensure workspace is owned by the current user on an NTFS drive",
                dir.display()
            ),
        ));
    }
    Ok(())
}

fn create_sandbox_job(memory_limit_bytes: Option<u64>) -> Result<OwnedHandle, CoreError> {
    // SAFETY: anonymous job object owned by this handle.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    let job = OwnedHandle::new(raw).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "CreateJobObjectW failed: {}",
                std::io::Error::last_os_error()
            ),
        )
    })?;

    let mut limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let mut job_mem_limit = 0usize;
    if let Some(mem) = memory_limit_bytes {
        limit_flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        job_mem_limit = mem as usize;
    }
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: limit_flags,
            ..Default::default()
        },
        JobMemoryLimit: job_mem_limit,
        ..Default::default()
    };

    // SAFETY: `limits` matches `JobObjectExtendedLimitInformation`.
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
            size_of_val(&limits) as u32,
        )
    };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!(
                "SetInformationJobObject failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(job)
}

fn create_output_pipe() -> Result<(OwnedHandle, OwnedHandle), CoreError> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let mut read_h: HANDLE = null_mut();
    let mut write_h: HANDLE = null_mut();
    // SAFETY: standard anonymous pipe creation.
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, &sa, 0) };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!("CreatePipe failed: {}", std::io::Error::last_os_error()),
        ));
    }
    let read_owned = OwnedHandle::new(read_h).ok_or_else(|| {
        CoreError::unavailable("os_sandbox_spawn_failed", "Null pipe read handle")
    })?;
    let write_owned = OwnedHandle::new(write_h).ok_or_else(|| {
        CoreError::unavailable("os_sandbox_spawn_failed", "Null pipe write handle")
    })?;

    // Ensure the parent's read end is NOT inherited by the sandboxed child.
    let ok = unsafe { SetHandleInformation(read_owned.raw(), HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!(
                "SetHandleInformation failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok((read_owned, write_owned))
}

fn build_unicode_env_block(env: &BTreeMap<String, String>) -> Vec<u16> {
    // Windows requires case-insensitively deduplicated and case-insensitively sorted keys,
    // terminated with a double NUL (P0-2).
    let mut dedup: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (k, v) in env {
        let upper = k.to_ascii_uppercase();
        match dedup.get(&upper) {
            Some((existing_k, _)) if existing_k == &upper && k != &upper => {}
            _ => {
                dedup.insert(upper, (k.clone(), v.clone()));
            }
        }
    }
    if dedup.is_empty() {
        return vec![0, 0];
    }
    let mut block = Vec::new();
    for (_, (k, v)) in dedup {
        let entry = format!("{k}={v}");
        block.extend(entry.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn open_inheritable_nul_read() -> Result<OwnedHandle, CoreError> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let nul_w = to_wide("NUL");
    // SAFETY: opens built-in Windows NUL device for clean EOF stdin in child processes.
    let raw = unsafe {
        CreateFileW(
            nul_w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    OwnedHandle::new(raw).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!(
                "CreateFileW(NUL) failed: {}",
                std::io::Error::last_os_error()
            ),
        )
    })
}

fn spawn_pipe_pump(read_handle: OwnedHandle) -> Box<dyn tokio::io::AsyncRead + Unpin + Send> {
    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    tokio::task::spawn_blocking(move || {
        // SAFETY: transfers ownership of the valid OS pipe handle into `std::fs::File`.
        let mut file = unsafe { File::from_raw_handle(read_handle.into_raw()) };
        let mut buf = [0u8; 8192];
        let rt = tokio::runtime::Handle::current();
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if rt.block_on(writer.write_all(&buf[..n])).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = rt.block_on(writer.shutdown());
    });
    Box::new(reader)
}

pub fn probe() -> OsSandboxProbeReport {
    let sid_res = create_restricted_sid();
    let ok = sid_res
        .as_ref()
        .ok()
        .and_then(|sid| create_write_restricted_token(sid.0).ok())
        .is_some()
        && create_sandbox_job(None).is_ok();

    OsSandboxProbeReport {
        platform: "windows".to_owned(),
        available: ok,
        backend_name: "windows-restricted-token-job".to_owned(),
        network_enforcement: "proxy_env".to_owned(),
        detail: if ok {
            "Windows native sandbox ready (CreateRestrictedToken WRITE_RESTRICTED + NTFS workspace ACE + Job Object; zero WSL/Docker/admin required)".to_owned()
        } else {
            "Windows native sandbox probe failed: CreateRestrictedToken or CreateJobObjectW unavailable".to_owned()
        },
    }
}

pub(crate) struct WindowsChild {
    job: Option<OwnedHandle>,
    process: Option<OwnedHandle>,
}

impl WindowsChild {
    pub async fn wait(&mut self) -> Result<Option<i32>, CoreError> {
        let Some(proc_handle) = self.process.take() else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            // SAFETY: `proc_handle` is a live Win32 process handle owned by this task.
            let wait_res = unsafe { WaitForSingleObject(proc_handle.raw(), INFINITE) };
            if wait_res != WAIT_OBJECT_0 {
                return Err(CoreError::unavailable(
                    "os_sandbox_spawn_failed",
                    format!(
                        "WaitForSingleObject failed: {}",
                        std::io::Error::last_os_error()
                    ),
                ));
            }
            let mut code: u32 = 0;
            let ok = unsafe { GetExitCodeProcess(proc_handle.raw(), &mut code) };
            if ok == 0 {
                return Ok(None);
            }
            Ok(Some(code as i32))
        })
        .await
        .map_err(|e| CoreError::unavailable("os_sandbox_spawn_failed", e.to_string()))?
    }

    pub async fn kill_tree(&mut self) {
        if let Some(job) = self.job.take() {
            // SAFETY: terminates every process in the job object immediately.
            unsafe {
                TerminateJobObject(job.raw(), 1);
            }
        }
        self.process = None;
    }
}

impl Drop for WindowsChild {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            unsafe {
                TerminateJobObject(job.raw(), 1);
            }
        }
    }
}

fn grant_window_object_access(handle: HANDLE, restricting_sid: PSID) {
    if handle.is_null() {
        return;
    }
    let mut old_dacl: *mut ACL = null_mut();
    let mut sd_raw: *mut c_void = null_mut();
    // SAFETY: best-effort DACL update on our own in-memory WindowStation/Desktop handle so
    // `user32.dll` / `conhost` initialize under `WRITE_RESTRICTED` (does not affect filesystem).
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_WINDOW_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_dacl,
            null_mut(),
            &mut sd_raw,
        )
    };
    let _sd_guard = LocalAllocPtr(sd_raw);
    if rc != ERROR_SUCCESS {
        return;
    }
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: restricting_sid.cast(),
        },
    };
    let mut new_dacl: *mut ACL = null_mut();
    let rc = unsafe { SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl) };
    let _dacl_guard = LocalAllocPtr(new_dacl);
    if rc != ERROR_SUCCESS || new_dacl.is_null() {
        return;
    }
    let _ = unsafe {
        SetSecurityInfo(
            handle,
            SE_WINDOW_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_dacl,
            null_mut(),
        )
    };
}

fn ensure_session_window_objects_accessible(restricting_sid: PSID) {
    // SAFETY: returns process-owned WindowStation and current thread Desktop handles (do not close).
    unsafe {
        let winsta = GetProcessWindowStation();
        grant_window_object_access(winsta, restricting_sid);
        let desktop = GetThreadDesktop(GetCurrentThreadId());
        grant_window_object_access(desktop, restricting_sid);
    }
}

pub(crate) fn spawn(
    spec: &OsSandboxSpawnSpec,
    prepared: PreparedSandbox,
) -> Result<SandboxedChild, CoreError> {
    let restricting_sid = create_restricted_sid()?;
    ensure_session_window_objects_accessible(restricting_sid.0);

    // 1. Grant write ACE strictly to the user-owned workspace & scratch directories.
    let mut writable_dirs = vec![
        prepared.paths.workspace_dir.as_str(),
        prepared.paths.sandbox_tmp_dir.as_str(),
        prepared.paths.sandbox_home_dir.as_str(),
    ];
    for extra in &prepared.paths.extra_writable_dirs {
        writable_dirs.push(extra.as_str());
    }
    for d in writable_dirs {
        grant_restricted_sid_write_access(Path::new(d), restricting_sid.0)?;
    }

    // 2. Mint write-restricted token & Job Object.
    let restricted_token = create_write_restricted_token(restricting_sid.0)?;
    let job = create_sandbox_job(spec.policy.memory_limit_bytes)?;

    // 3. Create stdin (NUL) & stdout / stderr pipes.
    let nul_stdin = open_inheritable_nul_read()?;
    let (stdout_read, stdout_write) = create_output_pipe()?;
    let (stderr_read, stderr_write) = create_output_pipe()?;

    // 4. Spawn suspended via `CreateProcessAsUserW` using `cmd.exe /d /s /c <command>`.
    let comspec = prepared
        .env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("COMSPEC"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_owned());
    let mut cmdline_w = to_wide(&format!("\"{comspec}\" /d /s /c \"{}\"", spec.command));
    let app_w = to_wide(&comspec);
    let cwd_w = to_wide(&prepared.paths.cwd);
    let env_block = build_unicode_env_block(&prepared.env);

    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: nul_stdin.raw(),
        hStdOutput: stdout_write.raw(),
        hStdError: stderr_write.raw(),
        ..Default::default()
    };

    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: all wide strings and env block remain live through `CreateProcessAsUserW`.
    let ok = unsafe {
        CreateProcessAsUserW(
            restricted_token.raw(),
            app_w.as_ptr(),
            cmdline_w.as_mut_ptr(),
            null(),
            null(),
            1, // inherit stdin/stdout/stderr handles
            CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),
            cwd_w.as_ptr(),
            &si,
            &mut pi,
        )
    };
    // Close parent's child-side handles immediately so EOF propagates cleanly on child exit.
    drop(nul_stdin);
    drop(stdout_write);
    drop(stderr_write);

    if ok == 0 {
        return Err(CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!(
                "CreateProcessAsUserW failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }

    let proc_handle = OwnedHandle::new(pi.hProcess).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            "CreateProcessAsUserW null process",
        )
    })?;
    let thread_handle = OwnedHandle::new(pi.hThread).ok_or_else(|| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            "CreateProcessAsUserW null thread",
        )
    })?;

    // 5. Assign to Job Object BEFORE resuming the primary thread (Fail-Closed on failure).
    let assigned = unsafe { AssignProcessToJobObject(job.raw(), proc_handle.raw()) };
    if assigned == 0 {
        unsafe {
            TerminateProcess(proc_handle.raw(), 1);
        }
        return Err(CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!(
                "AssignProcessToJobObject failed: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }

    let resumed = unsafe { ResumeThread(thread_handle.raw()) };
    if resumed == u32::MAX {
        unsafe {
            TerminateJobObject(job.raw(), 1);
        }
        return Err(CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!("ResumeThread failed: {}", std::io::Error::last_os_error()),
        ));
    }
    drop(thread_handle);

    let stdout = Some(spawn_pipe_pump(stdout_read));
    let stderr = Some(spawn_pipe_pump(stderr_read));

    Ok(SandboxedChild {
        stdout,
        stderr,
        backend: WindowsChild {
            job: Some(job),
            process: Some(proc_handle),
        },
        _proxy: prepared.proxy,
    })
}
