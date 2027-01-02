//! Full-duplex RFB 3.8 over WebSocket client session (`Spec 014.3` §2.3.1, §3.3).
//!
//! All outgoing client frames strictly conform to `botseat_core::rfb::RfbClientMessages`:
//! - Handshake: `RFB 003.008\n`, SecurityType `1`/`2`, 16-byte DES response, 1-byte `ClientInit`
//! - Ready messages: `0` (SetPixelFormat), `2` (SetEncodings), `3` (FramebufferUpdateRequest),
//!   `4` (KeyEvent), `5` (PointerEvent), `6` (ClientCutText).
//!
//! Post-handshake server frames are parsed synchronously/incrementally from an in-memory buffer
//! so the main `tokio::select!` loop never blocks `cancel` or outgoing `cmd_rx` across fragmented
//! WebSocket chunks. On cancellation, queued input-release frames are drained and flushed briefly
//! before closing the WebSocket so remote X11 keys/buttons never stick.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

use super::decoder::{
    ENCODING_COPYRECT, ENCODING_DESKTOP_SIZE, ENCODING_RAW, ENCODING_ZLIB, ENCODING_ZRLE,
    RectHeader, RfbFramebuffer,
};
use super::des::vnc_encrypt_challenge;
use super::{VncConnectRequest, VncStreamEvent};

const RFB_VERSION_3_8: &[u8; 12] = b"RFB 003.008\n";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const CANCEL_FLUSH_TIMEOUT: Duration = Duration::from_millis(120);
const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;
const MAX_SERVER_CUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_HANDSHAKE_NAME_BYTES: usize = 64 * 1024;
const MAX_COMPRESSED_RECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_RX_BUFFER_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub enum VncClientCmd {
    Pointer { x: u16, y: u16, button_mask: u8 },
    Key { keysym: u32, down: bool },
    Clipboard { text: String },
}

pub fn encode_set_pixel_format_rgba8888() -> [u8; 20] {
    [
        0, // message-type: SetPixelFormat
        0, 0, 0,  // padding
        32, // bits-per-pixel
        24, // depth
        0,  // big-endian-flag = false (little-endian)
        1,  // true-color-flag = true
        0, 255, // red-max = 255
        0, 255, // green-max = 255
        0, 255, // blue-max = 255
        0,   // red-shift = 0
        8,   // green-shift = 8
        16,  // blue-shift = 16
        0, 0, 0, // padding
    ]
}

pub fn encode_set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + encodings.len() * 4);
    buf.push(2); // message-type: SetEncodings
    buf.push(0); // padding
    buf.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for &enc in encodings {
        buf.extend_from_slice(&enc.to_be_bytes());
    }
    buf
}

pub fn encode_framebuffer_update_request(
    incremental: bool,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = 3; // message-type: FramebufferUpdateRequest
    buf[1] = u8::from(incremental);
    buf[2..4].copy_from_slice(&x.to_be_bytes());
    buf[4..6].copy_from_slice(&y.to_be_bytes());
    buf[6..8].copy_from_slice(&width.to_be_bytes());
    buf[8..10].copy_from_slice(&height.to_be_bytes());
    buf
}

pub fn encode_pointer_event(x: u16, y: u16, button_mask: u8) -> [u8; 6] {
    let mut buf = [0u8; 6];
    buf[0] = 5; // message-type: PointerEvent
    buf[1] = button_mask & 0x7F; // standard 6-byte RFB pointer event (bit 7 clear)
    buf[2..4].copy_from_slice(&x.to_be_bytes());
    buf[4..6].copy_from_slice(&y.to_be_bytes());
    buf
}

pub fn encode_key_event(keysym: u32, down: bool) -> [u8; 8] {
    let mut buf = [0u8; 8];
    buf[0] = 4; // message-type: KeyEvent
    buf[1] = u8::from(down);
    buf[2] = 0;
    buf[3] = 0;
    buf[4..8].copy_from_slice(&keysym.to_be_bytes());
    buf
}

pub fn encode_client_cut_text(text: &str) -> Vec<u8> {
    let raw = text.as_bytes();
    let len = raw.len().min(MAX_CLIPBOARD_BYTES);
    let mut buf = Vec::with_capacity(8 + len);
    buf.push(6); // message-type: ClientCutText
    buf.extend_from_slice(&[0, 0, 0]);
    buf.extend_from_slice(&(len as u32).to_be_bytes());
    buf.extend_from_slice(&raw[..len]);
    buf
}

