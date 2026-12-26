//! Personal-account Signal native persistent connector (`Spec 010.7`).
//!
//! Wraps pinned unmodified upstream `AsamK/signal-cli v0.14.10` in pure Rust (zero Bun dependency)
//! with:
//! - QR device linking reusing BotSeat's device-link state machine & local PNG QR renderer
//! - Ordinary message collection (excluding disappearing & view-once messages)
//! - Bounded paginated `list_contacts` and `list_groups`
//! - Idempotent `send_message` keyed by `requestId` (durably records `unknown` before RPC and
//!   never auto-retries uncertain outcomes)
//! - Small attachment retrieval (`read_attachment`, ≤75,000-char encoded cap)
//! - Durable new-message wake event queue + concurrent `signal_poll_events` long-polling

pub mod directory;
pub mod inbound_events;
pub mod release;
pub mod rpc;
pub mod server;
pub mod service;
pub mod store;
pub mod tools;

pub use directory::directory_page;
pub use inbound_events::{IncomingSignalEvent, SignalInboundEvents};
pub use release::{
    RECOMMENDED_SIGNAL_CLI_VERSION, SIGNAL_GLIBC_REQUIRED_CODE, SignalLaunchSpec,
    ensure_signal_host_compatible, is_musl_without_glibc, is_musl_without_glibc_for,
    recommended_signal_cli_version, resolve_signal_cli_override_env, resolve_signal_launch_spec,
    resolve_signal_managed_runtime_env, resolve_signal_managed_runtime_env_with_host_check,
    signal_runtime_assets,
};
pub use rpc::{RealSignalRpc, SignalReceiveCallback, SignalRpcBackend, SignalRpcFactory};
pub use server::{run_signal_stdio_server, serve_signal_over_stdio};
pub use service::{SignalSendDestination, SignalService};
pub use store::{AttachmentLookup, SendOutcome, SignalAccount, SignalStore, StoredAttachment};
pub use tools::{MAX_SIGNAL_TOOL_RESPONSE_CHARS, dispatch_signal_tool, signal_tool_descriptors};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use botseat_core::CoreError;
    use botseat_core::plugin_triggers::plugin_account_key;
    use serde_json::{Value, json};
    use tokio::sync::{Mutex, watch};

    use super::*;

    struct MockSignalRpc {
        linked: Arc<AtomicBool>,
        send_calls: Arc<AtomicUsize>,
        fail_next_send_timeout: Arc<AtomicBool>,
        unregister_called: Arc<AtomicBool>,
        receive_cb: SignalReceiveCallback,
        connected: AtomicBool,
        exit_tx: watch::Sender<bool>,
        exit_rx: watch::Receiver<bool>,
        attachment_payload: Mutex<String>,
    }

    impl MockSignalRpc {
        fn new(
            linked: Arc<AtomicBool>,
            send_calls: Arc<AtomicUsize>,
            fail_next_send_timeout: Arc<AtomicBool>,
            unregister_called: Arc<AtomicBool>,
            receive_cb: SignalReceiveCallback,
        ) -> Arc<Self> {
            let (exit_tx, exit_rx) = watch::channel(false);
            Arc::new(Self {
                linked,
                send_calls,
                fail_next_send_timeout,
                unregister_called,
                receive_cb,
                connected: AtomicBool::new(true),
                exit_tx,
                exit_rx,
                attachment_payload: Mutex::new("SGVsbG8gYXR0YWNobWVudA==".to_owned()),
            })
        }
    }

    #[async_trait]
    impl SignalRpcBackend for MockSignalRpc {
        async fn request(
            &self,
            method: &str,
            params: Value,
            _timeout: Duration,
        ) -> Result<Value, CoreError> {
            match method {
                "version" => Ok(json!({ "version": "0.14.10" })),
                "listAccounts" => {
                    if self.linked.load(Ordering::SeqCst) {
                        Ok(json!([{ "aci": "self-aci-001", "number": "+15550009999" }]))
                    } else {
                        Ok(json!([]))
                    }
                }
                "subscribeReceive" => Ok(json!({})),
                "startLink" => Ok(json!({
                    "deviceLinkUri": "sgnl://linkdevice?uuid=test-uuid-123&pub_key=testPubKeyBase64"
                })),
                "finishLink" => {
                    self.linked.store(true, Ordering::SeqCst);
                    Ok(json!({ "number": "+15550009999" }))
                }
                "listContacts" => Ok(json!([
                    { "uuid": "bob-aci-2", "number": "+15550002222", "name": "Bob" },
                    { "uuid": "alice-aci-1", "number": "+15550001111", "name": "Alice" }
                ])),
                "listGroups" => Ok(json!([
                    { "id": "grp-xyz==", "name": "Project Team" }
                ])),
                "send" => {
                    self.send_calls.fetch_add(1, Ordering::SeqCst);
                    if self.fail_next_send_timeout.swap(false, Ordering::SeqCst) {
                        return Err(CoreError::unavailable(
                            "signal_rpc_timeout",
                            "Signal request timed out. A send may have succeeded. Reuse its requestId to inspect the recorded outcome.",
                        ));
                    }
                    Ok(json!({ "timestamp": 1700000123456i64, "echo": params }))
                }
                "getAttachment" => {
                    let data = self.attachment_payload.lock().await.clone();
                    Ok(json!({ "data": data }))
                }
                "unregister" => {
                    self.unregister_called.store(true, Ordering::SeqCst);
                    Ok(json!({}))
                }
                other => Err(CoreError::unavailable(
                    "mock_unknown_method",
                    format!("Unknown mock method {other}"),
                )),
            }
        }

        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::Acquire)
        }

        fn exit_receiver(&self) -> watch::Receiver<bool> {
            self.exit_rx.clone()
        }

        async fn close(&self) {
            self.connected.store(false, Ordering::Release);
            let _ = self.exit_tx.send(true);
        }
    }

    #[tokio::test]
    async fn full_signal_lifecycle_qr_idempotent_send_attachment_and_wake_events() {
        let td = tempfile::tempdir().unwrap();
        let store = Arc::new(SignalStore::open(td.path()).unwrap());
        let inbound = Arc::new(SignalInboundEvents::open(td.path()).unwrap());
        let linked = Arc::new(AtomicBool::new(false));
        let send_calls = Arc::new(AtomicUsize::new(0));
        let fail_timeout = Arc::new(AtomicBool::new(false));
        let unregister_called = Arc::new(AtomicBool::new(false));
        let last_rpc: Arc<std::sync::Mutex<Option<Arc<MockSignalRpc>>>> =
            Arc::new(std::sync::Mutex::new(None));

        let linked_f = Arc::clone(&linked);
        let send_f = Arc::clone(&send_calls);
        let timeout_f = Arc::clone(&fail_timeout);
        let unreg_f = Arc::clone(&unregister_called);
        let last_f = Arc::clone(&last_rpc);

        let factory: SignalRpcFactory = Arc::new(move |cb| {
            let rpc = MockSignalRpc::new(
                Arc::clone(&linked_f),
                Arc::clone(&send_f),
                Arc::clone(&timeout_f),
                Arc::clone(&unreg_f),
                cb,
            );
            *last_f.lock().unwrap() = Some(Arc::clone(&rpc));
            Ok(rpc as Arc<dyn SignalRpcBackend>)
        });

        let ak = plugin_account_key("sig-test-conn-1");
        let svc = SignalService::new(store, inbound, ak.clone(), factory);

        // 1. Start QR linking -> produces valid local PNG Data URL
        let started = dispatch_signal_tool(&svc, "start_link", &json!({}))
            .await
            .unwrap();
        let start_json: Value =
            serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(
            start_json["qrCodeDataUrl"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let sid = start_json["sessionId"].as_str().unwrap().to_owned();

        // 2. Finish link in background -> signal_status converges to linked=true
        let fin = dispatch_signal_tool(&svc, "finish_link", &json!({ "sessionId": sid }))
            .await
            .unwrap();
        let fin_json: Value =
            serde_json::from_str(fin["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(fin_json["pending"], json!(true));
        let mut status_json = Value::Null;
        for _ in 0..20 {
            let status_res = dispatch_signal_tool(&svc, "signal_status", &json!({}))
                .await
                .unwrap();
            status_json =
                serde_json::from_str(status_res["content"][0]["text"].as_str().unwrap()).unwrap();
            if status_json["linked"] == json!(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(status_json["linked"], json!(true));
        assert_eq!(status_json["subscriptionAccountKey"], json!(ak));

        // 3. Bot-visible connection_status returns subscriptionAccountKey without QR secrets
        let conn_st = dispatch_signal_tool(&svc, "connection_status", &json!({}))
            .await
            .unwrap();
        let conn_st_json: Value =
            serde_json::from_str(conn_st["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(conn_st_json["linked"], json!(true));
        assert_eq!(conn_st_json["subscriptionAccountKey"], json!(ak));
        assert!(conn_st_json.get("challenge").is_none());

        // 4. List contacts and groups
        let contacts = dispatch_signal_tool(&svc, "list_contacts", &json!({}))
            .await
            .unwrap();
        let contacts_json: Value =
            serde_json::from_str(contacts["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(contacts_json["contacts"][0]["uuid"], json!("alice-aci-1"));

        let groups = dispatch_signal_tool(&svc, "list_groups", &json!({}))
            .await
            .unwrap();
        let groups_json: Value =
            serde_json::from_str(groups["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(groups_json["groups"][0]["id"], json!("grp-xyz=="));

        // 5. Simulate incoming group message with attachment -> collected AND emitted for wake
        let rpc_handle = last_rpc.lock().unwrap().clone().unwrap();
        (rpc_handle.receive_cb)(json!({
            "account": "+15550009999",
            "envelope": {
                "sourceUuid": "alice-aci-1",
                "dataMessage": {
                    "timestamp": 1700000200000i64,
                    "message": "Check attached report",
                    "groupInfo": { "groupId": "grp-xyz==" },
                    "attachments": [
                        { "id": "att-report-1", "contentType": "text/plain", "filename": "report.txt", "size": 16 }
                    ]
                }
            }
        }));
        svc.flush_pending_inbound().await;

        let msgs =
            dispatch_signal_tool(&svc, "list_messages", &json!({ "chat": "group:grp-xyz==" }))
                .await
                .unwrap();
        let msgs_json: Value =
            serde_json::from_str(msgs["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(msgs_json["messages"].as_array().unwrap().len(), 1);
        let msg_id = msgs_json["messages"][0]["id"].as_str().unwrap().to_owned();

        // Read small attachment succeeds; oversized attachment rejected > 75,000 chars
        let att = dispatch_signal_tool(
            &svc,
            "read_attachment",
            &json!({ "messageId": msg_id, "attachmentId": "att-report-1" }),
        )
        .await
        .unwrap();
        assert!(
            att["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("SGVsbG8")
        );

        *rpc_handle.attachment_payload.lock().await = "A".repeat(80_000);
        let too_big = dispatch_signal_tool(
            &svc,
            "read_attachment",
            &json!({ "messageId": msg_id, "attachmentId": "att-report-1" }),
        )
        .await;
        assert!(too_big.is_err());

        // Wake poll returns the incoming group message event
        let polled = dispatch_signal_tool(
            &svc,
            "signal_poll_events",
            &json!({ "cursor": null, "waitSeconds": 0 }),
        )
        .await
        .unwrap();
        assert_eq!(
            polled["structuredContent"]["events"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            polled["structuredContent"]["events"][0]["resourceId"],
            json!("group:grp-xyz==")
        );
        assert_eq!(
            polled["structuredContent"]["events"][0]["actor"],
            json!("alice-aci-1")
        );

        // 6. Idempotent send_message: normal send + replay inspection + uncertain timeout never retries
        let s1 = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "req-ok-0001", "recipient": "alice-aci-1", "message": "Hi Alice" }),
        )
        .await
        .unwrap();
        let s1_json: Value =
            serde_json::from_str(s1["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(s1_json["existing"], json!(false));
        assert_eq!(s1_json["state"], json!("sent"));
        assert_eq!(send_calls.load(Ordering::SeqCst), 1);

        // Reusing identical requestId inspects saved outcome without sending again
        let s1_again = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "req-ok-0001", "recipient": "alice-aci-1", "message": "Hi Alice" }),
        )
        .await
        .unwrap();
        let s1_again_json: Value =
            serde_json::from_str(s1_again["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(s1_again_json["existing"], json!(true));
        assert_eq!(s1_again_json["state"], json!("sent"));
        assert_eq!(send_calls.load(Ordering::SeqCst), 1);

        // Uncertain timeout outcome -> persists "unknown", inspecting same requestId does NOT resend!
        fail_timeout.store(true, Ordering::SeqCst);
        let timed_out = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "req-unk-0002", "groupId": "grp-xyz==", "message": "Maybe sent" }),
        )
        .await;
        assert!(timed_out.is_err());
        assert_eq!(send_calls.load(Ordering::SeqCst), 2);

        let inspected = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "req-unk-0002", "groupId": "grp-xyz==", "message": "Maybe sent" }),
        )
        .await
        .unwrap();
        let inspected_json: Value =
            serde_json::from_str(inspected["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(inspected_json["existing"], json!(true));
        assert_eq!(inspected_json["state"], json!("unknown"));
        assert_eq!(send_calls.load(Ordering::SeqCst), 2);

        // 7. Remove account attempts unregister and stops cleanly
        let removed = dispatch_signal_tool(&svc, "remove_account", &json!({}))
            .await
            .unwrap();
        let removed_json: Value =
            serde_json::from_str(removed["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(removed_json["removed"], json!(true));
        assert!(unregister_called.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn real_signal_rpc_subprocess_handles_receive_events_and_idempotent_send() {
        use std::collections::BTreeMap;
        use std::fs;

        let td = tempfile::tempdir().unwrap();
        let fake_cli = td.path().join("fake-signal-cli.py");
        let script = r#"#!/usr/bin/env python3
import json, sys, threading, time

lock = threading.Lock()
linked = False
send_count = 0

def write_msg(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}
    if method == "version":
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {"version": "0.14.10"}})
    elif method == "listAccounts":
        accts = [{"aci": "subproc-aci-1", "number": "+15551112222"}] if linked else []
        write_msg({"jsonrpc": "2.0", "id": rid, "result": accts})
    elif method == "startLink":
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {"deviceLinkUri": "sgnl://linkdevice?uuid=sub1&pub_key=pk1"}})
    elif method == "finishLink":
        linked = True
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {"number": "+15551112222"}})
    elif method == "subscribeReceive":
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {}})
        # Push a real-time incoming message notification
        write_msg({
            "jsonrpc": "2.0",
            "method": "receive",
            "params": {
                "account": "+15551112222",
                "envelope": {
                    "sourceUuid": "peer-aci-42",
                    "dataMessage": {
                        "timestamp": 1700000500000,
                        "message": "Ping over real jsonRpc pipe"
                    }
                }
            }
        })
    elif method == "send":
        send_count += 1
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {"timestamp": 1700000500123, "sendCount": send_count}})
    elif method == "unregister":
        write_msg({"jsonrpc": "2.0", "id": rid, "result": {}})
    else:
        write_msg({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown"}})
"#;
        fs::write(&fake_cli, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let state_dir = td.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let launch = SignalLaunchSpec {
            program: fake_cli,
            prefix_args: Vec::new(),
            env: BTreeMap::new(),
        };
        let store = Arc::new(SignalStore::open(&state_dir).unwrap());
        let inbound = Arc::new(SignalInboundEvents::open(&state_dir).unwrap());
        let sd = state_dir.clone();
        let factory: SignalRpcFactory = Arc::new(move |cb| {
            let rpc = RealSignalRpc::spawn(&launch, &sd, cb)?;
            Ok(rpc as Arc<dyn SignalRpcBackend>)
        });

        let svc = SignalService::new(store, inbound, plugin_account_key("subproc-1"), factory);
        let started = dispatch_signal_tool(&svc, "start_link", &json!({}))
            .await
            .unwrap();
        let start_val: Value =
            serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
        let sid = start_val["sessionId"].as_str().unwrap().to_owned();
        dispatch_signal_tool(&svc, "finish_link", &json!({ "sessionId": sid }))
            .await
            .unwrap();

        // Wait for background finishLink + subscribeReceive notification
        tokio::time::sleep(Duration::from_millis(120)).await;
        svc.flush_pending_inbound().await;
        let polled = dispatch_signal_tool(
            &svc,
            "signal_poll_events",
            &json!({ "cursor": null, "waitSeconds": 1 }),
        )
        .await
        .unwrap();
        let evs = polled["structuredContent"]["events"].as_array().unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["actor"], json!("peer-aci-42"));
        assert_eq!(evs[0]["resourceId"], json!("contact:peer-aci-42"));

        // Verify idempotent send over real subprocess
        let s1 = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "subproc-req-1", "recipient": "peer-aci-42", "message": "Pong" }),
        )
        .await
        .unwrap();
        let s1_val: Value =
            serde_json::from_str(s1["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(s1_val["state"], json!("sent"));
        assert_eq!(s1_val["result"]["sendCount"], json!(1));

        let s2 = dispatch_signal_tool(
            &svc,
            "send_message",
            &json!({ "requestId": "subproc-req-1", "recipient": "peer-aci-42", "message": "Pong" }),
        )
        .await
        .unwrap();
        let s2_val: Value =
            serde_json::from_str(s2["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(s2_val["existing"], json!(true));
        assert_eq!(s2_val["result"]["sendCount"], json!(1));

        svc.close().await;
    }

    #[tokio::test]
    async fn burst_receive_ordering_replay_recovery_and_concurrent_start_and_send() {
        let td = tempfile::tempdir().unwrap();
        let store = Arc::new(SignalStore::open(td.path()).unwrap());
        let inbound = Arc::new(SignalInboundEvents::open(td.path()).unwrap());
        let linked = Arc::new(AtomicBool::new(false));
        let send_calls = Arc::new(AtomicUsize::new(0));
        let start_link_calls = Arc::new(AtomicUsize::new(0));
        let fail_timeout = Arc::new(AtomicBool::new(false));
        let unregister_called = Arc::new(AtomicBool::new(false));
        let last_rpc: Arc<std::sync::Mutex<Option<Arc<MockSignalRpc>>>> =
            Arc::new(std::sync::Mutex::new(None));

        struct CountingRpc {
            inner: Arc<MockSignalRpc>,
            start_calls: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl SignalRpcBackend for CountingRpc {
            async fn request(
                &self,
                method: &str,
                params: Value,
                timeout: Duration,
            ) -> Result<Value, CoreError> {
                if method == "startLink" {
                    self.start_calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                self.inner.request(method, params, timeout).await
            }
            fn is_connected(&self) -> bool {
                self.inner.is_connected()
            }
            fn exit_receiver(&self) -> watch::Receiver<bool> {
                self.inner.exit_receiver()
            }
            async fn close(&self) {
                self.inner.close().await
            }
        }

        let linked_f = Arc::clone(&linked);
        let send_f = Arc::clone(&send_calls);
        let start_f = Arc::clone(&start_link_calls);
        let timeout_f = Arc::clone(&fail_timeout);
        let unreg_f = Arc::clone(&unregister_called);
        let last_f = Arc::clone(&last_rpc);

        let factory: SignalRpcFactory = Arc::new(move |cb| {
            let inner = MockSignalRpc::new(
                Arc::clone(&linked_f),
                Arc::clone(&send_f),
                Arc::clone(&timeout_f),
                Arc::clone(&unreg_f),
                cb,
            );
            *last_f.lock().unwrap() = Some(Arc::clone(&inner));
            Ok(Arc::new(CountingRpc {
                inner,
                start_calls: Arc::clone(&start_f),
            }) as Arc<dyn SignalRpcBackend>)
        });

        let svc = SignalService::new(store, inbound, plugin_account_key("burst-conn"), factory);

        // 1. Concurrent start_link calls coalesce to a SINGLE startLink RPC
        let (a, b) = tokio::join!(svc.start_link(), svc.start_link());
        let va = a.unwrap();
        let vb = b.unwrap();
        assert_eq!(va["sessionId"], vb["sessionId"]);
        assert_eq!(start_link_calls.load(Ordering::SeqCst), 1);

        // Link the account
        let sid = va["sessionId"].as_str().unwrap().to_owned();
        svc.begin_finish_link(&sid).await.unwrap();
        let mut linked = false;
        for _ in 0..20 {
            let st = svc.status().await.unwrap();
            if st["linked"] == json!(true) {
                linked = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(linked, "mock account did not reach linked state");

        // 2. Concurrent identical-requestId send_message calls send at most ONCE
        let futs: Vec<_> = (0..5)
            .map(|_| {
                let s = Arc::clone(&svc);
                async move {
                    s.send(
                        "concurrent-req-99",
                        SignalSendDestination {
                            recipient: Some("alice-aci-1".to_owned()),
                            ..Default::default()
                        },
                        "Exactly once",
                    )
                    .await
                    .unwrap()
                }
            })
            .collect();
        let outcomes = futures_util::future::join_all(futs).await;
        assert_eq!(send_calls.load(Ordering::SeqCst), 1);
        assert_eq!(outcomes.iter().filter(|o| !o.existing).count(), 1);
        assert_eq!(outcomes.iter().filter(|o| o.existing).count(), 4);

        // 3. Burst of 20 incoming messages arrives in strict FIFO order with monotonic seq 1..=20
        let rpc_handle = last_rpc.lock().unwrap().clone().unwrap();
        for idx in 1..=20i64 {
            (rpc_handle.receive_cb)(json!({
                "account": "+15550009999",
                "envelope": {
                    "sourceUuid": "alice-aci-1",
                    "sourceNumber": "+15551110000",
                    "dataMessage": {
                        "timestamp": 1700002000000i64 + idx,
                        "message": format!("burst-{idx}")
                    }
                }
            }));
        }
        svc.flush_pending_inbound().await;

        let batch = svc.poll_events(None, 0).await.unwrap();
        let evs = batch["events"].as_array().unwrap();
        assert_eq!(evs.len(), 20);
        for (i, ev) in evs.iter().enumerate() {
            assert_eq!(ev["text"], json!(format!("burst-{}", i + 1)));
        }
        assert_eq!(batch["cursor"], json!(20));

        // 4. Replay recovery: if outbox write fails (read-only dir), store commit is deferred
        //    so replaying the same envelope after disk recovers writes BOTH store and outbox!
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let replay_env = json!({
                "account": "+15550009999",
                "envelope": {
                    "sourceUuid": "alice-aci-1",
                    "dataMessage": {
                        "timestamp": 1700002999999i64,
                        "message": "replay-recoverable-msg"
                    }
                }
            });
            std::fs::set_permissions(td.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
            (rpc_handle.receive_cb)(replay_env.clone());
            svc.flush_pending_inbound().await;

            // Restore writability -> neither store nor outbox has lost the event permanently
            std::fs::set_permissions(td.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let before_replay = svc
                .list_messages(None, Some("replay-recoverable-msg"), None, Some(10))
                .unwrap();
            assert_eq!(before_replay["messages"].as_array().unwrap().len(), 0);

            (rpc_handle.receive_cb)(replay_env);
            svc.flush_pending_inbound().await;

            let after_replay = svc
                .list_messages(None, Some("replay-recoverable-msg"), None, Some(10))
                .unwrap();
            assert_eq!(after_replay["messages"].as_array().unwrap().len(), 1);
            let batch2 = svc.poll_events(Some(20), 0).await.unwrap();
            assert_eq!(batch2["events"].as_array().unwrap().len(), 1);
            assert_eq!(batch2["events"][0]["text"], json!("replay-recoverable-msg"));
        }

        svc.close().await;
    }
}
