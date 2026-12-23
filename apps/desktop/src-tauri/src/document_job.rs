//! Execute document jobs only through the native platform sandbox.
#[cfg(target_os = "macos")]
#[path = "document_job/macos.rs"]
mod sandbox;
#[cfg(windows)]
#[path = "document_job/windows.rs"]
mod sandbox;
use crate::{
    error::{DesktopError, DesktopResult},
    window::{MAIN_WINDOW_LABEL, ensure_main_window},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tauri::{Emitter, Manager};
use tokio::{fs, process::Command};

pub const RUNNER_TICK_EVENT: &str = "desktop-job-tick";

/// Drives periodic desktop runner heartbeats from the native Tokio runtime so
/// macOS WKWebView background/occluded timer clamping cannot drop online presence.
pub fn start_runner_ticker(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                let _ = win.emit(RUNNER_TICK_EVENT, ());
            }
        }
    });
}

const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    file_name: String,
    sha256: String,
    #[serde(default)]
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentJob {
    engine: String,
    file_name: String,
    script: String,
    inputs: Vec<Input>,
}

fn fail(message: impl Into<String>) -> DesktopError {
    DesktopError::new("DOCUMENT_JOB_FAILED", message)
}
fn io(err: std::io::Error) -> DesktopError {
    fail(err.to_string())
}

fn validate_name(name: &str) -> DesktopResult<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.len() > 200
        || name.trim() != name
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains(['/', '\\', ':', '*', '?', '<', '>', '"', '|'])
        || name.chars().any(char::is_control)
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.starts_with("LPT") || stem.starts_with("COM"))
            && stem.len() == 4
            && stem.ends_with(|c: char| c.is_ascii_digit())
    {
        return Err(fail("Invalid local file name"));
    }
    Ok(())
}

impl DocumentJob {
    fn validate(&self) -> DesktopResult<()> {
        validate_name(&self.file_name)?;
        if self.inputs.len() > 8
            || self.inputs.iter().map(|i| i.data.len()).sum::<usize>() > LIMIT.div_ceil(3) * 4 + 32
        {
            return Err(fail("Too many or too large inputs"));
        }
        for input in &self.inputs {
            validate_name(&input.file_name)?;
        }
        match self.engine.as_str() {
            "python"
                if !self.script.trim().is_empty()
                    && self.script.len() <= 32768
                    && !self.script.contains('\0') =>
            {
                Ok(())
            }
            "libreoffice"
                if self.inputs.len() == 1
                    && self.script.is_empty()
                    && matches!(
                        self.extension().as_str(),
                        "pdf" | "png" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp"
                    ) =>
            {
                Ok(())
            }
            _ => Err(fail("Unsupported document job")),
        }
    }
    fn extension(&self) -> String {
        self.file_name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }

    async fn execute(&self) -> DesktopResult<Vec<u8>> {
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir_in("/private/tmp").map_err(io)?;
        #[cfg(windows)]
        let temp = tempfile::tempdir().map_err(io)?;
        let cwd = temp.path();
        let output = cwd.join(".output");
        fs::create_dir(&output).await.map_err(io)?;
        let mut total = 0;
        for input in &self.inputs {
            let data = STANDARD
                .decode(&input.data)
                .map_err(|_| fail("Invalid attachment data"))?;
            total += data.len();
            if total > LIMIT || hex::encode(Sha256::digest(&data)) != input.sha256 {
                return Err(fail("Invalid input size or checksum"));
            }
            let path = cwd.join(&input.file_name);
            if path.exists() {
                return Err(fail("Duplicate input name"));
            }
            fs::write(path, data).await.map_err(io)?;
        }
        let (command, result) = if self.engine == "python" {
            let path = output.join(&self.file_name);
            let source = cwd.join(".job.py");
            fs::write(&source, &self.script).await.map_err(io)?;
            let mut cmd = python_command().await?;
            cmd.arg("-I").arg(source).arg(&path);
            (cmd, path)
        } else {
            let profile = url::Url::from_directory_path(cwd.join(".profile"))
                .map_err(|_| fail("Invalid profile path"))?;
            let input = cwd.join(&self.inputs[0].file_name);
            let ext = self.extension();
            let mut cmd = Command::new(
                programs(false)
                    .into_iter()
                    .next()
                    .ok_or_else(|| fail("LibreOffice was not found on this computer"))?,
            );
            cmd.arg(format!("-env:UserInstallation={profile}"))
                .args([
                    "--headless",
                    "--norestore",
                    "--convert-to",
                    &ext,
                    "--outdir",
                ])
                .arg(&output)
                .arg(&input);
            (
                cmd,
                output.join(input.file_name().unwrap()).with_extension(ext),
            )
        };
        sandbox::run(command, cwd, self.engine == "libreoffice").await?;
        let metadata = fs::symlink_metadata(&result)
            .await
            .map_err(|_| fail("No output. Check the conversion format or Python output path."))?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > LIMIT as u64
            || !result
                .canonicalize()
                .map_err(io)?
                .starts_with(cwd.canonicalize().map_err(io)?.join(".output"))
        {
            return Err(fail("Expected one regular output file up to 32 MiB"));
        }
        fs::read(result).await.map_err(io)
    }
}

