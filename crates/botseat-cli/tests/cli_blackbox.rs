//! Black-box CLI tests executing the real compiled `botseat` binary, including:
//! - Bilingual `--help` / `--version`, typo suggestion, `--password` rejection
//! - `BOTSEAT_DESKTOP_CLI_PREPARE=1` directory & engine availability handshake (P1-11)
//! - CLI-level Sigstore forgery rejection -> `ASSET_VERIFICATION_FAILED` exit 1 (P0-1)
//! - Real process-level detached `botseat update --json-progress` surviving `SIGKILL` of foreground
//!   and completing + re-attaching (P0-2)
//! - Real process-level `bootstrap --json-progress` live NDJSON streaming & `SIGTERM` rollback (exit 130) (P1-2/P1-3).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use botseat_cli::compose::generate_dual_container_compose;
use botseat_cli::config::atomic::write_atomic_0600;
use botseat_cli::config::env::{default_personal_env, write_env_file};
use botseat_cli::config::manifest::{EngineKind, InstallationManifest};
use botseat_cli::config::paths::InstallationPaths;
use botseat_cli::release::current_platform_cli_asset_name;
use botseat_cli::release::verify::sha256_hex;

fn botseat_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat")
}

#[test]
fn blackbox_version_and_bilingual_help() {
    let ver = Command::new(botseat_bin())
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains("botseat "));

    let en = Command::new(botseat_bin())
        .args(["--language", "en", "--help"])
        .output()
        .expect("run --help en");
    assert!(en.status.success());
    assert!(String::from_utf8_lossy(&en.stdout).contains("Single-binary dual-container"));

    let zh = Command::new(botseat_bin())
        .args(["--language", "zh-CN", "--help"])
        .output()
        .expect("run --help zh");
    assert!(zh.status.success());
    assert!(String::from_utf8_lossy(&zh.stdout).contains("单静态二进制双容器部署与运维工具"));
}

#[test]
fn blackbox_typo_password_and_desktop_prepare_handshake() {
    let typo = Command::new(botseat_bin())
        .args(["--language", "en", "statu"])
        .output()
        .unwrap();
    assert_eq!(typo.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&typo.stderr).contains("status"));

    let pw = Command::new(botseat_bin())
        .args(["account", "update", "--password", "Plaintext123!"])
        .output()
        .unwrap();
    assert_eq!(pw.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&pw.stderr).contains("Plaintext123!"));

    let pw_eq = Command::new(botseat_bin())
        .args(["account", "update", "--password=Plaintext123!"])
        .output()
        .unwrap();
    assert_eq!(pw_eq.status.code(), Some(2));

    // Version mismatch -> exit 3 (`CLI_VERSION_MISMATCH`).
    let mismatch = Command::new(botseat_bin())
        .env("BOTSEAT_DESKTOP_CLI_VERSION", "99.99.99")
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(3));

    // P1-11: `BOTSEAT_DESKTOP_CLI_PREPARE=1` with unavailable engine (empty PATH) -> exit 2 (`ENGINE_UNAVAILABLE`).
    // Windows `CreateProcess` always searches System32 (where `docker.exe` exists on CI runners) regardless of `PATH`.
    #[cfg(unix)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let no_eng = Command::new(botseat_bin())
            .arg("--dir")
            .arg(tmp.path())
            .env("PATH", "/nonexistent-empty-path")
            .env("BOTSEAT_DESKTOP_CLI_VERSION", env!("CARGO_PKG_VERSION"))
            .env("BOTSEAT_DESKTOP_CLI_PREPARE", "1")
            .arg("--version")
            .output()
            .unwrap();
        assert_eq!(no_eng.status.code(), Some(2));

        // With fake ready `docker` in PATH -> exit 0 with executable, directory, and engine metadata.
        let bin_dir = write_fake_docker_script(tmp.path(), 0);
        let prep = Command::new(botseat_bin())
            .arg("--dir")
            .arg(tmp.path())
            .env("PATH", bin_dir.display().to_string())
            .env("BOTSEAT_DESKTOP_CLI_VERSION", env!("CARGO_PKG_VERSION"))
            .env("BOTSEAT_DESKTOP_CLI_PREPARE", "1")
            .arg("--version")
            .output()
            .unwrap();
        assert!(
            prep.status.success(),
            "prepare failed: {}",
            String::from_utf8_lossy(&prep.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&prep.stdout).unwrap();
        assert!(v["executable"].as_str().is_some());
        assert_eq!(v["engine"], "external");
        assert_eq!(v["engineState"], "ready");
    }
}

