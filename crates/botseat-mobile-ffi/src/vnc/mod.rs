//! Native RFB 3.8 over WebSocket client registry for BotSeat Mobile (`Spec 014.3`).

pub mod decoder;
pub mod des;
pub mod session;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::MobileError;
use session::{VncClientCmd, run_vnc_session};

/// Connection parameters for a single-use ticket-authenticated VNC WebSocket session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VncConnectRequest {
    pub ws_url: String,
    pub protocols: Vec<String>,
    /// Single-use viewer password used strictly in-memory for DES challenge; never logged.
    pub password: String,
    /// Optional frame push cap in FPS (`5..=60`, default `30`).
    pub max_fps: Option<u8>,
}

/// Real-time VNC stream events pushed to Flutter over `StreamSink`.
/// Uses a flat struct (matching `LiveVoiceEvent`) so Dart avoids `freezed` / `build_runner`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VncStreamEvent {
    /// `"connected"` | `"frame"` | `"resized"` | `"clipboard"` | `"disconnected"`
    pub kind: String,
    pub width: u16,
    pub height: u16,
    pub desktop_name: Option<String>,
    pub rgba_bytes: Option<Vec<u8>>,
    pub clipboard_text: Option<String>,
    pub close_code: Option<u16>,
    pub reason: Option<String>,
    pub recoverable: bool,
}

impl VncStreamEvent {
    pub fn connected(width: u16, height: u16, desktop_name: String) -> Self {
        Self {
            kind: "connected".to_owned(),
            width,
            height,
            desktop_name: Some(desktop_name),
            rgba_bytes: None,
            clipboard_text: None,
            close_code: None,
            reason: None,
            recoverable: true,
        }
    }

    pub fn frame(width: u16, height: u16, rgba_bytes: Vec<u8>) -> Self {
        Self {
            kind: "frame".to_owned(),
            width,
            height,
            desktop_name: None,
            rgba_bytes: Some(rgba_bytes),
            clipboard_text: None,
            close_code: None,
            reason: None,
            recoverable: true,
        }
    }

    pub fn resized(width: u16, height: u16) -> Self {
        Self {
            kind: "resized".to_owned(),
            width,
            height,
            desktop_name: None,
            rgba_bytes: None,
            clipboard_text: None,
            close_code: None,
            reason: None,
            recoverable: true,
        }
    }

    pub fn clipboard(text: String) -> Self {
        Self {
            kind: "clipboard".to_owned(),
            width: 0,
            height: 0,
            desktop_name: None,
            rgba_bytes: None,
            clipboard_text: Some(text),
            close_code: None,
            reason: None,
            recoverable: true,
        }
    }

    pub fn disconnected(code: Option<u16>, reason: String, recoverable: bool) -> Self {
        Self {
            kind: "disconnected".to_owned(),
            width: 0,
            height: 0,
            desktop_name: None,
            rgba_bytes: None,
            clipboard_text: None,
            close_code: code,
            reason: Some(reason),
            recoverable,
        }
    }
}

struct VncSessionHandle {
    instance_id: u64,
    cmd_tx: mpsc::Sender<VncClientCmd>,
    cancel: CancellationToken,
}

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);
static VNC_SESSIONS: OnceLock<Mutex<HashMap<String, VncSessionHandle>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<String, VncSessionHandle>> {
    VNC_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn validate_ws_url(ws_url: &str) -> Result<(), MobileError> {
    let trimmed = ws_url.trim();
    if !(trimmed.starts_with("ws://") || trimmed.starts_with("wss://")) {
        return Err(MobileError::validation(
            "invalid_vnc_ws_url",
            "VNC 连接地址必须以 ws:// 或 wss:// 开头。",
            "VNC WebSocket URL must start with ws:// or wss://.",
        ));
    }
    Ok(())
}

/// Connect a native RFB 3.8 WebSocket session and push events to `emit` until closed.
pub async fn connect_session_with_emitter<F>(
    session_id: String,
    req: VncConnectRequest,
    emit: F,
) -> Result<(), MobileError>
where
    F: FnMut(VncStreamEvent) -> bool,
{
    validate_ws_url(&req.ws_url)?;
    if session_id.trim().is_empty() {
        return Err(MobileError::validation(
            "empty_vnc_session_id",
            "VNC 会话标识不能为空。",
            "VNC session_id must not be empty.",
        ));
    }

    let (cmd_tx, cmd_rx) = mpsc::channel::<VncClientCmd>(256);
    let cancel = CancellationToken::new();
    let instance_id = NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);

    {
        let mut map = sessions().lock().expect("vnc sessions mutex");
        if let Some(prev) = map.remove(&session_id) {
            prev.cancel.cancel();
        }
        map.insert(
            session_id.clone(),
            VncSessionHandle {
                instance_id,
                cmd_tx,
                cancel: cancel.clone(),
            },
        );
    }

    run_vnc_session(session_id.clone(), req, cmd_rx, cancel, emit).await;

    // Remove only if this exact handle instance is still active for `session_id`.
    let mut map = sessions().lock().expect("vnc sessions mutex");
    if let Some(cur) = map.get(&session_id)
        && cur.instance_id == instance_id
    {
        map.remove(&session_id);
    }
    Ok(())
}

