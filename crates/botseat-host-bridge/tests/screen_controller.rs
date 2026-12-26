//! Comprehensive tests for `ScreenController`, 250 KB JPEG ladder, privacy masking,
//! change-gated lazy encoding, `waitForStableScreen`, Background AX non-downgrade,
//! Fail-Closed high-risk confirmation, `Escx2` / 24pt user takeover, voice epoch fencing,
//! and metadata-only log safety (`FP-090`).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenActionKind, HostScreenAxTarget, HostScreenInput,
    HostScreenStep, MAX_SCREEN_FRAME_BYTES, PrivacyMaskConfig, ScreenBounds, ScreenSessionState,
    ScreenStreamMessage, TargetInspection,
};
use botseat_host_bridge::screen::fake_platform::solid_rgba_frame;
use botseat_host_bridge::screen::{
    AxListRequest, ConfirmDecision, ConfirmPrompt, ConfirmResponder, FakeHostScreenPlatform,
    HostScreenFrameStream, PrivacyWindowRect, RawRgbaFrame, ScreenController,
    ScreenControllerConfig, StabilityOptions, SyncFrameRequest, UserInputEvent,
    VoiceSessionRequest, apply_privacy_masks, encode_frame_within_budget, wait_for_stable_screen,
};
use tokio_util::sync::CancellationToken;

fn empty_step(action: HostScreenActionKind) -> HostScreenStep {
    HostScreenStep {
        action,
        x: None,
        y: None,
        x2: None,
        y2: None,
        path: None,
        button: None,
        count: None,
        modifiers: vec![],
        hold_duration_ms: None,
        text: None,
        key: None,
        direction: None,
        amount: None,
        duration_ms: None,
        target: None,
        replace: false,
        app: None,
        bundle_id: None,
        pid: None,
    }
}

fn input_for(step: HostScreenStep) -> HostScreenInput {
    HostScreenInput {
        step,
        then: vec![],
        machine_id: None,
        display: None,
        voice_session_id: None,
        voice_auth_epoch: None,
        frame_seq: None,
        skip_stability_wait: true,
    }
}

struct ScriptedConfirm(ConfirmDecision);

#[async_trait]
impl ConfirmResponder for ScriptedConfirm {
    async fn prompt(&self, _prompt: ConfirmPrompt, _cancel: CancellationToken) -> ConfirmDecision {
        self.0
    }
}

#[test]
fn jpeg_budget_encoder_scales_to_1280_and_enforces_250kb_ceiling_even_on_noisy_frame() {
    // 2560x1440 high-frequency deterministic noise frame
    let w = 2560u32;
    let h = 1440u32;
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut seed = 0x1234_5678u32;
    for px in rgba.chunks_exact_mut(4) {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        px[0] = (seed >> 24) as u8;
        px[1] = (seed >> 16) as u8;
        px[2] = (seed >> 8) as u8;
        px[3] = 255;
    }
    let raw = RawRgbaFrame::new(w, h, rgba).unwrap();
    let encoded = encode_frame_within_budget(&raw, MAX_SCREEN_FRAME_BYTES).unwrap();
    assert!(encoded.width <= 1280);
    assert!(encoded.jpeg.len() <= MAX_SCREEN_FRAME_BYTES);
    assert!(encoded.jpeg.starts_with(&[0xFF, 0xD8]));
    assert!(encoded.jpeg.ends_with(&[0xFF, 0xD9]));
}

