//! Parent-lifetime binding for supervised child processes.
//!
//! Linux binds children with `PR_SET_PDEATHSIG` at spawn time. The other platforms need their own
//! mechanism so a killed parent never leaves an orphan (for `wacli` an orphan keeps the account
//! `LOCK` and the next start fails with "store is locked"):
//! - Windows: a process-wide Job Object with `KILL_ON_JOB_CLOSE`; the OS closes its handle when
//!   this process dies for any reason and terminates every assigned child.
//! - Other Unix (macOS): no kernel facility exists, so [`reap_orphaned_wacli`] reclaims a stale
//!   re-parented `wacli` holding the account lock when the connector next starts.

use std::path::Path;

/// Bind `child` to this process's lifetime (best effort, never fails the spawn).
pub fn bind_child_to_parent_lifetime(child: &tokio::process::Child) {
    #[cfg(windows)]
    windows_job::assign(child);
    #[cfg(not(windows))]
    let _ = child;
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use std::mem::size_of_val;
    use std::ptr::null;
    use std::sync::OnceLock;

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// Job handle kept open for the whole process lifetime (stored as `usize` to be `Sync`).
    static JOB: OnceLock<Option<usize>> = OnceLock::new();

    fn job_handle() -> Option<usize> {
        *JOB.get_or_init(|| {
            // SAFETY: anonymous job object; the handle intentionally lives until process exit.
            let job = unsafe { CreateJobObjectW(null(), null()) };
            if job.is_null() {
                return None;
            }
            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                    LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: `limits` matches `JobObjectExtendedLimitInformation`.
            let ok = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                    size_of_val(&limits) as u32,
                )
            };
            (ok != 0).then_some(job as usize)
        })
    }

    pub fn assign(child: &tokio::process::Child) {
        let (Some(job), Some(process)) = (job_handle(), child.raw_handle()) else {
            return;
        };
        // SAFETY: both handles are valid; failure (e.g. already in a non-nestable job) is ignored.
        unsafe {
            AssignProcessToJobObject(job as *mut c_void, process as *mut c_void);
        }
    }
}