#[test]
fn blackbox_enterprise_model_guard_exits_2_for_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = InstallationPaths::new(tmp.path().to_path_buf());
    let mut env_map = std::collections::BTreeMap::new();
    env_map.insert(
        "BOTSEAT_SERVER_KIND".to_owned(),
        "enterprise_employee_instance".to_owned(),
    );
    write_env_file(&paths.env_file(), &env_map).unwrap();

    for sub in [
        vec!["provider", "list"],
        vec!["provider", "remove", "openai"],
        vec!["model", "list"],
        vec!["model", "use", "openai", "gpt-4.1"],
    ] {
        let out = Command::new(botseat_bin())
            .arg("--dir")
            .arg(tmp.path())
            .args(&sub)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("enterprise_model_managed_by_hub"));
    }
}

#[test]
fn blackbox_status_is_strictly_readonly_and_returns_expected_exit_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let sentinel = tmp.path().join("sentinel.txt");
    std::fs::write(&sentinel, b"untouched").unwrap();

    let before_entries: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    let json_out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(0));
    let snap: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(snap["stack"]["state"], "not-installed");
    assert_eq!(snap["sandboxProvider"], "docker");

    // Verify bilingual help mentions `--sandbox`
    let help_install = Command::new(botseat_bin())
        .args(["--language", "zh-CN", "help", "install"])
        .output()
        .unwrap();
    assert!(help_install.status.success());
    assert!(String::from_utf8_lossy(&help_install.stdout).contains("--sandbox"));

    let text_out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(text_out.status.code(), Some(2));

    let after_entries: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before_entries, after_entries);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched");
}

#[test]
fn blackbox_bootstrap_invalid_stdin_emits_ndjson_error_event_and_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let mut child = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path())
        .args(["bootstrap", "--json-progress"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&vec![b'a'; 5000])
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"type\":\"stage\"") && stdout.contains("\"status\":\"failed\""),
        "expected failed stage NDJSON on stdout, got: {stdout}"
    );
    assert!(
        stdout.contains("\"type\":\"error\"") && stdout.contains("\"field\":\"stdin\""),
        "expected structured error NDJSON with field=stdin on stdout, got: {stdout}"
    );
}

