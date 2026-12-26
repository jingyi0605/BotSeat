//! Tests for cross-platform hardware fingerprint identity, atomic 0600 hard-link persistence,
//! `NativeActionReceipts`, and capability extensibility (`FP-091`, deferred `FP-093`/`FP-094` guard).

use std::sync::Arc;
use std::thread;

use botseat_core::CoreError;
use botseat_core::host_bridge::{HostPlatform, derive_hardware_fingerprint, derive_machine_id_v5};
#[cfg(target_os = "macos")]
use botseat_host_bridge::SystemHardwareIdProvider;
use botseat_host_bridge::action_receipts::{ActionReceiptState, ReceiptBeginOutcome};
use botseat_host_bridge::bridge::{CapabilityDispatchRequest, HostBridgeDispatcher};
use botseat_host_bridge::{
    HardwareIdProvider, IdentityResolveOptions, NativeActionReceipts,
    resolve_or_persist_machine_identity,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct FixedHwProvider {
    platform: HostPlatform,
    raw_id: String,
}

impl HardwareIdProvider for FixedHwProvider {
    fn platform(&self) -> HostPlatform {
        self.platform
    }

    fn read_raw_hardware_id(&self) -> Result<String, CoreError> {
        Ok(self.raw_id.clone())
    }
}

#[test]
#[cfg(target_os = "macos")]
fn reads_real_macos_io_platform_uuid_and_derives_stable_v5_id() {
    let provider = SystemHardwareIdProvider;
    let raw1 = provider
        .read_raw_hardware_id()
        .expect("macOS IOPlatformUUID must be readable via ioreg");
    let raw2 = provider.read_raw_hardware_id().unwrap();
    assert!(!raw1.trim().is_empty());
    assert_eq!(raw1, raw2);

    let fp = derive_hardware_fingerprint(HostPlatform::Macos, &raw1).unwrap();
    let mid = derive_machine_id_v5(&fp).unwrap();
    assert_eq!(mid.as_bytes()[6] >> 4, 5);
    assert_eq!(mid.as_bytes()[8] >> 6, 0b10);
}

#[test]
fn concurrent_atomic_hard_link_identity_persistence_and_0600_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let app_data = tmp.path().join("AppSupport");
    let user_data = app_data.join("BotSeat-Dev");
    std::fs::create_dir_all(&user_data).unwrap();

    let expected_fp =
        derive_hardware_fingerprint(HostPlatform::Macos, "ABCD-1234-EFGH-5678").unwrap();
    let expected_mid = derive_machine_id_v5(&expected_fp).unwrap();

    let mut handles = Vec::new();
    for _ in 0..16 {
        let app_c = app_data.clone();
        let user_c = user_data.clone();
        handles.push(thread::spawn(move || {
            let provider = FixedHwProvider {
                platform: HostPlatform::Macos,
                raw_id: "  abcd-1234-efgh-5678 ".to_owned(),
            };
            resolve_or_persist_machine_identity(
                &IdentityResolveOptions {
                    app_data_path: Some(app_c),
                    user_data_path: user_c,
                    explicit_user_data_dir_flag: false,
                },
                &provider,
            )
            .unwrap()
        }));
    }

    for h in handles {
        let resolved = h.join().unwrap();
        assert!(!resolved.is_isolated);
        assert_eq!(resolved.machine_id, expected_mid);
        assert_eq!(
            resolved.hardware_fingerprint.as_deref(),
            Some(expected_fp.as_str())
        );
        assert_eq!(resolved.identity_path, app_data.join("BotSeat/machine-id"));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(app_data.join("BotSeat/machine-id")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    // Isolated `--user-data-dir` launch NEVER pollutes shared path and sets fingerprint = None
    let isolated_dir = tmp.path().join("custom-profile");
    std::fs::create_dir_all(&isolated_dir).unwrap();
    let provider = FixedHwProvider {
        platform: HostPlatform::Macos,
        raw_id: "ABCD-1234-EFGH-5678".to_owned(),
    };
    let iso = resolve_or_persist_machine_identity(
        &IdentityResolveOptions {
            app_data_path: Some(app_data.clone()),
            user_data_path: isolated_dir.clone(),
            explicit_user_data_dir_flag: true,
        },
        &provider,
    )
    .unwrap();
    assert!(iso.is_isolated);
    assert!(iso.hardware_fingerprint.is_none());
    assert_ne!(iso.machine_id, expected_mid);
    assert_eq!(iso.identity_path, isolated_dir.join("machine-id"));
}

#[test]
fn action_receipts_enforce_three_state_idempotency_and_crash_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("receipts.json");
    let ledger = NativeActionReceipts::open(&path).unwrap();

    let args_a = json!({ "b": 2, "a": 1 });
    let args_a_reordered = json!({ "a": 1, "b": 2 });
    let args_diff = json!({ "a": 1, "b": 99 });

    // 1. Fresh call -> Execute; concurrent duplicate -> action_receipt_in_flight
    assert_eq!(
        ledger.begin("bot-1", "call-1", &args_a).unwrap(),
        ReceiptBeginOutcome::Execute
    );
    assert_eq!(
        ledger.begin("bot-1", "call-1", &args_a).unwrap_err().code(),
        "action_receipt_in_flight"
    );

    // 2. Mark completed -> same args (even reordered JSON keys) replays cached result
    ledger
        .mark_completed("bot-1", "call-1", json!({ "ok": true, "seq": 7 }))
        .unwrap();
    assert_eq!(
        ledger.begin("bot-1", "call-1", &args_a_reordered).unwrap(),
        ReceiptBeginOutcome::ReplayCached(json!({ "ok": true, "seq": 7 }))
    );

    // 3. Same callId with DIFFERENT args -> strictly rejected!
    assert_eq!(
        ledger
            .begin("bot-1", "call-1", &args_diff)
            .unwrap_err()
            .code(),
        "action_receipt_args_mismatch"
    );

    // 4. Uncertain call -> strictly forbids automatic replay
    assert_eq!(
        ledger.begin("bot-1", "call-2", &args_a).unwrap(),
        ReceiptBeginOutcome::Execute
    );
    ledger.mark_uncertain("bot-1", "call-2").unwrap();
    assert_eq!(
        ledger.begin("bot-1", "call-2", &args_a).unwrap_err().code(),
        "action_receipt_uncertain"
    );

    // 5. Simulate process crash while `call-3` is `running` -> reopen promotes it to `uncertain`!
    assert_eq!(
        ledger.begin("bot-1", "call-3", &args_a).unwrap(),
        ReceiptBeginOutcome::Execute
    );
    drop(ledger);

    let reopened = NativeActionReceipts::open(&path).unwrap();
    assert_eq!(
        reopened.get("bot-1", "call-3").unwrap().state,
        ActionReceiptState::Uncertain
    );
    assert_eq!(
        reopened
            .begin("bot-1", "call-3", &args_a)
            .unwrap_err()
            .code(),
        "action_receipt_uncertain"
    );
}

#[tokio::test]
async fn capabilities_extensibility_rejects_unregistered_tools_and_supports_messages_registration()
{
    let dispatcher = Arc::new(HostBridgeDispatcher::new());
    for unregistered in ["SendIMessage", "ReadIMessages", "FindContacts"] {
        let err = dispatcher
            .dispatch_capability(
                &CapabilityDispatchRequest {
                    tool: unregistered.to_owned(),
                    bot_id: "bot-1".to_owned(),
                    call_id: Uuid::now_v7().to_string(),
                    machine_id: None,
                    arguments: json!({}),
                    idempotent_side_effect: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "capability_unsupported");
    }

    // When a non-macOS host registers the handler, it reports explicit platform unsupported
    let mut non_mac_dispatcher = HostBridgeDispatcher::new();
    let non_mac_handler = Arc::new(botseat_host_bridge::MacMessagesCapabilityHandler::new(
        botseat_host_bridge::MessagesBridgeConfig {
            platform_supported: false,
        },
        true,
        Arc::new(botseat_host_bridge::MessagesAccess::system_default(vec![])),
        Arc::new(botseat_host_bridge::messages::MacMessages::system_default()),
        Arc::new(botseat_host_bridge::messages::MacContacts::system_default()),
        None,
    ));
    non_mac_handler.register_all(&mut non_mac_dispatcher);
    let err = non_mac_dispatcher
        .dispatch_capability(
            &CapabilityDispatchRequest {
                tool: "FindContacts".to_owned(),
                bot_id: "bot-1".to_owned(),
                call_id: Uuid::now_v7().to_string(),
                machine_id: None,
                arguments: json!({"query": "Alex"}),
                idempotent_side_effect: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "messages_platform_unsupported");
}