fn encode_cmd_wire(cmd: VncClientCmd) -> Vec<u8> {
    match cmd {
        VncClientCmd::Pointer { x, y, button_mask } => {
            encode_pointer_event(x, y, button_mask).to_vec()
        }
        VncClientCmd::Key { keysym, down } => encode_key_event(keysym, down).to_vec(),
        VncClientCmd::Clipboard { text } => encode_client_cut_text(&text),
    }
}

/// Lossless decoder for RFB `ServerCutText`: accepts valid UTF-8 and falls back to ISO-8859-1.
pub(crate) fn decode_rfb_cut_text(raw: Vec<u8>) -> String {
    String::from_utf8(raw).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

struct WsHandshakeReader {
    stream: SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    buf: VecDeque<u8>,
    close_code: Option<u16>,
    close_reason: Option<String>,
}

impl WsHandshakeReader {
    fn new(stream: SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>) -> Self {
        Self {
            stream,
            buf: VecDeque::with_capacity(4096),
            close_code: None,
            close_reason: None,
        }
    }

    async fn read_exact(&mut self, dst: &mut [u8]) -> Result<(), String> {
        while self.buf.len() < dst.len() {
            match self.stream.next().await {
                Some(Ok(WsMessage::Binary(b))) => self.buf.extend(b.iter()),
                Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) => continue,
                Some(Ok(WsMessage::Close(frame))) => {
                    if let Some(cf) = frame {
                        self.close_code = Some(cf.code.into());
                        self.close_reason = Some(cf.reason.to_string());
                    }
                    return Err("server closed VNC WebSocket".to_owned());
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(format!("WebSocket read error: {e}")),
                None => return Err("VNC WebSocket stream ended".to_owned()),
            }
        }
        for b in dst.iter_mut() {
            *b = self.buf.pop_front().expect("checked buffer length");
        }
        Ok(())
    }

    async fn read_u8(&mut self) -> Result<u8, String> {
        let mut b = [0u8; 1];
        self.read_exact(&mut b).await?;
        Ok(b[0])
    }

    async fn read_u16(&mut self) -> Result<u16, String> {
        let mut b = [0u8; 2];
        self.read_exact(&mut b).await?;
        Ok(u16::from_be_bytes(b))
    }

    async fn read_u32(&mut self) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b).await?;
        Ok(u32::from_be_bytes(b))
    }

    async fn skip_exact(&mut self, mut remaining: usize) -> Result<(), String> {
        let mut scratch = [0u8; 1024];
        while remaining > 0 {
            let step = remaining.min(scratch.len());
            self.read_exact(&mut scratch[..step]).await?;
            remaining -= step;
        }
        Ok(())
    }

    fn into_stream_and_leftover(
        self,
    ) -> (
        SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
        Vec<u8>,
    ) {
        let leftover: Vec<u8> = self.buf.into_iter().collect();
        (self.stream, leftover)
    }
}

/// Non-blocking incremental RFB 3.8 server-to-client frame parser.
///
/// Parses complete messages/rectangles from an internal contiguous byte buffer without awaiting
/// I/O, returning cleanly when more WebSocket bytes are required so `tokio::select!` stays
/// responsive to `cancel` and outgoing input commands at all times.
#[derive(Debug)]
enum ServerParseState {
    Idle,
    FramebufferUpdateHeader,
    FramebufferRectHeader {
        remaining_rects: u16,
        had_resize: bool,
    },
    FramebufferRectPayload {
        remaining_rects: u16,
        had_resize: bool,
        rect: RectHeader,
    },
    ColourMapHeader,
    ColourMapEntries {
        bytes_needed: usize,
    },
    ServerCutTextHeader,
    ServerCutTextBody {
        len: usize,
    },
}

pub(crate) struct IncrementalServerParser {
    buf: Vec<u8>,
    pos: usize,
    state: ServerParseState,
}

pub(crate) struct ParseOutcome {
    pub frame_updated: bool,
    pub resized: bool,
    pub fbu_completed: bool,
    pub fbu_had_resize: bool,
    pub stream_closed: bool,
}