/// Terminate a stale `wacli` left behind by a killed connector (macOS and other non-Linux Unix).
///
/// `wacli` writes `pid=<n>` into `<store>/LOCK` while it owns the account. The process is only
/// reclaimed when it is really `wacli` and was re-parented to `init` (its connector is gone), so a
/// live connector's `wacli` is never touched.
#[cfg(all(unix, not(target_os = "linux")))]
pub async fn reap_orphaned_wacli(store: &Path) {
    use std::time::Duration;

    let Ok(raw) = std::fs::read_to_string(store.join("LOCK")) else {
        return;
    };
    let Some(pid) = raw
        .lines()
        .find_map(|l| l.strip_prefix("pid="))
        .and_then(|v| v.trim().parse::<libc::pid_t>().ok())
        .filter(|&p| p > 1 && p as u32 != std::process::id())
    else {
        return;
    };
    let Ok(out) = tokio::process::Command::new("/bin/ps")
        .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
        .output()
        .await
    else {
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.trim();
    let mut parts = line.splitn(2, char::is_whitespace);
    let ppid = parts.next().and_then(|v| v.parse::<i32>().ok());
    let comm = parts.next().unwrap_or("").trim();
    let is_wacli = comm.rsplit('/').next() == Some("wacli");
    if ppid != Some(1) || !is_wacli {
        return;
    }
    // SAFETY: signalling a verified orphaned `wacli` process by pid.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    for _ in 0..50 {
        // SAFETY: signal 0 only probes for existence.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // SAFETY: still alive after the grace period.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

/// Linux binds children with `PDEATHSIG` and Windows with a Job Object, so nothing to reclaim.
#[cfg(not(all(unix, not(target_os = "linux"))))]
pub async fn reap_orphaned_wacli(_store: &Path) {}

#[cfg(all(test, windows))]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// Helper entry point: only does work when launched by `run_case` (env marker set).
    #[test]
    fn job_helper() {
        let Ok(mode) = std::env::var("BOTSEAT_JOB_HELPER") else {
            return;
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let child = tokio::process::Command::new("ping")
                .args(["-n", "120", "127.0.0.1"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            if mode == "bind" {
                super::bind_child_to_parent_lifetime(&child);
            }
            println!("GRANDCHILD_PID={}", child.id().unwrap());
            tokio::time::sleep(Duration::from_secs(120)).await;
            drop(child);
        });
    }

    fn pid_alive(pid: u32) -> bool {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    }

    /// Spawn a helper that owns a long-running child, kill the helper hard, report whether the
    /// child survived.
    fn run_case(mode: &str) -> bool {
        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args([
                "process_guard::tests::job_helper",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("BOTSEAT_JOB_HELPER", mode)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(helper.stdout.take().unwrap());
        let pid: u32 = reader
            .lines()
            .map_while(Result::ok)
            // libtest prefixes the first output line with "test <name> ... ", so match by substring.
            .find_map(|l| l.split("GRANDCHILD_PID=").nth(1).map(str::to_owned))
            .expect("helper printed no pid")
            .parse()
            .unwrap();
        assert!(pid_alive(pid), "grandchild must be running before the kill");
        helper.kill().unwrap(); // TerminateProcess: no destructors, no kill_on_drop
        helper.wait().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let alive = pid_alive(pid);
        if alive {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .output();
        }
        alive
    }

    #[test]
    fn bound_child_dies_with_hard_killed_parent_but_unbound_child_survives() {
        assert!(run_case("none"), "control: unbound child should survive");
        assert!(!run_case("bind"), "bound child must die with its parent");
    }
}

#[cfg(all(test, unix, not(target_os = "linux")))]
mod unix_tests {
    use std::process::{Command, Stdio};

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only probes for existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Wait (bounded) until `ps` reports `pid` as a `wacli`, i.e. the copied binary finished exec.
    fn wait_until_listed_as_wacli(pid: i32) {
        for _ in 0..50 {
            let out = Command::new("/bin/ps")
                .args(["-o", "comm=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&out.stdout)
                .trim()
                .ends_with("wacli")
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("fixture process {pid} never showed up as wacli");
    }

    /// Helper entry point: when launched through the copied `wacli` binary it just sleeps.
    #[test]
    fn sleeper() {
        if std::env::var("BOTSEAT_SLEEPER").is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }

    /// Copy of this (signed) test binary named `wacli`, so `ps` reports the expected name.
    fn fake_wacli(dir: &std::path::Path) -> std::path::PathBuf {
        let exe = dir.join("wacli");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        exe
    }

    fn sleeper_command(exe: &std::path::Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.args([
            "process_guard::unix_tests::sleeper",
            "--exact",
            "--test-threads=1",
        ])
        .env("BOTSEAT_SLEEPER", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        cmd
    }

    #[tokio::test]
    async fn reaper_kills_reparented_wacli_but_spares_one_with_a_live_parent() {
        let td = tempfile::tempdir().unwrap();
        let exe = fake_wacli(td.path());
        let store = td.path().join("store");
        std::fs::create_dir_all(&store).unwrap();

        // Live parent (this test process): must never be reclaimed.
        let mut owned = sleeper_command(&exe).spawn().unwrap();
        wait_until_listed_as_wacli(owned.id() as i32);
        std::fs::write(store.join("LOCK"), format!("pid={}\n", owned.id())).unwrap();
        super::reap_orphaned_wacli(&store).await;
        assert!(
            owned.try_wait().unwrap().is_none(),
            "wacli with a live parent was killed"
        );
        let _ = owned.kill();
        let _ = owned.wait();

        // Orphan: the intermediate shell exits, so the process is re-parented to init.
        let mut sh = Command::new("sh");
        sh.args(["-c", "\"$0\" \"$@\" >/dev/null 2>&1 & echo $!"])
            .arg(&exe)
            .args([
                "process_guard::unix_tests::sleeper",
                "--exact",
                "--test-threads=1",
            ])
            .env("BOTSEAT_SLEEPER", "1");
        let out = sh.output().unwrap();
        let pid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        wait_until_listed_as_wacli(pid);
        std::fs::write(store.join("LOCK"), format!("pid={pid}\n")).unwrap();
        assert!(alive(pid), "orphan fixture is not running");
        super::reap_orphaned_wacli(&store).await;
        for _ in 0..30 {
            if !alive(pid) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("orphaned wacli was not reclaimed");
    }
}
