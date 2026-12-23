//! Per-job Windows AppContainer with no capabilities or inherited handles.
use super::{DesktopResult, fail, io};
use std::{
    ffi::c_void,
    mem::{size_of, size_of_val},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        Authorization::ConvertSidToStringSidW,
        FreeSid,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        PSID, SECURITY_CAPABILITIES,
    },
    System::{JobObjects::*, Threading::*},
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn check(ok: i32) -> DesktopResult<()> {
    if ok == 0 {
        return Err(fail(format!(
            "Windows AppContainer: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

struct Container {
    name: Vec<u16>,
    sid: PSID,
}
impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: both values are owned by this successfully created profile.
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}
impl Container {
    fn create() -> DesktopResult<Self> {
        let name = wide(&format!(
            "BotSeat.Document.{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut sid = null_mut();
        // SAFETY: the name is terminated, and no capabilities are passed.
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 {
            return Err(fail(format!("Windows AppContainer unavailable ({hr:#x})")));
        }
        Ok(Self { name, sid })
    }

    fn allow_workspace(&self, cwd: &Path, system: &Path) -> DesktopResult<()> {
        let mut sid_text = null_mut();
        // SAFETY: the SID is live and ConvertSidToStringSidW returns a LocalFree-owned string.
        let sid = unsafe {
            check(ConvertSidToStringSidW(self.sid, &mut sid_text))?;
            let mut len = 0;
            while *sid_text.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, len));
            LocalFree(sid_text.cast());
            text
        };
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new(system.join("System32/icacls.exe"))
            .arg(cwd)
            .args(["/grant", &format!("*{sid}:(OI)(CI)M"), "/T", "/Q"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(io)?;
        if !status.success() {
            return Err(fail(
                "Could not grant AppContainer access to its temporary directory",
            ));
        }
        Ok(())
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct Attributes(Vec<usize>);
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}
impl Attributes {
    fn new() -> DesktopResult<Self> {
        let mut size = 0;
        // SAFETY: first query the required size, then initialize aligned storage.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        unsafe {
            check(InitializeProcThreadAttributeList(
                storage.as_mut_ptr().cast(),
                2,
                0,
                &mut size,
            ))?;
        }
        Ok(Self(storage))
    }
    fn set<T>(&mut self, key: u32, value: &T) -> DesktopResult<()> {
        // SAFETY: both caller-owned values remain live through CreateProcessW.
        unsafe {
            check(UpdateProcThreadAttribute(
                self.0.as_mut_ptr().cast(),
                0,
                key as usize,
                (value as *const T).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            ))
        }
    }
}

fn launch(command: tokio::process::Command, cwd: &Path) -> DesktopResult<()> {
    let cmd = command.as_std();
    let exe = cmd
        .get_program()
        .to_str()
        .ok_or_else(|| fail("Invalid tool path"))?;
    let mut argv = Vec::new();
    for arg in std::iter::once(cmd.get_program()).chain(cmd.get_args()) {
        let arg = arg
            .to_str()
            .filter(|s| !s.contains(['"', '\0']) && !s.ends_with('\\'))
            .ok_or_else(|| fail("Invalid tool argument"))?;
        argv.push(format!("\"{arg}\""));
    }
    let root = std::env::var("SystemRoot").map_err(|_| fail("SystemRoot unavailable"))?;
    let container = Container::create()?;
    container.allow_workspace(cwd, Path::new(&root))?;
    let work = cwd.to_str().ok_or_else(|| fail("Invalid workspace path"))?;
    let env = wide(&format!(
        "LOCALAPPDATA={work}\0PATH={root}\\System32\0SystemRoot={root}\0TEMP={work}\0TMP={work}\0USERPROFILE={work}\0"
    ));
    let mut line = wide(&argv.join(" "));
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: container.sid,
        ..Default::default()
    };
    // SAFETY: anonymous job with no inherited handles. Creation attaches the child atomically.
    let job = Handle(unsafe { CreateJobObjectW(null(), null()) });
    if job.0.is_null() {
        return Err(io(std::io::Error::last_os_error()));
    }
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        check(SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
            size_of_val(&limits) as u32,
        ))?;
    }
    let mut attrs = Attributes::new()?;
    attrs.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
    attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job.0)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attrs.0.as_mut_ptr().cast();
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: all buffers are NUL terminated and live until CreateProcessW returns.
    unsafe {
        check(CreateProcessW(
            wide(exe).as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            env.as_ptr().cast(),
            wide(work).as_ptr(),
            &startup.StartupInfo,
            &mut process,
        ))?;
        let child = Handle(process.hProcess);
        let _thread = Handle(process.hThread);
        match WaitForSingleObject(child.0, 120_000) {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Err(fail("Windows document sandbox timed out")),
            _ => return Err(io(std::io::Error::last_os_error())),
        }
        let mut code = 0;
        check(GetExitCodeProcess(child.0, &mut code))?;
        if code != 0 {
            return Err(fail(format!(
                "Tool exited in Windows AppContainer ({code:#x}). Check its installation and dependencies."
            )));
        }
    }
    Ok(())
}

pub(super) async fn run(
    command: tokio::process::Command,
    cwd: &Path,
    _office: bool,
) -> DesktopResult<()> {
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || launch(command, &cwd))
        .await
        .map_err(|e| fail(e.to_string()))?
}
