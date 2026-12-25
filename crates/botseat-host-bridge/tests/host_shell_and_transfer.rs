//! Real OS tests for `FP-098` host Shell process-group cancellation/kill-tree, bounded output
//! capture, `O_NOFOLLOW` symlink-escape protection, 256 MiB limit enforcement, and atomic `.part`
//! cleanup on mid-stream revocation.

use std::collections::BTreeMap;
use std::time::Duration;

use botseat_core::host_bridge::{HostShellJobRequest, HostShellJobStatus};
use botseat_host_bridge::{HostFileTransferClient, HostShellJobManager};
use bytes::Bytes;
use futures_util::stream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[tokio::test]
async fn host_shell_executes_bounds_output_and_kills_entire_process_tree_on_revoke() {
    let mid = Uuid::now_v7();
    let mgr = HostShellJobManager::new(mid).with_output_limit(1024);

    // 1. Bounded output capture test
    let j1 = Uuid::now_v7();
    mgr.spawn_job(
        j1,
        &HostShellJobRequest {
            bot_id: "bot-1".into(),
            scope_type: "bot".into(),
            scope_id: "bot-1".into(),
            command: "python3 -c \"print('A' * 4096)\" 2>/dev/null || printf '%0.sA' $(seq 1 4096)"
                .into(),
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(10_000),
            sandbox_policy: None,
        },
    )
    .await
    .unwrap();
    let done = mgr.await_job(j1, 5_000).await.unwrap();
    assert_eq!(done.status, HostShellJobStatus::Completed);
    assert_eq!(done.exit_code, Some(0));
    assert!(done.stdout.len() <= 1024);
    assert!(done.truncated);

    // 2. Real child process tree kill on revocation (`setsid` + `kill(-pgid, SIGKILL)`)
    let tmp = tempfile::tempdir().unwrap();
    let pid_file = tmp.path().join("child.pid");
    let j2 = Uuid::now_v7();
    let cmd = format!("sleep 30 & echo $! > '{}' ; wait", pid_file.display());
    mgr.spawn_job(
        j2,
        &HostShellJobRequest {
            bot_id: "bot-1".into(),
            scope_type: "bot".into(),
            scope_id: "bot-1".into(),
            command: cmd,
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(30_000),
            sandbox_policy: None,
        },
    )
    .await
    .unwrap();

    // Wait for background child PID to be recorded
    let mut child_pid: Option<i32> = None;
    for _ in 0..40 {
        if let Ok(raw) = std::fs::read_to_string(&pid_file)
            && let Ok(p) = raw.trim().parse::<i32>()
        {
            child_pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let child_pid = child_pid.expect("background child sleep process must have written its PID");
    assert_eq!(mgr.active_job_count().await, 1);

    // Revoke! Must kill BOTH shell and descendant `sleep 30` instantaneously!
    let killed = mgr.abort_all(true).await;
    assert_eq!(killed, 1);
    let view = mgr.await_job(j2, 1000).await.unwrap();
    assert_eq!(view.status, HostShellJobStatus::Revoked);

    #[cfg(unix)]
    {
        // Give kernel a brief moment to reap the killed child process
        let mut dead = false;
        for _ in 0..20 {
            let rc = unsafe { libc::kill(child_pid, 0) };
            if rc == -1 {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            dead,
            "Descendant PID {child_pid} MUST be dead after process-group revocation kill"
        );
    }
}

#[tokio::test]
async fn file_transfer_enforces_o_nofollow_limit_and_cleans_part_files_on_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("host-root");
    std::fs::create_dir_all(&root).unwrap();

    let client = HostFileTransferClient::new(Some(root.clone())).with_max_bytes(4096);
    let cancel = CancellationToken::new();

    // 1. Valid streaming read & write with SHA-256 verification
    let src = root.join("hello.bin");
    let payload = vec![0x5Au8; 2048];
    std::fs::write(&src, &payload).unwrap();

    let mut sink = Vec::new();
    let summary = client
        .stream_copy_from_host(&src, &mut sink, &cancel)
        .unwrap();
    assert_eq!(summary.byte_size, 2048);
    assert_eq!(sink, payload);

    let dest = root.join("nested/copy.bin");
    let chunks = vec![
        Ok::<Bytes, String>(Bytes::from(payload[..1024].to_vec())),
        Ok::<Bytes, String>(Bytes::from(payload[1024..].to_vec())),
    ];
    let w_summary = client
        .stream_write_to_host(&dest, stream::iter(chunks), Some(&summary.sha256), &cancel)
        .await
        .unwrap();
    assert_eq!(w_summary.sha256, summary.sha256);
    assert_eq!(std::fs::read(&dest).unwrap(), payload);

    // 2. Oversize stream (> max_bytes) rejected & zero `.part` files left behind
    let too_big_dest = root.join("nested/too_big.bin");
    let big_chunks = vec![
        Ok::<Bytes, String>(Bytes::from(vec![1u8; 3000])),
        Ok::<Bytes, String>(Bytes::from(vec![2u8; 2000])),
    ];
    let err = client
        .stream_write_to_host(&too_big_dest, stream::iter(big_chunks), None, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "file_transfer_too_large");
    assert!(!too_big_dest.exists());
    let leftover_parts: Vec<_> = std::fs::read_dir(root.join("nested"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(
        leftover_parts.is_empty(),
        "No .part files may remain after overflow"
    );

    // 3. Symlink escape blocked (`O_NOFOLLOW`)
    #[cfg(unix)]
    {
        let secret_outside = tmp.path().join("outside-secret.txt");
        std::fs::write(&secret_outside, b"top-secret").unwrap();
        let sym = root.join("escape-link.txt");
        std::os::unix::fs::symlink(&secret_outside, &sym).unwrap();
        let mut sink2 = Vec::new();
        let err = client
            .stream_copy_from_host(&sym, &mut sink2, &cancel)
            .unwrap_err();
        assert_eq!(err.code(), "file_transfer_path_invalid");
        assert!(sink2.is_empty());
    }

    // 4. Mid-stream cancellation immediately cleans `.part` file
    let cancel_now = CancellationToken::new();
    cancel_now.cancel();
    let cancelled_dest = root.join("nested/cancelled.bin");
    let err = client
        .stream_write_to_host(
            &cancelled_dest,
            stream::iter(vec![Ok::<Bytes, String>(Bytes::from_static(b"abc"))]),
            None,
            &cancel_now,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "file_transfer_cancelled");
    assert!(!cancelled_dest.exists());
}

#[tokio::test]
async fn host_shell_with_optional_os_sandbox_policy_confines_writes_and_revokes_tree() {
    let report = botseat_os_sandbox::probe_os_sandbox();
    if !report.available {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("allowed-ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let policy =
        botseat_core::os_sandbox::OsSandboxPolicy::for_workspace(ws.to_string_lossy().to_string());
    let mgr = HostShellJobManager::new(Uuid::now_v7());

    // 1. Inside workspace write succeeds
    let j_ok = Uuid::now_v7();
    #[cfg(unix)]
    let ok_cmd = "printf 'guarded' > ok.txt && cat ok.txt".to_owned();
    #[cfg(windows)]
    let ok_cmd = "echo guarded>ok.txt && type ok.txt".to_owned();
    mgr.spawn_job(
        j_ok,
        &HostShellJobRequest {
            bot_id: "bot-sb".into(),
            scope_type: "bot".into(),
            scope_id: "bot-sb".into(),
            command: ok_cmd,
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(10_000),
            sandbox_policy: Some(policy.clone()),
        },
    )
    .await
    .unwrap();
    let res_ok = mgr.await_job(j_ok, 5_000).await.unwrap();
    assert_eq!(res_ok.status, HostShellJobStatus::Completed);
    assert_eq!(res_ok.stdout.trim(), "guarded");

    // 2. Outside workspace write is rejected by the OS kernel
    let escaped = outside.join("nope.txt");
    #[cfg(unix)]
    let deny_cmd = format!("printf 'bad' > '{}'", escaped.display());
    #[cfg(windows)]
    let deny_cmd = format!("echo bad>\"{}\"", escaped.display());
    let j_deny = Uuid::now_v7();
    mgr.spawn_job(
        j_deny,
        &HostShellJobRequest {
            bot_id: "bot-sb".into(),
            scope_type: "bot".into(),
            scope_id: "bot-sb".into(),
            command: deny_cmd,
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(10_000),
            sandbox_policy: Some(policy.clone()),
        },
    )
    .await
    .unwrap();
    let res_deny = mgr.await_job(j_deny, 5_000).await.unwrap();
    assert_eq!(res_deny.status, HostShellJobStatus::Failed);
    assert!(!escaped.exists());

    // 3. Revocation kills sandboxed background tree cleanly AND descendant actually exits (P0-1)
    let j_kill = Uuid::now_v7();
    #[cfg(unix)]
    let pid_file = ws.join("descendant.pid");
    #[cfg(unix)]
    let kill_cmd = format!("sleep 30 & echo $! > '{}' ; wait", pid_file.display());
    #[cfg(windows)]
    let kill_cmd = "ping -n 30 127.0.0.1 >nul".to_owned();
    mgr.spawn_job(
        j_kill,
        &HostShellJobRequest {
            bot_id: "bot-sb".into(),
            scope_type: "bot".into(),
            scope_id: "bot-sb".into(),
            command: kill_cmd,
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(30_000),
            sandbox_policy: Some(policy),
        },
    )
    .await
    .unwrap();

    #[cfg(unix)]
    let child_pid = {
        let mut found: Option<i32> = None;
        for _ in 0..40 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file)
                && let Ok(p) = raw.trim().parse::<i32>()
            {
                found = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        found.expect("sandboxed descendant sleep process must have written its PID")
    };
    #[cfg(windows)]
    tokio::time::sleep(Duration::from_millis(150)).await;

    assert_eq!(mgr.abort_all(true).await, 1);
    let view = mgr.await_job(j_kill, 2_000).await.unwrap();
    assert_eq!(view.status, HostShellJobStatus::Revoked);

    #[cfg(unix)]
    {
        let mut dead = false;
        for _ in 0..40 {
            let rc = unsafe { libc::kill(child_pid, 0) };
            if rc == -1 {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            dead,
            "Sandboxed descendant PID {child_pid} MUST be terminated by abort_all(true)"
        );
    }
}
