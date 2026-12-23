//! Launch the installed tool under a deny-by-default Seatbelt profile.
use super::{DesktopResult, fail, io};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

pub(super) async fn run(command: Command, cwd: &Path, office: bool) -> DesktopResult<()> {
    let tool = command.as_std();
    let program = Path::new(tool.get_program()).canonicalize().map_err(io)?;
    let work = cwd.canonicalize().map_err(io)?;
    let mut profile = include_str!("macos.sb").to_owned();
    if office {
        profile.push_str(include_str!("office.sb"));
    }
    let mut child = Command::new("/usr/bin/sandbox-exec")
        .arg("-D")
        .arg(format!("WORK={}", work.display()))
        .arg("-D")
        .arg(format!("PROGRAM={}", program.display()))
        .arg("-p")
        .arg(profile)
        .arg(&program)
        .args(tool.get_args())
        .current_dir(&work)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &work)
        .env("CFFIXED_USER_HOME", &work)
        .env("TMPDIR", format!("{}/", work.display()))
        .env("SAL_USE_VCLPLUGIN", "svp")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| fail(format!("macOS document sandbox unavailable: {e}")))?;
    let status = tokio::time::timeout(Duration::from_secs(120), child.wait())
        .await
        .map_err(|_| fail("Sandboxed document job timed out"))?
        .map_err(io)?;
    if !status.success() {
        return Err(fail(format!(
            "macOS sandbox could not run the document job ({status}). Check the installed tool and dependencies."
        )));
    }
    Ok(())
}