fn programs(python: bool) -> Vec<PathBuf> {
    let names: &[&str] = match (cfg!(windows), python) {
        (true, true) => &["py.exe", "python.exe"],
        (true, false) => &["soffice.com", "soffice.exe"],
        (false, true) => &["python3"],
        _ => &["soffice"],
    };
    let mut dirs = Vec::new();
    #[cfg(target_os = "macos")]
    dirs.extend(
        [
            "/Applications/LibreOffice.app/Contents/MacOS",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ]
        .map(PathBuf::from),
    );
    #[cfg(windows)]
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
    {
        dirs.push(PathBuf::from(root).join("LibreOffice").join("program"));
    }
    dirs.extend(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute()),
    );
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .filter(|p| Path::is_file(p))
        .collect()
}

async fn python_command() -> DesktopResult<Command> {
    for path in programs(true) {
        if cfg!(windows)
            && path
                .to_string_lossy()
                .to_lowercase()
                .contains("windowsapps")
        {
            continue;
        }
        let mut probe = Command::new(&path);
        if path.file_name().is_some_and(|n| n == "py.exe") {
            probe.arg("-3");
        }
        probe
            .args([
                "-I",
                "-S",
                "-c",
                "import sys; sys.stdout.buffer.write(sys.executable.encode('utf-8')) if sys.version_info.major == 3 else sys.exit(1)",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        probe.creation_flags(0x08000000);
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(4), probe.output()).await
            && output.status.success()
            && let Ok(executable) = String::from_utf8(output.stdout)
            && Path::new(&executable).is_absolute()
            && Path::new(&executable).is_file()
        {
            return Ok(Command::new(executable));
        }
    }
    Err(fail("Python 3 was not found on this computer"))
}

#[tauri::command]
pub async fn document_device_name(window: tauri::WebviewWindow) -> DesktopResult<String> {
    ensure_main_window(&window, "document_device_name")?;
    #[cfg(target_os = "macos")]
    let name = Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .await
        .ok()
        .filter(|result| result.status.success())
        .and_then(|result| String::from_utf8(result.stdout).ok());
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    Ok(name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(std::env::consts::OS)
        .chars()
        .take(128)
        .collect())
}

#[tauri::command]
pub async fn run_document_job(
    window: tauri::WebviewWindow,
    job: DocumentJob,
    automatic_scope: Option<String>,
    prefs: tauri::State<'_, crate::prefs::PrefsStore>,
) -> DesktopResult<tauri::ipc::Response> {
    ensure_main_window(&window, "run_document_job")?;
    if let Some(scope) = automatic_scope
        && !prefs.get().local_computer_control.contains_key(&scope)
    {
        return Err(fail("Local computer control is disabled"));
    }
    job.validate()?;
    Ok(tauri::ipc::Response::new(job.execute().await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_paths_and_windows_devices() {
        for name in [
            "../x.txt",
            "D:\\output.pdf",
            "NUL.txt",
            "a/b",
            "x:y",
            "COM1.md",
            "..",
        ] {
            assert!(validate_name(name).is_err())
        }
    }
    #[tokio::test]
    #[ignore = "Requires installed Python 3 and the system sandbox"]
    async fn sandbox_restricts_file_and_network_access() {
        let outside = tempfile::tempdir().unwrap();
        let canary = outside.path().join("sample.txt");
        std::fs::write(&canary, b"before").unwrap();
        let job = DocumentJob {
            engine: "python".into(),
            file_name: "receipt.txt".into(),
            script: format!(
                r#"import pathlib, socket, sys
other = pathlib.Path({:?})
for op in [other.read_bytes, lambda: other.write_bytes(b'changed'), lambda: socket.socket().bind(('0.0.0.0', 0))]:
    try:
        op()
    except OSError:
        continue
    raise RuntimeError('sandbox boundary missing')
pathlib.Path(sys.argv[1]).write_bytes(b'passed')
"#,
                canary.to_string_lossy()
            ),
            inputs: vec![],
        };
        assert_eq!(job.execute().await.unwrap(), b"passed");
        assert_eq!(std::fs::read(canary).unwrap(), b"before");
    }

    #[tokio::test]
    #[ignore = "Requires installed Python and LibreOffice"]
    async fn real_local_documents() {
        let data = b"hello,world\n1,2\n";
        let mut job = DocumentJob {
            engine: "python".into(),
            file_name: "summary.txt".into(),
            script: "import sys, pathlib\npathlib.Path(sys.argv[1]).write_bytes(pathlib.Path('input.csv').read_bytes())".into(),
            inputs: vec![Input {
                file_name: "input.csv".into(),
                data: STANDARD.encode(data),
                sha256: hex::encode(Sha256::digest(data)),
            }],
        };
        job.validate().unwrap();
        assert_eq!(job.execute().await.unwrap(), data);
        job.engine = "libreoffice".into();
        job.script.clear();
        job.file_name = "summary.pdf".into();
        job.validate().unwrap();
        assert!(job.execute().await.unwrap().starts_with(b"%PDF"));
        job.file_name = "preview.png".into();
        job.validate().unwrap();
        assert!(job.execute().await.unwrap().starts_with(b"\x89PNG"));
        job.inputs[0].sha256.clear();
        assert!(job.execute().await.is_err());
    }
}