impl IncrementalServerParser {
    pub(crate) fn new(initial: Vec<u8>) -> Self {
        Self {
            buf: initial,
            pos: 0,
            state: ServerParseState::Idle,
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<(), String> {
        self.compact_if_needed();
        if self.available() + chunk.len() > MAX_RX_BUFFER_BYTES {
            return Err("RFB receive buffer exceeded 32 MiB limit".to_owned());
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    fn available(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn peek(&self, n: usize) -> Option<&[u8]> {
        if self.available() < n {
            return None;
        }
        Some(&self.buf[self.pos..self.pos + n])
    }

    fn advance(&mut self, n: usize) {
        self.pos += n;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }

    fn compact_if_needed(&mut self) {
        if self.pos == 0 {
            return;
        }
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos >= 64 * 1024 && self.pos * 2 >= self.buf.len() {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    pub(crate) fn drain<F>(
        &mut self,
        fb: &mut RfbFramebuffer,
        emit: &mut F,
    ) -> Result<ParseOutcome, String>
    where
        F: FnMut(VncStreamEvent) -> bool,
    {
        let mut outcome = ParseOutcome {
            frame_updated: false,
            resized: false,
            fbu_completed: false,
            fbu_had_resize: false,
            stream_closed: false,
        };

        loop {
            match self.state {
                ServerParseState::Idle => {
                    let Some(b) = self.peek(1) else { break };
                    let msg_type = b[0];
                    self.advance(1);
                    match msg_type {
                        0 => self.state = ServerParseState::FramebufferUpdateHeader,
                        1 => self.state = ServerParseState::ColourMapHeader,
                        2 => {} // Bell: 0 extra bytes
                        3 => self.state = ServerParseState::ServerCutTextHeader,
                        other => {
                            return Err(format!("unsupported RFB server message type {other}"));
                        }
                    }
                }
                ServerParseState::FramebufferUpdateHeader => {
                    let Some(h) = self.peek(3) else { break };
                    let num_rects = u16::from_be_bytes([h[1], h[2]]);
                    self.advance(3);
                    if num_rects == 0 {
                        outcome.fbu_completed = true;
                        self.state = ServerParseState::Idle;
                    } else {
                        self.state = ServerParseState::FramebufferRectHeader {
                            remaining_rects: num_rects,
                            had_resize: false,
                        };
                    }
                }
                ServerParseState::FramebufferRectHeader {
                    remaining_rects,
                    had_resize,
                } => {
                    let Some(h) = self.peek(12) else { break };
                    let rect = RectHeader {
                        x: u16::from_be_bytes([h[0], h[1]]),
                        y: u16::from_be_bytes([h[2], h[3]]),
                        width: u16::from_be_bytes([h[4], h[5]]),
                        height: u16::from_be_bytes([h[6], h[7]]),
                        encoding: i32::from_be_bytes([h[8], h[9], h[10], h[11]]),
                    };
                    self.advance(12);
                    if rect.encoding == ENCODING_DESKTOP_SIZE {
                        fb.resize(rect.width, rect.height)
                            .map_err(|e| e.to_string())?;
                        outcome.resized = true;
                        if !emit(VncStreamEvent::resized(rect.width, rect.height)) {
                            outcome.stream_closed = true;
                            return Ok(outcome);
                        }
                        self.finish_rect(remaining_rects, true, &mut outcome);
                    } else {
                        // Validate bounds BEFORE waiting on / allocating rectangle payload.
                        fb.validate_rect(rect.x, rect.y, rect.width, rect.height)
                            .map_err(|e| e.to_string())?;
                        self.state = ServerParseState::FramebufferRectPayload {
                            remaining_rects,
                            had_resize,
                            rect,
                        };
                    }
                }
                ServerParseState::FramebufferRectPayload {
                    remaining_rects,
                    had_resize,
                    ref rect,
                } => {
                    let rect_clone = rect.clone();
                    match rect_clone.encoding {
                        ENCODING_RAW => {
                            let len = usize::from(rect_clone.width)
                                .checked_mul(usize::from(rect_clone.height))
                                .and_then(|px| px.checked_mul(4))
                                .ok_or_else(|| "raw rectangle byte size overflow".to_owned())?;
                            let Some(payload) = self.peek(len) else {
                                break;
                            };
                            fb.apply_raw(&rect_clone, payload)
                                .map_err(|e| e.to_string())?;
                            self.advance(len);
                            outcome.frame_updated = true;
                            self.finish_rect(remaining_rects, had_resize, &mut outcome);
                        }
                        ENCODING_COPYRECT => {
                            let Some(p) = self.peek(4) else { break };
                            let src_x = u16::from_be_bytes([p[0], p[1]]);
                            let src_y = u16::from_be_bytes([p[2], p[3]]);
                            self.advance(4);
                            fb.apply_copy_rect(&rect_clone, src_x, src_y)
                                .map_err(|e| e.to_string())?;
                            outcome.frame_updated = true;
                            self.finish_rect(remaining_rects, had_resize, &mut outcome);
                        }
                        ENCODING_ZLIB | ENCODING_ZRLE => {
                            let Some(len_bytes) = self.peek(4) else {
                                break;
                            };
                            let zlen = u32::from_be_bytes([
                                len_bytes[0],
                                len_bytes[1],
                                len_bytes[2],
                                len_bytes[3],
                            ]) as usize;
                            if zlen > MAX_COMPRESSED_RECT_BYTES {
                                return Err("compressed rectangle payload too large".to_owned());
                            }
                            let Some(full) = self.peek(4 + zlen) else {
                                break;
                            };
                            let compressed = &full[4..4 + zlen];
                            if rect_clone.encoding == ENCODING_ZLIB {
                                fb.apply_zlib(&rect_clone, compressed)
                                    .map_err(|e| e.to_string())?;
                            } else {
                                fb.apply_zrle(&rect_clone, compressed)
                                    .map_err(|e| e.to_string())?;
                            }
                            self.advance(4 + zlen);
                            outcome.frame_updated = true;
                            self.finish_rect(remaining_rects, had_resize, &mut outcome);
                        }
                        other => {
                            return Err(format!("unsupported RFB rectangle encoding {other}"));
                        }
                    }
                }
                ServerParseState::ColourMapHeader => {
                    let Some(h) = self.peek(5) else { break };
                    let count = usize::from(u16::from_be_bytes([h[3], h[4]]));
                    self.advance(5);
                    self.state = ServerParseState::ColourMapEntries {
                        bytes_needed: count * 6,
                    };
                }
                ServerParseState::ColourMapEntries { bytes_needed } => {
                    if self.available() < bytes_needed {
                        break;
                    }
                    self.advance(bytes_needed);
                    self.state = ServerParseState::Idle;
                }
                ServerParseState::ServerCutTextHeader => {
                    let Some(h) = self.peek(7) else { break };
                    let len = u32::from_be_bytes([h[3], h[4], h[5], h[6]]) as usize;
                    if len > MAX_SERVER_CUT_BYTES {
                        return Err("ServerCutText payload too large".to_owned());
                    }
                    self.advance(7);
                    self.state = ServerParseState::ServerCutTextBody { len };
                }
                ServerParseState::ServerCutTextBody { len } => {
                    let Some(slice) = self.peek(len) else { break };
                    let text = decode_rfb_cut_text(slice.to_vec());
                    self.advance(len);
                    self.state = ServerParseState::Idle;
                    if !emit(VncStreamEvent::clipboard(text)) {
                        outcome.stream_closed = true;
                        return Ok(outcome);
                    }
                }
            }
        }

        self.compact_if_needed();
        Ok(outcome)
    }

    fn finish_rect(&mut self, remaining_rects: u16, had_resize: bool, outcome: &mut ParseOutcome) {
        if remaining_rects <= 1 {
            outcome.fbu_completed = true;
            outcome.fbu_had_resize |= had_resize;
            self.state = ServerParseState::Idle;
        } else {
            self.state = ServerParseState::FramebufferRectHeader {
                remaining_rects: remaining_rects - 1,
                had_resize,
            };
        }
    }
}

/// Run a single VNC session until cancelled, disconnected, or failed.
pub async fn run_vnc_session<F>(
    session_id: String,
    req: VncConnectRequest,
    mut cmd_rx: mpsc::Receiver<VncClientCmd>,
    cancel: CancellationToken,
    mut emit: F,
) where
    F: FnMut(VncStreamEvent) -> bool,
{
    let max_fps = req.max_fps.unwrap_or(30).clamp(5, 60);
    let frame_interval = Duration::from_millis((1000u64 / u64::from(max_fps)).max(16));

    let mut ws_req = match req.ws_url.as_str().into_client_request() {
        Ok(r) => r,
        Err(err) => {
            let _ = emit(VncStreamEvent::disconnected(
                None,
                format!("invalid VNC WebSocket URL: {err}"),
                false,
            ));
            return;
        }
    };

    if !req.protocols.is_empty()
        && let Ok(hdr) = req.protocols.join(", ").parse()
    {
        ws_req.headers_mut().insert("Sec-WebSocket-Protocol", hdr);
    }

    let ws_stream = match tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = emit(VncStreamEvent::disconnected(
                Some(1000),
                "cancelled".to_owned(),
                false,
            ));
            return;
        }
        res = tokio::time::timeout(CONNECT_TIMEOUT, connect_async(ws_req)) => res,
    } {
        Ok(Ok((stream, _))) => stream,
        Ok(Err(err)) => {
            tracing::warn!(session_id = %session_id, "VNC WebSocket connect failed: {err}");
            let _ = emit(VncStreamEvent::disconnected(
                None,
                format!("connect failed: {err}"),
                true,
            ));
            return;
        }
        Err(_) => {
            let _ = emit(VncStreamEvent::disconnected(
                None,
                "connect timed out".to_owned(),
                true,
            ));
            return;
        }
    };

    let (mut ws_write, ws_read) = ws_stream.split();
    let mut hs_reader = WsHandshakeReader::new(ws_read);

    // 1. RFB 3.8 Handshake (bounded by HANDSHAKE_TIMEOUT).
    let handshake_res = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(("cancelled".to_owned(), false)),
        res = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            perform_handshake(&mut hs_reader, &mut ws_write, &req.password).await
        }) => match res {
            Ok(Ok(init)) => Ok(init),
            Ok(Err((msg, rec))) => Err((msg, rec)),
            Err(_) => Err(("RFB handshake timed out".to_owned(), true)),
        }
    };

    let (init_w, init_h, desktop_name) = match handshake_res {
        Ok(v) => v,
        Err((reason, mut recoverable)) => {
            if matches!(hs_reader.close_code, Some(1008 | 1003)) {
                recoverable = false;
            }
            let _ = ws_write.send(WsMessage::Close(None)).await;
            let _ = emit(VncStreamEvent::disconnected(
                hs_reader.close_code,
                hs_reader.close_reason.unwrap_or(reason),
                recoverable,
            ));
            return;
        }
    };

    let mut fb = match RfbFramebuffer::new(init_w, init_h) {
        Ok(f) => f,
        Err(err) => {
            let _ = ws_write.send(WsMessage::Close(None)).await;
            let _ = emit(VncStreamEvent::disconnected(None, err.to_string(), false));
            return;
        }
    };

    // 2. Negotiate RGBA8888 pixel format, encodings, and initial full frame request.
    let encodings = [
        ENCODING_ZRLE,
        ENCODING_ZLIB,
        ENCODING_COPYRECT,
        ENCODING_RAW,
        ENCODING_DESKTOP_SIZE,
    ];
    let setup_msgs = [
        encode_set_pixel_format_rgba8888().to_vec(),
        encode_set_encodings(&encodings),
        encode_framebuffer_update_request(false, 0, 0, fb.width(), fb.height()).to_vec(),
    ];
    for payload in setup_msgs {
        if ws_write
            .send(WsMessage::Binary(payload.into()))
            .await
            .is_err()
        {
            let _ = emit(VncStreamEvent::disconnected(
                None,
                "failed to send RFB setup".to_owned(),
                true,
            ));
            return;
        }
    }

    tracing::info!(
        session_id = %session_id,
        width = fb.width(),
        height = fb.height(),
        "VNC RFB 3.8 session connected"
    );

    if !emit(VncStreamEvent::connected(
        fb.width(),
        fb.height(),
        desktop_name,
    )) {
        let _ = ws_write.send(WsMessage::Close(None)).await;
        return;
    }

    // 3. Full-duplex non-blocking frame & input loop with frame pacing.
    let (mut ws_read, leftover) = hs_reader.into_stream_and_leftover();
    let mut parser = IncrementalServerParser::new(leftover);

    let mut fb_dirty = false;
    let mut sent_first_frame = false;
    let mut last_emit = Instant::now() - frame_interval;
    let mut pace_tick = tokio::time::interval(frame_interval);
    pace_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut close_code: Option<u16> = None;
    let mut disconnect_reason = "disconnected".to_owned();
    let mut recoverable = true;

    // Drain any bytes that arrived piggybacked on the ServerInit WebSocket frame.
    if parser.available() > 0 {
        match parser.drain(&mut fb, &mut emit) {
            Ok(out) => {
                if out.stream_closed {
                    let _ = ws_write.send(WsMessage::Close(None)).await;
                    return;
                }
                if out.fbu_completed {
                    let req = encode_framebuffer_update_request(
                        !out.fbu_had_resize,
                        0,
                        0,
                        fb.width(),
                        fb.height(),
                    );
                    let _ = ws_write.send(WsMessage::Binary(req.to_vec().into())).await;
                }
                if out.frame_updated {
                    fb_dirty = true;
                }
            }
            Err(err) => {
                let _ = ws_write.send(WsMessage::Close(None)).await;
                let _ = emit(VncStreamEvent::disconnected(None, err, false));
                return;
            }
        }
    }

    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    recoverable = false;
                    break;
                };
                let wire = encode_cmd_wire(cmd);
                if ws_write.send(WsMessage::Binary(wire.into())).await.is_err() {
                    disconnect_reason = "failed to send RFB input".to_owned();
                    break;
                }
            }
            _ = cancel.cancelled() => {
                // Flush any queued key-up / button-up release frames before closing WS (`design.md` §6.4).
                let _ = tokio::time::timeout(CANCEL_FLUSH_TIMEOUT, async {
                    while let Ok(pending) = cmd_rx.try_recv() {
                        let wire = encode_cmd_wire(pending);
                        if ws_write.send(WsMessage::Binary(wire.into())).await.is_err() {
                            break;
                        }
                    }
                }).await;
                disconnect_reason = "cancelled".to_owned();
                recoverable = false;
                break;
            }
            _ = pace_tick.tick(), if fb_dirty => {
                if !emit(VncStreamEvent::frame(
                    fb.width(),
                    fb.height(),
                    fb.rgba().to_vec(),
                )) {
                    recoverable = false;
                    break;
                }
                fb_dirty = false;
                sent_first_frame = true;
                last_emit = Instant::now();
            }
            ws_item = ws_read.next() => {
                match ws_item {
                    Some(Ok(WsMessage::Binary(b))) => {
                        if let Err(err) = parser.push(&b) {
                            disconnect_reason = err;
                            recoverable = false;
                            break;
                        }
                        match parser.drain(&mut fb, &mut emit) {
                            Ok(out) => {
                                if out.stream_closed {
                                    recoverable = false;
                                    break;
                                }
                                if out.fbu_completed {
                                    let req = encode_framebuffer_update_request(
                                        !out.fbu_had_resize,
                                        0,
                                        0,
                                        fb.width(),
                                        fb.height(),
                                    );
                                    if ws_write.send(WsMessage::Binary(req.to_vec().into())).await.is_err() {
                                        disconnect_reason = "failed sending FramebufferUpdateRequest".to_owned();
                                        break;
                                    }
                                }
                                // Only emit a rendered frame when real pixel data arrived (not blank resize backdrop).
                                if out.frame_updated {
                                    fb_dirty = true;
                                    if !sent_first_frame || last_emit.elapsed() >= frame_interval {
                                        if !emit(VncStreamEvent::frame(
                                            fb.width(),
                                            fb.height(),
                                            fb.rgba().to_vec(),
                                        )) {
                                            recoverable = false;
                                            break;
                                        }
                                        fb_dirty = false;
                                        sent_first_frame = true;
                                        last_emit = Instant::now();
                                    }
                                }
                            }
                            Err(err) => {
                                disconnect_reason = err;
                                break;
                            }
                        }
                    }
                    Some(Ok(WsMessage::Ping(p))) => {
                        let _ = ws_write.send(WsMessage::Pong(p)).await;
                    }
                    Some(Ok(WsMessage::Pong(_))) => {}
                    Some(Ok(WsMessage::Close(frame))) => {
                        if let Some(cf) = frame {
                            let code: u16 = cf.code.into();
                            close_code = Some(code);
                            disconnect_reason = cf.reason.to_string();
                        }
                        break;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        disconnect_reason = format!("WebSocket error: {err}");
                        break;
                    }
                    None => {
                        disconnect_reason = "VNC stream closed by server".to_owned();
                        break;
                    }
                }
            }
        }
    }

    if matches!(close_code, Some(1008 | 1003)) {
        recoverable = false;
    }
    let _ = ws_write.send(WsMessage::Close(None)).await;
    let _ = emit(VncStreamEvent::disconnected(
        close_code,
        disconnect_reason,
        recoverable,
    ));
}