#[test]
fn privacy_mask_blacks_out_password_manager_rect_before_encoding() {
    let mut frame = solid_rgba_frame(1280, 720, [220, 200, 180, 255]);
    let display = ScreenBounds {
        x: 0.0,
        y: 0.0,
        width: 1280.0,
        height: 720.0,
    };
    let windows = vec![PrivacyWindowRect {
        bundle_id: Some("com.1password.1password".into()),
        process_name: Some("1Password".into()),
        window_title: Some("1Password Vault".into()),
        bounds: ScreenBounds {
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 150.0,
        },
    }];
    let masked = apply_privacy_masks(&mut frame, display, &windows, &PrivacyMaskConfig::default());
    assert_eq!(masked, 1);

    // Center of masked rect MUST be pure black (0, 0, 0, 255)
    let off_in = (150 * 1280 + 150) * 4;
    assert_eq!(&frame.rgba[off_in..off_in + 4], &[0, 0, 0, 255]);
    // Outside rect MUST remain untouched
    let off_out = (10 * 1280 + 10) * 4;
    assert_eq!(&frame.rgba[off_out..off_out + 4], &[220, 200, 180, 255]);
}

#[tokio::test]
async fn change_gated_stream_incurs_zero_jpeg_cost_on_static_and_jitter_frames() {
    let stream = HostScreenFrameStream::new(false);
    let base = solid_rgba_frame(640, 360, [100, 100, 100, 255]);

    // First frame emits -> 1 JPEG encode
    assert!(
        stream
            .offer_raw_frame(&base, "main", vec![], 0)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(stream.jpeg_encode_count(), 1);

    // 5 identical frames -> ZERO additional JPEG encodes
    for t in [100, 200, 400, 800, 1500] {
        assert!(
            stream
                .offer_raw_frame(&base, "main", vec![], t)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(stream.jpeg_encode_count(), 1);

    // Significant change across whole screen -> debounced at t=1600, emitted at t=1800
    let changed = solid_rgba_frame(640, 360, [200, 200, 200, 255]);
    assert!(
        stream
            .offer_raw_frame(&changed, "main", vec![], 1600)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(stream.jpeg_encode_count(), 1);
    let emitted = stream
        .offer_raw_frame(&changed, "main", vec![], 1800)
        .await
        .unwrap();
    assert!(emitted.is_some());
    assert_eq!(stream.jpeg_encode_count(), 2);
}

#[tokio::test]
async fn stability_wait_detects_quiet_and_times_out_on_continuous_animation() {
    let cancel = CancellationToken::new();
    let static_frame = solid_rgba_frame(320, 180, [120, 120, 120, 255]);
    let f_clone = static_frame.clone();
    let stable_res = wait_for_stable_screen(
        StabilityOptions {
            poll_interval_ms: 15,
            quiet_duration_ms: 40,
            timeout_ms: 300,
        },
        &cancel,
        move || {
            let f = f_clone.clone();
            async move { Ok(f) }
        },
    )
    .await
    .unwrap();
    assert!(stable_res.stable);
    assert!(stable_res.stability_note.is_none());

    // Continuously changing frames -> times out with stable: false + note
    let mut toggle = false;
    let unstable_res = wait_for_stable_screen(
        StabilityOptions {
            poll_interval_ms: 15,
            quiet_duration_ms: 60,
            timeout_ms: 90,
        },
        &cancel,
        move || {
            toggle = !toggle;
            let c = if toggle {
                [40, 40, 40, 255]
            } else {
                [220, 220, 220, 255]
            };
            async move { Ok(solid_rgba_frame(320, 180, c)) }
        },
    )
    .await
    .unwrap();
    assert!(!unstable_res.stable);
    assert!(unstable_res.stability_note.is_some());
}

#[tokio::test]
async fn idle_startup_and_disconnect_leave_local_input_alone() {
    let plat = Arc::new(FakeHostScreenPlatform::new());
    let ctrl = ScreenController::new(
        ScreenControllerConfig::new("machine-1", "Mac"),
        plat.clone(),
    );

    ctrl.set_screen_enabled(false).await;
    ctrl.set_screen_enabled(false).await;
    ctrl.on_relay_disconnected().await;

    assert_eq!(ctrl.session_state().await, ScreenSessionState::Idle);
    assert_eq!(plat.release_all_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabling_screen_control_releases_input_during_a_drag() {
    let plat = Arc::new(FakeHostScreenPlatform::new());
    let ctrl = ScreenController::new(
        ScreenControllerConfig::new("machine-1", "Mac"),
        plat.clone(),
    );
    ctrl.execute_host_screen(
        "bot",
        "capture",
        &input_for(empty_step(HostScreenActionKind::Screenshot)),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    plat.with_mut(|p| p.step_delay_ms = 10);
    let mut drag = empty_step(HostScreenActionKind::Drag);
    drag.path = Some(vec![(640.0, 360.0), (700.0, 400.0)]);
    let input = input_for(drag);
    let action = ctrl.execute_host_screen("bot", "drag", &input, CancellationToken::new());
    tokio::pin!(action);
    // Interrupt the pending drag before its normal completion can release the button.
    assert!(futures_util::poll!(&mut action).is_pending());
    ctrl.set_screen_enabled(false).await;
    assert_eq!(plat.release_all_count.load(Ordering::SeqCst), 1);
    assert_eq!(action.await.unwrap_err().code(), "screen_off");
}

#[tokio::test]
async fn screen_controller_full_safety_state_machine_and_voice_epoch_fencing() {
    let plat = Arc::new(FakeHostScreenPlatform::new());
    let stream = Arc::new(HostScreenFrameStream::new(false));
    let (stream_tx, mut stream_rx) = tokio::sync::mpsc::channel(32);
    stream.attach_sender(stream_tx).await;

    let ctrl = Arc::new(
        ScreenController::new(
            ScreenControllerConfig::new("machine-1", "MacBook Pro"),
            Arc::clone(&plat) as _,
        )
        .with_confirm_responder(Arc::new(ScriptedConfirm(ConfirmDecision::Cancelled)))
        .with_frame_stream(Arc::clone(&stream)),
    );

    // 1. Missing screen recording permission -> `permission_missing`, NEVER blank frame!
    plat.with_mut(|p| p.permissions.screen_recording = false);
    let err = ctrl
        .execute_host_screen(
            "bot-1",
            "c1",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "permission_missing");
    assert_eq!(
        plat.with_mut(|p| p.permission_prompts.clone()),
        vec!["screen_recording"]
    );
    plat.with_mut(|p| p.permissions.screen_recording = true);

    // 2. Coordinate click before first screenshot -> `screenshot_required`
    let mut click = empty_step(HostScreenActionKind::Click);
    click.x = Some(640.0);
    click.y = Some(360.0);
    let err = ctrl
        .execute_host_screen(
            "bot-1",
            "c2",
            &input_for(click.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "screenshot_required");

    // 3. Screenshot succeeds, then click succeeds
    let shot = ctrl
        .execute_host_screen(
            "bot-1",
            "c3",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(shot.mime_type, "image/jpeg");
    assert_eq!(ctrl.session_state().await, ScreenSessionState::Active);

    let ok_click = ctrl
        .execute_host_screen(
            "bot-1",
            "c4",
            &input_for(click.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ok_click.actions, vec!["click"]);

    // 4. Background AX unsupported -> NEVER silently downgrades to Drive!
    let drives_before = plat.drive_call_count.load(Ordering::SeqCst);
    plat.with_mut(|p| p.ax_unsupported = true);
    let mut ax_step = empty_step(HostScreenActionKind::AxPress);
    ax_step.target = Some(HostScreenAxTarget {
        role: Some("AXButton".into()),
        title: Some("Submit".into()),
        ..Default::default()
    });
    let err = ctrl
        .execute_host_screen("bot-1", "c5", &input_for(ax_step), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ax_unsupported");
    assert_eq!(plat.drive_call_count.load(Ordering::SeqCst), drives_before);
    plat.with_mut(|p| p.ax_unsupported = false);

    // 5. High-risk payment click with Cancelled responder -> Fail-Closed (`confirmation_cancelled`)
    plat.with_mut(|p| {
        p.target_inspection = Some(TargetInspection {
            role: Some("AXButton".into()),
            title: Some("Pay Now $999".into()),
            app_name: Some("Stripe Checkout".into()),
            ..Default::default()
        });
    });
    let err = ctrl
        .execute_host_screen(
            "bot-1",
            "c6",
            &input_for(click.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "confirmation_cancelled");
    plat.with_mut(|p| p.target_inspection = None);

    // 6. Display topology change -> `display_changed`
    plat.with_mut(|p| {
        p.displays.push(DisplayInfo {
            id: "ext-2".into(),
            name: "External".into(),
            primary: false,
            bounds: ScreenBounds {
                x: 1280.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
            scale_factor: 1.0,
        });
    });
    let err = ctrl
        .execute_host_screen(
            "bot-1",
            "c7",
            &input_for(click.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "display_changed");

    // 7. Escx2 (< 1s) -> immediately enters `stopped`, releases all keys, rejects calls with `user_stopped`
    let _ = ctrl
        .execute_host_screen(
            "bot-1",
            "c8",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let rel_before = plat.release_all_count.load(Ordering::SeqCst);
    ctrl.handle_user_input_event(UserInputEvent::EscapeKey { timestamp_ms: 1000 })
        .await;
    assert_eq!(ctrl.session_state().await, ScreenSessionState::Active);
    ctrl.handle_user_input_event(UserInputEvent::EscapeKey { timestamp_ms: 1400 })
        .await;
    assert_eq!(ctrl.session_state().await, ScreenSessionState::Stopped);
    assert!(plat.release_all_count.load(Ordering::SeqCst) > rel_before);

    let err = ctrl
        .execute_host_screen(
            "bot-1",
            "c9",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "user_stopped");

    // Resume from stopped -> works again
    ctrl.resume_from_stopped().await;
    assert_eq!(ctrl.session_state().await, ScreenSessionState::Idle);

    // 8. User mouse takeover (>= 24pt) mid-Drive -> `user_took_over` + releaseAll + frame invalidated!
    let _ = ctrl
        .execute_host_screen(
            "bot-1",
            "c10",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    plat.with_mut(|p| p.step_delay_ms = 120);
    let ctrl_c = Arc::clone(&ctrl);
    let click_task = tokio::spawn(async move {
        ctrl_c
            .execute_host_screen("bot-1", "c11", &input_for(click), CancellationToken::new())
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    ctrl.handle_user_input_event(UserInputEvent::MouseMoveDelta {
        dx: 30.0,
        dy: 0.0,
        timestamp_ms: 2000,
    })
    .await;
    let takeover_err = click_task.await.unwrap().unwrap_err();
    assert_eq!(takeover_err.code(), "user_took_over");
    plat.with_mut(|p| p.step_delay_ms = 0);

    // 9. Voice session epoch & AX-list password redaction
    let vs = ctrl
        .handle_voice_session(&VoiceSessionRequest {
            voice_session_id: "vs-1".into(),
            action: "start".into(),
            voice_auth_epoch: None,
        })
        .await
        .unwrap();
    let epoch = vs.auth_epoch.unwrap();
    ctrl.handle_sync_frame(&SyncFrameRequest {
        bot_id: "bot-voice".into(),
        frame_seq: 42,
        display: "display-main".into(),
        width: 1280,
        height: 720,
        voice_session_id: Some("vs-1".into()),
        voice_auth_epoch: Some(epoch),
    })
    .await
    .unwrap();

    // Secure password field MUST strip title & identifier in `ax-list`!
    plat.with_mut(|p| {
        p.ax_items = vec![
            AxListItem {
                idx: 0,
                role: "AXSecureTextField".into(),
                title: Some("SuperSecretPassword123".into()),
                identifier: Some("pwd-field".into()),
                secure: true,
                bounds: ScreenBounds {
                    x: 10.0,
                    y: 20.0,
                    width: 200.0,
                    height: 30.0,
                },
            },
            AxListItem {
                idx: 1,
                role: "AXButton".into(),
                title: Some("Sign In".into()),
                identifier: Some("btn-signin".into()),
                secure: false,
                bounds: ScreenBounds {
                    x: 10.0,
                    y: 60.0,
                    width: 80.0,
                    height: 30.0,
                },
            },
        ];
    });
    let ax_resp = ctrl
        .handle_ax_list(&AxListRequest {
            app: None,
            bundle_id: None,
            pid: None,
            max_items: Some(40),
            voice_session_id: Some("vs-1".into()),
            voice_auth_epoch: Some(epoch),
        })
        .await
        .unwrap();
    assert_eq!(ax_resp.items.len(), 2);
    assert!(ax_resp.items[0].secure);
    assert!(ax_resp.items[0].title.is_none());
    assert!(ax_resp.items[0].identifier.is_none());
    assert_eq!(ax_resp.items[1].title.as_deref(), Some("Sign In"));

    // Stale voice epoch MUST fail with `screen_voice_session_revoked`
    let stale_err = ctrl
        .handle_ax_list(&AxListRequest {
            app: None,
            bundle_id: None,
            pid: None,
            max_items: Some(40),
            voice_session_id: Some("vs-1".into()),
            voice_auth_epoch: Some(epoch + 99),
        })
        .await
        .unwrap_err();
    assert_eq!(stale_err.code(), "screen_voice_session_revoked");

    // 10. Whitelisted safe logs MUST NEVER contain base64 screenshots, passwords, or titles!
    let logs = ctrl.safe_logs().await;
    let logs_json = serde_json::to_string(&logs).unwrap();
    assert!(!logs_json.contains("SuperSecretPassword123"));
    assert!(!logs_json.contains("Pay Now"));
    assert!(!logs_json.contains("/9j/"));

    // Verify stream emitted session_end events
    let mut saw_end = false;
    while let Ok(msg) = stream_rx.try_recv() {
        if matches!(msg, ScreenStreamMessage::SessionEnd { .. }) {
            saw_end = true;
        }
    }
    assert!(saw_end);
}

#[tokio::test]
async fn p1_5_privacy_mask_and_target_inspection_fail_closed_and_revert_idle_overlay() {
    let plat = Arc::new(FakeHostScreenPlatform::new());
    let ctrl = ScreenController::new(
        ScreenControllerConfig::new("machine-fc", "FailClosed Mac"),
        Arc::clone(&plat) as _,
    )
    .with_confirm_responder(Arc::new(ScriptedConfirm(ConfirmDecision::Cancelled)));

    // 1. `list_visible_windows` fails while privacy mask enabled -> MUST fail closed with
    //    `privacy_mask_unavailable` AND revert fresh session back to `Idle` overlay!
    plat.with_mut(|p| p.list_visible_windows_fail = true);
    let err = ctrl
        .execute_host_screen(
            "bot-fc",
            "fc-1",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "privacy_mask_unavailable");
    assert_eq!(ctrl.session_state().await, ScreenSessionState::Idle);
    assert_eq!(
        plat.with_mut(|p| p.overlay_history.last().map(|(s, _)| *s)),
        Some(ScreenSessionState::Idle)
    );
    plat.with_mut(|p| p.list_visible_windows_fail = false);

    // 2. Establish valid screenshot, then fail `inspect_target` -> MUST degrade to NeedsConfirmation
    //    (fail-closed -> `confirmation_cancelled` with Cancelled responder; ZERO drive click executed!)
    let _ = ctrl
        .execute_host_screen(
            "bot-fc",
            "fc-2",
            &input_for(empty_step(HostScreenActionKind::Screenshot)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let drives_before = plat.drive_call_count.load(Ordering::SeqCst);
    plat.with_mut(|p| p.inspect_target_fail = true);
    let mut click = empty_step(HostScreenActionKind::Click);
    click.x = Some(300.0);
    click.y = Some(200.0);
    let err = ctrl
        .execute_host_screen(
            "bot-fc",
            "fc-3",
            &input_for(click),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "confirmation_cancelled");
    assert_eq!(plat.drive_call_count.load(Ordering::SeqCst), drives_before);
}