pub fn send_pointer(session_id: &str, x: u16, y: u16, button_mask: u8) -> Result<(), MobileError> {
    let tx = {
        let map = sessions().lock().expect("vnc sessions mutex");
        map.get(session_id).map(|h| h.cmd_tx.clone())
    };
    let Some(tx) = tx else {
        if button_mask != 0 {
            return Err(MobileError::validation(
                "vnc_session_not_found",
                "VNC 会话不存在或已断开。",
                format!("VNC session '{session_id}' not found in active registry."),
            ));
        }
        return Ok(());
    };
    // Non-blocking try_send prevents UI thread backpressure during high-frequency drags.
    if let Err(err) = tx.try_send(VncClientCmd::Pointer { x, y, button_mask })
        && button_mask != 0
    {
        return Err(MobileError::validation(
            "vnc_pointer_queue_error",
            "VNC 指针指令队列异常。",
            format!("Failed to enqueue pointer button_mask={button_mask}: {err}"),
        ));
    }
    Ok(())
}

pub fn send_key(session_id: &str, keysym: u32, down: bool) -> Result<(), MobileError> {
    let tx = {
        let map = sessions().lock().expect("vnc sessions mutex");
        map.get(session_id).map(|h| h.cmd_tx.clone())
    };
    if let Some(tx) = tx {
        let _ = tx.try_send(VncClientCmd::Key { keysym, down });
    }
    Ok(())
}

pub fn send_clipboard(session_id: &str, text: String) -> Result<(), MobileError> {
    let tx = {
        let map = sessions().lock().expect("vnc sessions mutex");
        map.get(session_id).map(|h| h.cmd_tx.clone())
    };
    if let Some(tx) = tx {
        let _ = tx.try_send(VncClientCmd::Clipboard { text });
    }
    Ok(())
}