async fn perform_handshake<S>(
    reader: &mut WsHandshakeReader,
    ws_write: &mut S,
    password: &str,
) -> Result<(u16, u16, String), (String, bool)>
where
    S: futures_util::Sink<WsMessage> + Unpin,
{
    let mut server_ver = [0u8; 12];
    reader
        .read_exact(&mut server_ver)
        .await
        .map_err(|e| (e, true))?;
    if !server_ver.starts_with(b"RFB ") {
        return Err(("unexpected RFB server banner".to_owned(), false));
    }

    ws_write
        .send(WsMessage::Binary(RFB_VERSION_3_8.as_slice().into()))
        .await
        .map_err(|_| ("failed sending RFB version".to_owned(), true))?;

    let sec_count = reader.read_u8().await.map_err(|e| (e, true))?;
    if sec_count == 0 {
        let reason_len = reader.read_u32().await.map_err(|e| (e, true))? as usize;
        let clamped = reason_len.min(1024);
        let mut reason = vec![0u8; clamped];
        reader
            .read_exact(&mut reason)
            .await
            .map_err(|e| (e, true))?;
        return Err((
            format!(
                "RFB server rejected connection: {}",
                String::from_utf8_lossy(&reason)
            ),
            false,
        ));
    }
    let mut sec_types = vec![0u8; usize::from(sec_count)];
    reader
        .read_exact(&mut sec_types)
        .await
        .map_err(|e| (e, true))?;

    let chosen = if sec_types.contains(&2) && !password.is_empty() {
        2u8
    } else if sec_types.contains(&1) {
        1u8
    } else if sec_types.contains(&2) {
        2u8
    } else {
        return Err((
            "no supported RFB security type (need 1 or 2)".to_owned(),
            false,
        ));
    };

    ws_write
        .send(WsMessage::Binary(vec![chosen].into()))
        .await
        .map_err(|_| ("failed sending RFB security type".to_owned(), true))?;

    if chosen == 2 {
        let mut challenge = [0u8; 16];
        reader
            .read_exact(&mut challenge)
            .await
            .map_err(|e| (e, true))?;
        let response = vnc_encrypt_challenge(password, &challenge);
        ws_write
            .send(WsMessage::Binary(response.to_vec().into()))
            .await
            .map_err(|_| ("failed sending VNC auth response".to_owned(), true))?;
    }

    let sec_result = reader.read_u32().await.map_err(|e| (e, true))?;
    if sec_result != 0 {
        // RFC 6143 §7.1.3: RFB 3.8 follows failed SecurityResult with u32 reason_len + UTF-8/ASCII reason.
        let detail = match reader.read_u32().await {
            Ok(rlen) if rlen > 0 => {
                let capped = (rlen as usize).min(1024);
                let mut rbuf = vec![0u8; capped];
                if reader.read_exact(&mut rbuf).await.is_ok() {
                    format!(
                        "VNC authentication failed: {}",
                        String::from_utf8_lossy(&rbuf)
                    )
                } else {
                    "VNC authentication failed".to_owned()
                }
            }
            _ => "VNC authentication failed".to_owned(),
        };
        return Err((detail, false));
    }

    // ClientInit: shared = 1
    ws_write
        .send(WsMessage::Binary(vec![1u8].into()))
        .await
        .map_err(|_| ("failed sending ClientInit".to_owned(), true))?;

    // ServerInit: width(2) + height(2) + pixel_format(16) + name_len(4) + name
    let width = reader.read_u16().await.map_err(|e| (e, true))?;
    let height = reader.read_u16().await.map_err(|e| (e, true))?;
    let mut server_pf = [0u8; 16];
    reader
        .read_exact(&mut server_pf)
        .await
        .map_err(|e| (e, true))?;
    let name_len = reader.read_u32().await.map_err(|e| (e, true))? as usize;
    if name_len > MAX_HANDSHAKE_NAME_BYTES {
        return Err(("RFB desktop name length exceeds 64 KiB".to_owned(), false));
    }
    let clamped_name = name_len.min(4096);
    let mut name_bytes = vec![0u8; clamped_name];
    reader
        .read_exact(&mut name_bytes)
        .await
        .map_err(|e| (e, true))?;
    if name_len > clamped_name {
        reader
            .skip_exact(name_len - clamped_name)
            .await
            .map_err(|e| (e, true))?;
    }
    let desktop_name = decode_rfb_cut_text(name_bytes);
    Ok((width, height, desktop_name))
}
