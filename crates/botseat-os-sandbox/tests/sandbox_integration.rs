//! Real OS-level integration tests for `botseat-os-sandbox` (`Spec 007.2`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use botseat_core::os_sandbox::{OsSandboxNetworkMode, OsSandboxNetworkPolicy, OsSandboxPolicy};
use botseat_os_sandbox::{OsSandboxLauncher, OsSandboxSpawnSpec, probe_os_sandbox};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn run_sandboxed(spec: &OsSandboxSpawnSpec) -> (Option<i32>, String, String) {
    let mut child = OsSandboxLauncher::new().spawn(spec).await.unwrap();
    let mut out_pipe = child.take_stdout().unwrap();
    let mut err_pipe = child.take_stderr().unwrap();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    });

    let code = child.wait().await.unwrap();
    let stdout = out_task.await.unwrap();
    let stderr = err_task.await.unwrap();
    (code, stdout, stderr)
}

#[tokio::test]
async fn real_os_sandbox_enforces_workspace_write_sensitive_read_and_git_hooks() {
    let report = probe_os_sandbox();
    if !report.available {
        eprintln!(
            "Skipping real OS sandbox test on unavailable host: {}",
            report.detail
        );
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("bot1").join("workspace");
    let outside = root.path().join("outside");
    let secret_dir = root.path().join("fake-ssh");
    let git_hooks = ws.join(".git").join("hooks");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&secret_dir).unwrap();
    std::fs::create_dir_all(&git_hooks).unwrap();
    std::fs::write(secret_dir.join("id_rsa"), "PRIVATE-KEY-DO-NOT-READ").unwrap();

    let mut policy = OsSandboxPolicy::for_workspace(ws.to_string_lossy().to_string());
    policy
        .deny_read_paths
        .push(secret_dir.to_string_lossy().to_string());

    // 1. Writing inside workspace succeeds.
    #[cfg(unix)]
    let inside_cmd = "printf 'hello-sandbox' > inside.txt && cat inside.txt".to_owned();
    #[cfg(windows)]
    let inside_cmd = "echo hello-sandbox>inside.txt && type inside.txt".to_owned();
    let (code, stdout, stderr) = run_sandboxed(&OsSandboxSpawnSpec {
        command: inside_cmd,
        cwd: None,
        extra_env: BTreeMap::new(),
        policy: policy.clone(),
    })
    .await;
    assert_eq!(code, Some(0), "inside write failed: stderr={stderr}");
    assert_eq!(stdout.trim(), "hello-sandbox");
    assert_eq!(
        std::fs::read_to_string(ws.join("inside.txt"))
            .unwrap()
            .trim(),
        "hello-sandbox"
    );

    // 2. Writing outside workspace is denied by the OS kernel.
    let outside_file = outside.join("escaped.txt");
    #[cfg(unix)]
    let outside_cmd = format!("printf 'bad' > '{}'", outside_file.display());
    #[cfg(windows)]
    let outside_cmd = format!("echo bad>\"{}\"", outside_file.display());
    let (code2, _, _) = run_sandboxed(&OsSandboxSpawnSpec {
        command: outside_cmd,
        cwd: None,
        extra_env: BTreeMap::new(),
        policy: policy.clone(),
    })
    .await;
    assert_ne!(code2, Some(0), "outside write must be denied");
    assert!(!outside_file.exists(), "outside file must not be created");

    // 3. Reading sensitive deny_read_paths is denied on Unix (macOS Seatbelt / Linux bwrap).
    #[cfg(unix)]
    {
        let secret_file = secret_dir.join("id_rsa");
        let (code3, stdout3, _) = run_sandboxed(&OsSandboxSpawnSpec {
            command: format!("cat '{}'", secret_file.display()),
            cwd: None,
            extra_env: BTreeMap::new(),
            policy: policy.clone(),
        })
        .await;
        assert_ne!(code3, Some(0), "reading sensitive file must be denied");
        assert!(!stdout3.contains("PRIVATE-KEY-DO-NOT-READ"));

        // 4. Writing to .git/hooks inside workspace is denied.
        let hook_file = git_hooks.join("pre-commit");
        let (code4, _, _) = run_sandboxed(&OsSandboxSpawnSpec {
            command: format!("printf '#!/bin/sh' > '{}'", hook_file.display()),
            cwd: None,
            extra_env: BTreeMap::new(),
            policy: policy.clone(),
        })
        .await;
        assert_ne!(code4, Some(0), "writing .git/hooks must be denied");
        assert!(
            !hook_file.exists(),
            ".git/hooks/pre-commit must not be created"
        );
    }

    // 5. Temp Seatbelt profile cleanup check on macOS.
    #[cfg(target_os = "macos")]
    {
        let tmp_dir = root.path().join("bot1").join(".botseat-tmp");
        let remaining_sb: Vec<_> = std::fs::read_dir(&tmp_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "sb"))
            .collect();
        assert!(
            remaining_sb.is_empty(),
            "temp .sb profiles must be cleaned up"
        );
    }
}