pub fn disconnect_session(session_id: &str) -> Result<(), MobileError> {
    let mut map = sessions().lock().expect("vnc sessions mutex");
    if let Some(handle) = map.remove(session_id) {
        handle.cancel.cancel();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::rfb::RfbClientMessages;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[tokio::test]
    async fn end_to_end_mock_vnc_ws_passes_core_rfb_whitelist_and_delivers_frames_and_input() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let captured_inputs = Arc::new(StdMutex::new(Vec::<Vec<u8>>::new()));
        let captured_inputs_srv = Arc::clone(&captured_inputs);
        let received_proto = Arc::new(StdMutex::new(String::new()));
        let received_proto_srv = Arc::clone(&received_proto);

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = accept_hdr_async(tcp, |req: &Request, mut resp: Response| {
                if let Some(p) = req.headers().get("Sec-WebSocket-Protocol") {
                    *received_proto_srv.lock().unwrap() = p.to_str().unwrap_or("").to_owned();
                    resp.headers_mut()
                        .insert("Sec-WebSocket-Protocol", "botseat-vnc".parse().unwrap());
                }
                Ok(resp)
            })
            .await
            .unwrap();

            let (mut write, mut read) = ws.split();
            let mut validator = RfbClientMessages::new();

            // 1. Server sends RFB 3.8 banner
            write
                .send(WsMessage::Binary(b"RFB 003.008\n".as_slice().into()))
                .await
                .unwrap();

            // Read client version
            let msg = read.next().await.unwrap().unwrap();
            let parsed = validator.push(&msg.into_data()).unwrap();
            assert_eq!(parsed.len(), 1);

            // 2. Server offers VNC Auth (2)
            write
                .send(WsMessage::Binary(vec![1u8, 2u8].into()))
                .await
                .unwrap();
            let msg = read.next().await.unwrap().unwrap();
            validator.push(&msg.into_data()).unwrap();

            // 3. Server sends 16-byte challenge and validates DES response
            let challenge = [0x42u8; 16];
            write
                .send(WsMessage::Binary(challenge.to_vec().into()))
                .await
                .unwrap();
            let msg = read.next().await.unwrap().unwrap();
            let resp_bytes = msg.into_data();
            let frames = validator.push(&resp_bytes).unwrap();
            assert_eq!(
                frames[0].bytes,
                des::vnc_encrypt_challenge("s3cr3t", &challenge)
            );

            // 4. SecurityResult OK (0)
            write
                .send(WsMessage::Binary(0u32.to_be_bytes().to_vec().into()))
                .await
                .unwrap();

            // Read ClientInit
            let msg = read.next().await.unwrap().unwrap();
            validator.push(&msg.into_data()).unwrap();

            // 5. ServerInit (4x2 desktop named "test-box")
            let mut init = Vec::new();
            init.extend_from_slice(&4u16.to_be_bytes());
            init.extend_from_slice(&2u16.to_be_bytes());
            init.extend_from_slice(&[0u8; 16]); // server pixel format
            init.extend_from_slice(&8u32.to_be_bytes());
            init.extend_from_slice(b"test-box");
            write.send(WsMessage::Binary(init.into())).await.unwrap();

            // Receive SetPixelFormat + SetEncodings + FramebufferUpdateRequest
            let mut saw_fbur = false;
            while !saw_fbur {
                let msg = read.next().await.unwrap().unwrap();
                let frames = validator.push(&msg.into_data()).unwrap();
                for f in frames {
                    if f.message_type == Some(3) {
                        saw_fbur = true;
                    }
                }
            }

            // 6. Send one Raw FramebufferUpdate (4x2 solid orange)
            let mut fbu = Vec::new();
            fbu.push(0); // FramebufferUpdate
            fbu.push(0); // pad
            fbu.extend_from_slice(&1u16.to_be_bytes()); // 1 rect
            fbu.extend_from_slice(&0u16.to_be_bytes()); // x
            fbu.extend_from_slice(&0u16.to_be_bytes()); // y
            fbu.extend_from_slice(&4u16.to_be_bytes()); // w
            fbu.extend_from_slice(&2u16.to_be_bytes()); // h
            fbu.extend_from_slice(&0i32.to_be_bytes()); // Raw encoding
            for _ in 0..8 {
                fbu.extend_from_slice(&[255, 128, 0, 0]);
            }
            write.send(WsMessage::Binary(fbu.into())).await.unwrap();

            // 7. Collect PointerEvent + KeyEvent + ClientCutText and verify ALL pass core whitelist
            while let Some(Ok(WsMessage::Binary(b))) = read.next().await {
                let frames = validator.push(&b).unwrap();
                for f in frames {
                    if f.is_input {
                        captured_inputs_srv.lock().unwrap().push(f.bytes);
                    }
                }
                if captured_inputs_srv.lock().unwrap().len() >= 3 {
                    break;
                }
            }
        });

        let sid = "test-vnc-session-1".to_owned();
        let sid_clone = sid.clone();
        let events = Arc::new(StdMutex::new(Vec::<VncStreamEvent>::new()));
        let events_cb = Arc::clone(&events);

        let req = VncConnectRequest {
            ws_url: format!("ws://{addr}/api/v0/bots/b1/screen/vnc"),
            protocols: vec!["botseat-vnc".to_owned(), "ticket.abc123".to_owned()],
            password: "s3cr3t".to_owned(),
            max_fps: Some(30),
        };

        connect_session_with_emitter(sid.clone(), req, move |ev| {
            let is_frame = ev.kind == "frame";
            events_cb.lock().unwrap().push(ev);
            if is_frame {
                // Once first frame arrives, send pointer, key, clipboard and then let server finish.
                send_pointer(&sid_clone, 120, 80, 1).unwrap();
                send_key(&sid_clone, 0xFF0D, true).unwrap();
                send_clipboard(&sid_clone, "hello".to_owned()).unwrap();
            }
            true
        })
        .await
        .unwrap();

        server_task.await.unwrap();

        assert_eq!(
            *received_proto.lock().unwrap(),
            "botseat-vnc, ticket.abc123"
        );
        let evs = events.lock().unwrap();
        assert!(evs.iter().any(|e| {
            e.kind == "connected"
                && e.width == 4
                && e.height == 2
                && e.desktop_name.as_deref() == Some("test-box")
        }));
        assert!(evs.iter().any(|e| {
            e.kind == "frame"
                && e.width == 4
                && e.height == 2
                && e.rgba_bytes
                    .as_deref()
                    .is_some_and(|b| b.len() == 32 && b[0..4] == [255, 128, 0, 255])
        }));

        let inputs = captured_inputs.lock().unwrap();
        assert_eq!(inputs.len(), 3);
        assert_eq!(inputs[0][0], 5); // PointerEvent
        assert_eq!(inputs[1][0], 4); // KeyEvent
        assert_eq!(inputs[2][0], 6); // ClientCutText
    }

    #[test]
    fn incremental_parser_handles_byte_by_byte_fragmentation_and_latin1_clipboard() {
        let mut fb = decoder::RfbFramebuffer::new(2, 1).unwrap();
        let mut parser = session::IncrementalServerParser::new(Vec::new());
        let mut events = Vec::new();

        // Build a FramebufferUpdate(Raw 2x1) followed by ServerCutText containing Latin-1 0xE9 ('é')
        let mut wire = Vec::new();
        wire.extend_from_slice(&[0, 0, 0, 1]); // FBU, 1 rect
        wire.extend_from_slice(&0u16.to_be_bytes());
        wire.extend_from_slice(&0u16.to_be_bytes());
        wire.extend_from_slice(&2u16.to_be_bytes());
        wire.extend_from_slice(&1u16.to_be_bytes());
        wire.extend_from_slice(&0i32.to_be_bytes()); // Raw
        wire.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        wire.extend_from_slice(&[3, 0, 0, 0]); // ServerCutText
        wire.extend_from_slice(&4u32.to_be_bytes());
        wire.extend_from_slice(&[b'c', b'a', b'f', 0xE9]); // Latin-1 "café"

        let mut completed = false;
        for byte in wire {
            parser.push(&[byte]).unwrap();
            let out = parser
                .drain(&mut fb, &mut |ev| {
                    events.push(ev);
                    true
                })
                .unwrap();
            completed |= out.fbu_completed;
        }
        assert!(completed);
        assert_eq!(&fb.rgba()[0..4], &[10, 20, 30, 255]);
        assert!(
            events
                .iter()
                .any(|e| e.kind == "clipboard" && e.clipboard_text.as_deref() == Some("café"))
        );
    }

    #[tokio::test]
    async fn disconnect_flushes_queued_key_and_button_release_before_closing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let received_inputs = Arc::new(StdMutex::new(Vec::<Vec<u8>>::new()));
        let received_srv = Arc::clone(&received_inputs);

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = accept_hdr_async(tcp, |_req: &Request, mut resp: Response| {
                resp.headers_mut()
                    .insert("Sec-WebSocket-Protocol", "botseat-vnc".parse().unwrap());
                Ok(resp)
            })
            .await
            .unwrap();
            let (mut write, mut read) = ws.split();
            let mut validator = RfbClientMessages::new();

            write
                .send(WsMessage::Binary(b"RFB 003.008\n".as_slice().into()))
                .await
                .unwrap();
            let m = read.next().await.unwrap().unwrap();
            validator.push(&m.into_data()).unwrap();
            write
                .send(WsMessage::Binary(vec![1u8, 1u8].into())) // None auth
                .await
                .unwrap();
            let m = read.next().await.unwrap().unwrap();
            validator.push(&m.into_data()).unwrap();
            write
                .send(WsMessage::Binary(0u32.to_be_bytes().to_vec().into()))
                .await
                .unwrap();
            let m = read.next().await.unwrap().unwrap(); // ClientInit
            validator.push(&m.into_data()).unwrap();

            let mut init = Vec::new();
            init.extend_from_slice(&2u16.to_be_bytes());
            init.extend_from_slice(&2u16.to_be_bytes());
            init.extend_from_slice(&[0u8; 16]);
            init.extend_from_slice(&0u32.to_be_bytes());
            write.send(WsMessage::Binary(init.into())).await.unwrap();

            while let Some(Ok(WsMessage::Binary(b))) = read.next().await {
                let frames = validator.push(&b).unwrap();
                for f in frames {
                    if f.is_input {
                        received_srv.lock().unwrap().push(f.bytes);
                    }
                }
            }
        });

        let sid = "test-flush-release-1".to_owned();
        let sid_cb = sid.clone();
        let req = VncConnectRequest {
            ws_url: format!("ws://{addr}/vnc"),
            protocols: vec!["botseat-vnc".to_owned()],
            password: String::new(),
            max_fps: Some(30),
        };

        connect_session_with_emitter(sid, req, move |ev| {
            if ev.kind == "connected" {
                // Queue button-release + modifier-release and IMMEDIATELY disconnect!
                send_pointer(&sid_cb, 10, 10, 0).unwrap();
                send_key(&sid_cb, 0xFFE3, false).unwrap();
                disconnect_session(&sid_cb).unwrap();
            }
            true
        })
        .await
        .unwrap();

        server.await.unwrap();
        let inputs = received_inputs.lock().unwrap();
        assert_eq!(
            inputs.len(),
            2,
            "queued release frames must be flushed before WS close"
        );
        assert_eq!(inputs[0][0], 5); // PointerEvent release
        assert_eq!(inputs[0][1], 0); // buttonMask = 0
        assert_eq!(inputs[1][0], 4); // KeyEvent release
        assert_eq!(inputs[1][1], 0); // down = false
    }
}