#[cfg(unix)]
#[test]
fn blackbox_sigstore_forged_bundle_rejected_with_exit_1() {
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = write_fake_docker_script(tmp.path(), 0);

    let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    let compose_path = tmp.path().join("compose.yaml");
    std::fs::write(&compose_path, &compose).unwrap();

    let sums_path = tmp.path().join("SHA256SUMS");
    std::fs::write(
        &sums_path,
        format!("{}  compose.yaml\n", sha256_hex(compose.as_bytes())),
    )
    .unwrap();

    // Forged bundle using untrusted bare `publicKey.rawBytes` (must be rejected with exit 1!).
    let forged_sig_path = tmp.path().join("compose.yaml.sigstore.json");
    std::fs::write(
        &forged_sig_path,
        r#"{"verificationMaterial":{"publicKey":{"rawBytes":"AAAA"},"tlogEntries":[{"logIndex":"1"}]},"messageSignature":{"signature":"AAAA"}}"#,
    )
    .unwrap();

    let out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(tmp.path().join("install"))
        .env("PATH", bin_dir.display().to_string())
        .args([
            "install",
            "--no-setup",
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--checksum-url",
            &format!("file://{}", sums_path.display()),
            "--signature-url",
            &format!("file://{}", forged_sig_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "forged Sigstore bundle must fail with exit 1, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn blackbox_detached_update_survives_foreground_sigkill_and_reattaches() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("install");
    let paths = InstallationPaths::new(install_dir.clone());
    let bin_dir = write_fake_docker_script(tmp.path(), 2);

    // Start a real loopback HTTP health server returning ready for target version `0.9.0`.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let body = r#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    // Seed an existing 0.8.0 installation pointing at the local health server port.
    let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    write_atomic_0600(&paths.compose_file(), compose.as_bytes()).unwrap();
    let env_map = default_personal_env(
        "0.8.0",
        port,
        4 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        4,
    );
    write_env_file(&paths.env_file(), &env_map).unwrap();
    let mut manifest = InstallationManifest::new(
        "0.8.0",
        "jingyi0605/BotSeat",
        "https://example.com/compose.yaml",
        "botseat",
        EngineKind::External,
    );
    manifest.owner_username = Some("alice".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();

    let new_compose_path = tmp.path().join("release-0.9.0.yaml");
    std::fs::write(&new_compose_path, &compose).unwrap();

    let mut path_env = bin_dir.display().to_string();
    if let Ok(orig) = std::env::var("PATH") {
        path_env = format!("{path_env}:{orig}");
    }

    // 1. Spawn real `botseat update --json-progress`.
    let mut child = Command::new(botseat_bin())
        .arg("--dir")
        .arg(&install_dir)
        .env("PATH", &path_env)
        .args([
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("file://{}", new_compose_path.display()),
            "--allow-unsigned",
            "--json-progress",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // 2. Read the FIRST real-time streamed `@@BOTSEAT_UPDATE@@` line while update is mid-flight!
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    let n = reader.read_line(&mut first_line).unwrap();
    assert!(n > 0, "expected real-time streamed progress line");
    assert!(
        first_line.starts_with("@@BOTSEAT_UPDATE@@"),
        "unexpected line: {first_line}"
    );

    // 3. SIGKILL the foreground process mid-flight!
    let fg_pid = child.id();
    child.kill().unwrap();
    let _ = child.wait();

    // 4. Re-attach via a SECOND `botseat update --json-progress` (or wait for detached worker to complete).
    let reattach = Command::new(botseat_bin())
        .arg("--dir")
        .arg(&install_dir)
        .env("PATH", &path_env)
        .args([
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("file://{}", new_compose_path.display()),
            "--allow-unsigned",
            "--json-progress",
        ])
        .output()
        .unwrap();
    assert!(
        reattach.status.success(),
        "reattach failed: {}",
        String::from_utf8_lossy(&reattach.stderr)
    );

    // 5. Verify detached worker PID != foreground PID AND manifest reached 0.9.0 with complete state!
    let final_state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(paths.update_state_file()).unwrap()).unwrap();
    assert_eq!(final_state["status"], "complete");
    assert_ne!(
        final_state["workerPid"].as_u64(),
        Some(fg_pid as u64),
        "workerPid must belong to the detached background process, not killed foreground"
    );
    let updated_manifest = InstallationManifest::read(&paths.manifest_file()).unwrap();
    assert_eq!(updated_manifest.version, "0.9.0");
}

#[cfg(unix)]
#[test]
fn blackbox_bootstrap_sigterm_cancels_rolls_back_and_exits_130() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("fresh-bootstrap");
    let bin_dir = write_fake_docker_script(tmp.path(), 5);

    let compose_path = tmp.path().join("compose.yaml");
    std::fs::write(
        &compose_path,
        generate_dual_container_compose("ghcr.io/jingyi0605"),
    )
    .unwrap();

    let free_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let mut path_env = bin_dir.display().to_string();
    if let Ok(orig) = std::env::var("PATH") {
        path_env = format!("{path_env}:{orig}");
    }

    let mut child = Command::new(botseat_bin())
        .arg("--dir")
        .arg(&install_dir)
        .env("PATH", &path_env)
        .args([
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--api-port",
            &free_port.to_string(),
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let payload = serde_json::json!({
        "schemaVersion": 1,
        "owner": { "username": "alice_sig", "password": "StrongPassword#2026" }
    });
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    drop(child.stdin.take());

    // Read real-time NDJSON events until `pull` stage starts (proving real-time streaming!).
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut streamed = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        if n == 0 {
            break;
        }
        streamed.push_str(&line);
        if line.contains("\"stage\":\"pull\"") && line.contains("\"status\":\"started\"") {
            // Send SIGTERM to running bootstrap process mid-pull!
            unsafe {
                libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
            }
            break;
        }
    }
    // Drain remaining NDJSON events emitted during signal rollback.
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
    streamed.push_str(&rest);

    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(130),
        "SIGTERM must exit 130; streamed:\n{streamed}"
    );
    assert!(streamed.contains("\"code\":\"CANCELLED\""));
    assert!(!streamed.contains("StrongPassword#2026"));
    // Fresh installation files must be rolled back!
    assert!(!install_dir.join("installation.json").exists());
    assert!(!install_dir.join(".env").exists());
}

#[cfg(unix)]
#[test]
fn blackbox_update_cli_self_upgrade_stages_verifies_and_promotes_target() {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("cli-self-upgrade-install");
    let paths = InstallationPaths::new(install_dir.clone());
    std::fs::create_dir_all(&install_dir).unwrap();

    // 1. Create a fake "old" target botseat executable and verify it reports 0.1.0.
    let target_bin = tmp.path().join("fake-botseat-target");
    std::fs::write(&target_bin, "#!/bin/sh\necho \"botseat 0.1.0\"\n").unwrap();
    std::fs::set_permissions(&target_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let old_ver = Command::new(&target_bin).arg("--version").output().unwrap();
    assert!(old_ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&old_ver.stdout).trim(),
        "botseat 0.1.0"
    );

    // 2. Prepare new executable bytes (0.9.0), new compose.yaml, and real SHA256SUMS.
    let new_cli_bytes = b"#!/bin/sh\necho \"botseat 0.9.0\"\n".to_vec();
    let new_compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    let asset_name = current_platform_cli_asset_name();
    let sums_body = format!(
        "{}  compose.yaml\n{}  {asset_name}\n",
        sha256_hex(new_compose.as_bytes()),
        sha256_hex(&new_cli_bytes),
    );

    // 3. Spin up local loopback HTTP server serving /api/v0/health, /compose.yaml, /SHA256SUMS, and /botseat-new.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let new_cli_clone = new_cli_bytes.clone();
    let new_compose_clone = new_compose.clone();
    let sums_clone = sums_body.clone();
    let server_handle = std::thread::spawn(move || {
        listener.set_nonblocking(false).unwrap();
        for _ in 0..30 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let (content_type, body): (&str, Vec<u8>) = match path {
                "/api/v0/health" => (
                    "application/json",
                    br#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#.to_vec(),
                ),
                "/botseat-new" => ("application/octet-stream", new_cli_clone.clone()),
                "/SHA256SUMS" => ("text/plain", sums_clone.as_bytes().to_vec()),
                "/compose.yaml" => ("text/yaml", new_compose_clone.as_bytes().to_vec()),
                _ => ("text/plain", b"not found".to_vec()),
            };
            let status = if matches!(
                path,
                "/api/v0/health" | "/botseat-new" | "/SHA256SUMS" | "/compose.yaml"
            ) {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            if path == "/__stop" {
                break;
            }
        }
    });

    // 4. Initialize existing 0.1.0 installation pointing at the mock server port.
    let mut env_map = default_personal_env(
        "0.1.0",
        port,
        4 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        4,
    );
    env_map.insert("BOTSEAT_DB_MODE".to_owned(), "embedded".to_owned());
    write_env_file(&paths.env_file(), &env_map).unwrap();
    write_atomic_0600(&paths.compose_file(), new_compose.as_bytes()).unwrap();
    let mut manifest = InstallationManifest::new(
        "0.1.0",
        "jingyi0605/BotSeat",
        format!("http://127.0.0.1:{port}/compose.yaml"),
        "botseat",
        EngineKind::External,
    );
    manifest.owner_username = Some("alice".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();

    let bin_dir = write_fake_docker_script(tmp.path(), 0);
    let mut path_env = bin_dir.display().to_string();
    if let Ok(orig) = std::env::var("PATH") {
        path_env = format!("{path_env}:{orig}");
    }

    // 5. Run real `botseat update` end-to-end (download -> SHA-256 verify -> stage -> health verify -> promote).
    let out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(&install_dir)
        .env("PATH", &path_env)
        .env(
            "BOTSEAT_CLI_UPDATE_URL",
            format!("http://127.0.0.1:{port}/botseat-new"),
        )
        .env("BOTSEAT_CLI_UPDATE_TARGET", &target_bin)
        .args([
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("http://127.0.0.1:{port}/compose.yaml"),
            "--checksum-url",
            &format!("http://127.0.0.1:{port}/SHA256SUMS"),
            "--allow-unsigned",
            "--json-progress",
        ])
        .output()
        .unwrap();

    // Stop mock server cleanly.
    let _ = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .and_then(|mut s| s.write_all(b"GET /__stop HTTP/1.1\r\nHost: localhost\r\n\r\n"));
    let _ = server_handle.join();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "CLI self-upgrade update failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("\"phase\":\"updating-cli\""),
        "expected updating-cli phase in progress output:\n{stdout}"
    );
    assert!(
        stdout.contains("Promoting staged BotSeat CLI binary"),
        "expected CLI promotion event after health verification:\n{stdout}"
    );
    assert!(
        stdout.contains("\"phase\":\"complete\""),
        "expected complete phase:\n{stdout}"
    );

    // 6. Verify target binary contents AND executed --version output atomically switched to 0.9.0!
    assert_eq!(std::fs::read(&target_bin).unwrap(), new_cli_bytes);
    let new_ver = Command::new(&target_bin).arg("--version").output().unwrap();
    assert!(new_ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&new_ver.stdout).trim(),
        "botseat 0.9.0"
    );
    assert!(
        !install_dir.join("botseat-cli-staged-0.9.0").exists(),
        "staged CLI binary must be moved into place without leaving orphan file"
    );
    let updated_manifest = InstallationManifest::read(&paths.manifest_file()).unwrap();
    assert_eq!(updated_manifest.version, "0.9.0");
}

#[cfg(unix)]
#[test]
fn blackbox_update_cli_handoff_executes_staged_new_cli_before_compose_download() {
    use botseat_cli::compose::generate_dual_container_compose;
    use botseat_cli::config::atomic::write_atomic_0600;
    use botseat_cli::config::env::{default_personal_env, write_env_file};
    use botseat_cli::config::manifest::{EngineKind, InstallationManifest};
    use botseat_cli::config::paths::InstallationPaths;
    use botseat_cli::release::current_platform_cli_asset_name;
    use botseat_cli::release::verify::sha256_hex;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("handoff-install");
    let paths = InstallationPaths::new(install_dir.clone());
    let target_bin = tmp.path().join("bin").join("botseat");
    std::fs::create_dir_all(target_bin.parent().unwrap()).unwrap();
    std::fs::write(&target_bin, b"#!/bin/sh\necho 'botseat 0.1.0'\n").unwrap();
    let handoff_marker = tmp.path().join("handoff-marker.txt");

    // 1. Build a staged CLI wrapper that behaves like a real 0.9.0 `botseat` binary:
    //    - `--version` prints `botseat 0.9.0`
    //    - `__update-worker --help` advertises `--job-id`
    //    - `__update-worker` records proof of handoff and delegates to the compiled `botseat_bin()`.
    let real_botseat = botseat_bin();
    let new_cli_script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "botseat 0.9.0"
  exit 0
fi
if [ "$1" = "__update-worker" ] && [ "$2" = "--help" ]; then
  echo "Usage: botseat __update-worker --job-id <JOB_ID>"
  exit 0
fi
printf 'HANDOFF_EXEC=%s\nSOURCE=%s\nTARGET=%s\nVERSION=%s\nJOB=%s\n' \
  "$0" "$BOTSEAT_CLI_UPDATE_SOURCE" "$BOTSEAT_CLI_UPDATE_TARGET" "$BOTSEAT_CLI_UPDATE_VERSION" "$BOTSEAT_UPDATE_WORKER_JOB" \
  > "{marker}"
exec "{real_bin}" "$@"
"#,
        marker = handoff_marker.display(),
        real_bin = real_botseat,
    );
    let new_cli_bytes = new_cli_script.into_bytes();
    let new_compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    let asset_name = current_platform_cli_asset_name().to_owned();
    let sha_sums = format!(
        "{}  {}\n{}  compose.yaml\n",
        sha256_hex(&new_cli_bytes),
        asset_name,
        sha256_hex(new_compose.as_bytes())
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let cli_srv = new_cli_bytes.clone();
    let sums_srv = sha_sums.into_bytes();
    let compose_srv = new_compose.clone().into_bytes();
    let asset_path = format!("/{asset_name}");
    let server_handle = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let Ok(n) = stream.read(&mut buf) else {
                continue;
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (content_type, body): (&str, Vec<u8>) = match path {
                "/api/v0/health" => (
                    "application/json",
                    br#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#.to_vec(),
                ),
                "/SHA256SUMS" => ("text/plain", sums_srv.clone()),
                "/compose.yaml" => ("text/yaml", compose_srv.clone()),
                p if p == asset_path => ("application/octet-stream", cli_srv.clone()),
                _ => ("text/plain", b"not found".to_vec()),
            };
            let status = if path == "/api/v0/health"
                || path == "/SHA256SUMS"
                || path == "/compose.yaml"
                || path == asset_path
            {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            if path == "/__stop" {
                break;
            }
        }
    });

    let mut env_map = default_personal_env(
        "0.1.0",
        port,
        4 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        4,
    );
    env_map.insert("BOTSEAT_DB_MODE".to_owned(), "embedded".to_owned());
    write_env_file(&paths.env_file(), &env_map).unwrap();
    write_atomic_0600(&paths.compose_file(), new_compose.as_bytes()).unwrap();
    let mut manifest = InstallationManifest::new(
        "0.1.0",
        "jingyi0605/BotSeat",
        format!("http://127.0.0.1:{port}/compose.yaml"),
        "botseat",
        EngineKind::External,
    );
    manifest.owner_username = Some("alice".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();

    let bin_dir = write_fake_docker_script(tmp.path(), 0);
    let mut path_env = bin_dir.display().to_string();
    if let Ok(orig) = std::env::var("PATH") {
        path_env = format!("{path_env}:{orig}");
    }

    let out = Command::new(botseat_bin())
        .arg("--dir")
        .arg(&install_dir)
        .env("PATH", &path_env)
        .env(
            "BOTSEAT_RELEASE_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .env("BOTSEAT_CLI_UPDATE_TARGET", &target_bin)
        .args([
            "update",
            "--version",
            "0.9.0",
            "--allow-unsigned",
            "--json-progress",
        ])
        .output()
        .unwrap();

    let _ = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .and_then(|mut s| s.write_all(b"GET /__stop HTTP/1.1\r\nHost: localhost\r\n\r\n"));
    let _ = server_handle.join();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "CLI handoff update failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        handoff_marker.is_file(),
        "expected staged new CLI to execute via handoff before compose download"
    );
    let marker_text = std::fs::read_to_string(&handoff_marker).unwrap();
    assert!(
        marker_text.contains("botseat-cli-staged-0.9.0"),
        "handoff marker should record staged CLI path:\n{marker_text}"
    );
    assert!(
        marker_text.contains("VERSION=0.9.0"),
        "handoff marker should record target version:\n{marker_text}"
    );
    assert!(
        stdout.contains("\"phase\":\"complete\""),
        "foreground follower must follow handed-off worker to completion:\n{stdout}"
    );
    assert_eq!(std::fs::read(&target_bin).unwrap(), new_cli_bytes);
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .version,
        "0.9.0"
    );
}

#[cfg(unix)]
fn write_fake_docker_script(base: &std::path::Path, pull_sleep_secs: u32) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = base.join("fake-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let script_path = dir.join("docker");
    let script = format!(
        r#"#!/bin/sh
case "$*" in
  *"info --format"*)
    echo "29.0.0|2|17179869184|8"
    exit 0
    ;;
  *"compose version --short"*)
    echo "v2.30.0"
    exit 0
    ;;
  *"pull"*)
    if [ "{pull_sleep_secs}" -gt 0 ]; then
      sleep {pull_sleep_secs}
    fi
    exit 0
    ;;
  *"pg_dump"*)
    echo "-- pg_dump output"
    echo "SELECT 1;"
    exit 0
    ;;
  *"images -q"*)
    echo "sha256:worker01"
    echo "sha256:computer01"
    exit 0
    ;;
  *"volume ls"*)
    echo "botseat_worker_pg"
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
"#
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}