#[tokio::test]
async fn real_os_sandbox_network_deny_all_and_allowlist_proxy_and_kill_tree() {
    let report = probe_os_sandbox();
    if !report.available {
        eprintln!("Skipping real OS sandbox network test: {}", report.detail);
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("bot-net").join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    // Start a tiny local HTTP server to test proxy allow/deny and direct kernel blocking.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nok-resp",
                    )
                    .await;
            });
        }
    });

    #[cfg(unix)]
    let curl_bin = "curl";
    #[cfg(windows)]
    let curl_bin = "curl.exe";

    // 1. DenyAll blocks outbound curl (kernel-enforced on Unix; cooperative blackhole proxy on Windows).
    let mut deny_policy = OsSandboxPolicy::for_workspace(ws.to_string_lossy().to_string());
    deny_policy.network.mode = OsSandboxNetworkMode::DenyAll;
    let (code_deny, _, _) = run_sandboxed(&OsSandboxSpawnSpec {
        command: format!("{curl_bin} -fsS --max-time 2 http://127.0.0.1:{upstream_port}/"),
        cwd: None,
        extra_env: BTreeMap::new(),
        policy: deny_policy,
    })
    .await;
    assert_ne!(code_deny, Some(0), "DenyAll must block outbound curl");

    // 2. Allowlist mode with allow_private_networks=true allows 127.0.0.1 via HTTP_PROXY and
    //    blocks non-allowlisted domains with 403; on macOS direct (--noproxy '*') is ALSO blocked
    //    at the kernel level!
    let mut allow_policy = OsSandboxPolicy::for_workspace(ws.to_string_lossy().to_string());
    allow_policy.network = OsSandboxNetworkPolicy {
        mode: OsSandboxNetworkMode::Allowlist,
        allowed_domains: vec!["127.0.0.1".to_owned()],
        denied_domains: vec![],
        allow_private_networks: true,
    };
    let (code_ok, stdout_ok, stderr_ok) = run_sandboxed(&OsSandboxSpawnSpec {
        command: format!("{curl_bin} -fsS --max-time 5 http://127.0.0.1:{upstream_port}/"),
        cwd: None,
        extra_env: BTreeMap::new(),
        policy: allow_policy.clone(),
    })
    .await;
    assert_eq!(
        code_ok,
        Some(0),
        "allowlisted proxy curl failed: stderr={stderr_ok}"
    );
    assert_eq!(stdout_ok.trim(), "ok-resp");

    let (code_blocked, _, _) = run_sandboxed(&OsSandboxSpawnSpec {
        command: format!("{curl_bin} -fsS --max-time 5 http://not-allowed.invalid/"),
        cwd: None,
        extra_env: BTreeMap::new(),
        policy: allow_policy.clone(),
    })
    .await;
    assert_ne!(
        code_blocked,
        Some(0),
        "non-allowlisted domain must be blocked"
    );

    #[cfg(target_os = "macos")]
    {
        // Bypassing HTTP_PROXY on macOS must be blocked by Seatbelt kernel rules.
        let (code_bypass, _, _) = run_sandboxed(&OsSandboxSpawnSpec {
            command: format!(
                "curl -fsS --noproxy '*' --max-time 2 http://127.0.0.1:{upstream_port}/"
            ),
            cwd: None,
            extra_env: BTreeMap::new(),
            policy: allow_policy,
        })
        .await;
        assert_ne!(
            code_bypass,
            Some(0),
            "direct bypass of local proxy must be blocked by macOS Seatbelt"
        );
    }

    // 3. kill_tree terminates nested child processes promptly (Unix pgid / Windows Job Object).
    let policy_kill = OsSandboxPolicy::for_workspace(ws.to_string_lossy().to_string());
    #[cfg(unix)]
    let kill_cmd = "sleep 30 & sleep 30 & wait".to_owned();
    #[cfg(windows)]
    let kill_cmd = "ping -n 30 127.0.0.1 >nul".to_owned();
    let mut child = OsSandboxLauncher::new()
        .spawn(&OsSandboxSpawnSpec {
            command: kill_cmd,
            cwd: None,
            extra_env: BTreeMap::new(),
            policy: policy_kill,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = Instant::now();
    child.kill_tree().await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "kill_tree must finish promptly"
    );

    server_task.abort();
}
