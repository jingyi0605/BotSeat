//! Personal-account WhatsApp native persistent connector (`Spec 010.5`, `FP-101`).
//!
//! Wraps pinned `openclaw/wacli` v0.26.0 in pure Rust (zero Bun dependency) with:
//! - Double SHA-256 verification against `plugins/whatsapp/release.json`
//! - Local PNG QR rendering (no external QR services)
//! - Background `sync --follow` with loopback HMAC webhook & durable event outbox
//! - Full 18 Bot tools + `read_result` paging + 6 host-only tools matching original names & semantics

pub mod account;
pub mod inbound_events;
pub mod process;
pub mod qr_png;
pub mod release;
pub mod server;
pub mod tools;

pub use account::WhatsAppAccount;
pub use inbound_events::{IncomingWhatsAppEvent, WhatsAppInboundEvents, parse_incoming_event};
pub use process::{
    MAX_ATTACHMENT_BYTES, RealWacliProcess, RunningProcess, WacliBackend, WacliEvent,
    WhatsAppSettings, allocate_download_path, prepare_store, validate_attachment_path,
};
pub use qr_png::{pairing_png_bytes, pairing_png_data_url};
pub use release::{
    WacliBinaryPin, WacliLaunchSpec, WacliRelease, current_platform_key, ensure_verified_wacli,
    ensure_whatsapp_runtime, extract_verified_wacli, pinned_release, remove_whatsapp_runtime,
    verify_executable_bytes,
};
pub use server::{run_whatsapp_stdio_server, serve_whatsapp_over_stdio};
pub use tools::{PagedResultStore, dispatch_whatsapp_tool, whatsapp_tool_descriptors};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use botseat_core::CoreError;
    use serde_json::{Value, json};
    use tokio::sync::{Mutex, oneshot, watch};

    use super::*;

    struct MockWacli {
        authenticated: AtomicBool,
        send_sock_ready: AtomicBool,
        executed: Mutex<Vec<(Vec<String>, bool)>>,
        follow_count: AtomicUsize,
        emit_qr_on_auth: AtomicBool,
        emit_connected_on_sync: AtomicBool,
    }

    impl MockWacli {
        fn new(authenticated: bool) -> Arc<Self> {
            Arc::new(Self {
                authenticated: AtomicBool::new(authenticated),
                send_sock_ready: AtomicBool::new(authenticated),
                executed: Mutex::new(Vec::new()),
                follow_count: AtomicUsize::new(0),
                emit_qr_on_auth: AtomicBool::new(true),
                emit_connected_on_sync: AtomicBool::new(true),
            })
        }
    }

    #[async_trait]
    impl WacliBackend for MockWacli {
        async fn execute(
            &self,
            args: &[String],
            read_only: bool,
            _timeout: Duration,
        ) -> Result<Value, CoreError> {
            self.executed.lock().await.push((args.to_vec(), read_only));
            if args.starts_with(&["auth".to_owned(), "status".to_owned()]) {
                return Ok(json!({
                    "success": true,
                    "data": {
                        "authenticated": self.authenticated.load(Ordering::SeqCst),
                        "linked_jid": if self.authenticated.load(Ordering::SeqCst) {
                            json!("8613800138000@s.whatsapp.net")
                        } else {
                            Value::Null
                        }
                    }
                }));
            }
            if args.starts_with(&["doctor".to_owned()]) {
                return Ok(json!({ "success": true, "data": { "healthy": true } }));
            }
            Ok(json!({
                "success": true,
                "data": { "echo_args": args, "read_only": read_only }
            }))
        }

        fn follow(
            &self,
            args: Vec<String>,
            on_event: Arc<dyn Fn(WacliEvent) + Send + Sync>,
        ) -> Result<Arc<RunningProcess>, CoreError> {
            let id = self.follow_count.fetch_add(1, Ordering::SeqCst) as u64 + 1;
            let (stop_tx, stop_rx) = oneshot::channel::<()>();
            let (done_tx, done_rx) = watch::channel::<Option<Option<i32>>>(None);
            let is_auth = args.first().map(String::as_str) == Some("auth");
            let emit_qr = self.emit_qr_on_auth.load(Ordering::SeqCst);
            let emit_conn = self.emit_connected_on_sync.load(Ordering::SeqCst);

            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if is_auth && emit_qr {
                    on_event(WacliEvent {
                        event: "qr_code".to_owned(),
                        data: Some(json!({ "code": "2@ref,pub,id,secret1,1" })),
                        ts: None,
                    });
                } else if !is_auth && emit_conn {
                    on_event(WacliEvent {
                        event: "connected".to_owned(),
                        data: None,
                        ts: None,
                    });
                }
                let _ = stop_rx.await;
                let _ = done_tx.send(Some(Some(0)));
            });

            Ok(Arc::new(RunningProcess::new(id, stop_tx, done_rx)))
        }

        async fn reset_revoked_session(&self) -> Result<(), CoreError> {
            Ok(())
        }

        async fn probe_send_socket(&self) -> bool {
            self.send_sock_ready.load(Ordering::SeqCst)
        }

        async fn close(&self) {}
    }

    fn test_settings(dir: &std::path::Path, read_only: bool) -> WhatsAppSettings {
        let store = dir.join("state/acc");
        let media = dir.join("workspace");
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(&media).unwrap();
        let mut env = BTreeMap::new();
        env.insert(
            "BOTSEAT_PLUGIN_ACCOUNT_ID".to_owned(),
            "01960000-0000-7000-8000-0000000000aa".to_owned(),
        );
        env.insert(
            "BOTSEAT_PLUGIN_STATE_DIR".to_owned(),
            store.display().to_string(),
        );
        env.insert(
            "WHATSAPP_MEDIA_ROOT".to_owned(),
            media.display().to_string(),
        );
        env.insert(
            "WHATSAPP_READ_ONLY".to_owned(),
            if read_only { "true" } else { "false" }.to_owned(),
        );
        WhatsAppSettings::from_env(&env, dir, None, None).unwrap()
    }

    #[tokio::test]
    async fn whatsapp_qr_pairing_and_all_18_tools_enforce_readonly_and_semantics() {
        let td = tempfile::tempdir().unwrap();
        let settings = test_settings(td.path(), false);
        let mock = MockWacli::new(false);
        let inbound = Arc::new(WhatsAppInboundEvents::start(&settings.store).await.unwrap());
        let account = WhatsAppAccount::new(
            Arc::clone(&mock) as Arc<dyn WacliBackend>,
            settings.clone(),
            Some(inbound),
        );
        let results = PagedResultStore::default();

        // 1. Start QR link produces a real PNG data URL
        let started = dispatch_whatsapp_tool(&account, &results, "whatsapp_start_link", &json!({}))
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

        // 2. Link status reports linking=true while awaiting scan
        let st = dispatch_whatsapp_tool(&account, &results, "whatsapp_link_status", &json!({}))
            .await
            .unwrap();
        let st_json: Value =
            serde_json::from_str(st["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(st_json["linked"], json!(false));
        assert_eq!(st_json["linking"], json!(true));

        // 3. Cancel link cleanly stops auth
        let cancelled = dispatch_whatsapp_tool(
            &account,
            &results,
            "whatsapp_cancel_link",
            &json!({ "sessionId": sid }),
        )
        .await
        .unwrap();
        let c_json: Value =
            serde_json::from_str(cancelled["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(c_json["cancelled"], json!(true));

        // 4. Simulate linked account -> initialize starts sync -> read & write tools work
        mock.authenticated.store(true, Ordering::SeqCst);
        mock.send_sock_ready.store(true, Ordering::SeqCst);
        account.restart().await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;

        // Read uses --read-only (never sends read receipts)
        let chats =
            dispatch_whatsapp_tool(&account, &results, "list_chats", &json!({ "limit": 5 }))
                .await
                .unwrap();
        let chats_json: Value =
            serde_json::from_str(chats["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(chats_json["data"]["read_only"], json!(true));

        // send_text includes --no-preview and is NOT read-only
        let sent = dispatch_whatsapp_tool(
            &account,
            &results,
            "send_text",
            &json!({ "to": "+8613800138000", "message": "Line1\nLine2" }),
        )
        .await
        .unwrap();
        let sent_json: Value =
            serde_json::from_str(sent["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(sent_json["data"]["read_only"], json!(false));
        let sent_args = sent_json["data"]["echo_args"].as_array().unwrap();
        assert!(sent_args.iter().any(|v| v == "--no-preview"));

        // send_file validates file inside /workspace
        let fpath = settings.media_root.join("report.pdf");
        fs::write(&fpath, b"%PDF-1.4").unwrap();
        let sf = dispatch_whatsapp_tool(
            &account,
            &results,
            "send_file",
            &json!({ "to": "8613800138000@s.whatsapp.net", "path": fpath.display().to_string(), "caption": "Report" }),
        )
        .await
        .unwrap();
        let sf_json: Value =
            serde_json::from_str(sf["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(sf_json["success"], json!(true));

        // update_chat rejects receipts on non-mark-read
        assert!(
            dispatch_whatsapp_tool(
                &account,
                &results,
                "update_chat",
                &json!({ "chat": "8613800138000@s.whatsapp.net", "action": "mute", "receipts": true })
            )
            .await
            .is_err()
        );

        // Verify all 18 original Bot tools + read_result + 6 host tools are declared
        let descriptors = whatsapp_tool_descriptors(false, true);
        let names: Vec<&str> = descriptors.iter().map(|t| t.name.as_str()).collect();
        for expected in [
            "connection_status",
            "restart_sync",
            "list_chats",
            "get_chat",
            "search_contacts",
            "get_contact",
            "list_messages",
            "search_messages",
            "get_message",
            "message_context",
            "history_coverage",
            "download_media",
            "send_text",
            "send_file",
            "react_to_message",
            "edit_message",
            "update_chat",
            "backfill_history",
            "read_result",
            "whatsapp_start_link",
            "whatsapp_finish_link",
            "whatsapp_link_status",
            "whatsapp_cancel_link",
            "whatsapp_remove_account",
            "whatsapp_poll_events",
        ] {
            assert!(names.contains(&expected), "Missing tool {expected}");
        }

        account.close().await;
    }

    #[tokio::test]
    async fn whatsapp_read_only_mode_hides_writes_but_keeps_download_media() {
        let td = tempfile::tempdir().unwrap();
        let settings = test_settings(td.path(), true);
        let mock = MockWacli::new(true);
        let account = WhatsAppAccount::new(mock, settings, None);
        let results = PagedResultStore::default();

        let ro_tools = whatsapp_tool_descriptors(true, true);
        let ro_names: Vec<&str> = ro_tools.iter().map(|t| t.name.as_str()).collect();
        assert!(ro_names.contains(&"download_media"));
        assert!(!ro_names.contains(&"send_text"));
        assert!(!ro_names.contains(&"send_file"));
        assert!(!ro_names.contains(&"update_chat"));

        // Direct invocation of send_text is rejected in read-only mode
        assert!(
            dispatch_whatsapp_tool(
                &account,
                &results,
                "send_text",
                &json!({ "to": "+8613800138000", "message": "blocked" })
            )
            .await
            .is_err()
        );
        // download_media still works in read-only mode
        let dl = dispatch_whatsapp_tool(
            &account,
            &results,
            "download_media",
            &json!({ "chat": "8613800138000@s.whatsapp.net", "message_id": "M1" }),
        )
        .await
        .unwrap();
        let dl_json: Value =
            serde_json::from_str(dl["content"][0]["text"].as_str().unwrap()).unwrap();
        // Normalize Windows path separators so the assertion is platform independent.
        let output_path = dl_json["output_path"].as_str().unwrap().replace('\\', "/");
        assert!(output_path.contains("/whatsapp/"), "{output_path}");
    }
}
