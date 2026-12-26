//! Native duplex `GeminiLiveSession` implementing `RealtimeVoiceBrain` (`FP-070`):
//! - WS `BidiGenerateContent` with `contextWindowCompression` and `sessionResumption`
//! - Pre-warmed `LiveVoiceSeedContext` injected with `turnComplete: false`
//! - Seamless reconnect on `goAway` using the latest `sessionResumptionUpdate.newHandle`
//! - Bidirectional audio, transcripts, screen frames + AX controls context, and tool calls.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::LiveVoiceSeedContext;
use botseat_messaging::voice::{sanitize_voice_error_text, to_ws_url};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;

use crate::voice::brain::{BrainEvent, BrainToolCall, BrainToolResponse, RealtimeVoiceBrain};
use crate::voice::opus::pcm16_to_le_bytes;

#[derive(Debug, Clone)]
pub struct GeminiLiveConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
}

enum LiveCmd {
    Audio(Vec<u8>),
    EndInput,
    ScreenFrame {
        jpeg_b64: String,
        ax_summary: String,
    },
    ToolResponse(BrainToolResponse),
    Announce(String),
    Interrupt,
    Close,
}

pub struct GeminiLiveSession {
    cfg: GeminiLiveConfig,
    cmd_tx: Mutex<Option<mpsc::UnboundedSender<LiveCmd>>>,
    cancel: CancellationToken,
    resumption_count: Arc<AtomicUsize>,
}

impl GeminiLiveSession {
    pub fn new(cfg: GeminiLiveConfig) -> Self {
        Self {
            cfg,
            cmd_tx: Mutex::new(None),
            cancel: CancellationToken::new(),
            resumption_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn resumption_count(&self) -> usize {
        self.resumption_count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RealtimeVoiceBrain for GeminiLiveSession {
    fn engine_name(&self) -> &'static str {
        "gemini_live"
    }

    async fn connect(
        &self,
        seed: LiveVoiceSeedContext,
    ) -> Result<mpsc::UnboundedReceiver<BrainEvent>, String> {
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<LiveCmd>();
        *self.cmd_tx.lock().await = Some(cmd_tx);

        // Perform initial WS handshake synchronously so caller knows immediately if fallback to
        // Classic is needed (`live_brain_unavailable`).
        let setup_started = std::time::Instant::now();
        let (ws, initial_msg) = open_gemini_live_ws(&self.cfg, &seed, None).await?;
        let setup_ms = setup_started.elapsed().as_millis() as u64;
        tracing::info!(
            setup_ms,
            resumption_count = 0usize,
            reason_code = "connected",
            "Gemini Live session established"
        );
        let cfg = self.cfg.clone();
        let cancel = self.cancel.clone();
        let resumptions = Arc::clone(&self.resumption_count);

        tokio::spawn(async move {
            let mut active_ws = ws;
            let mut pending_first_msg = initial_msg;
            let mut latest_handle: Option<String> = None;
            let mut turn_state = GeminiTurnTranscriptState::new();

            'outer: loop {
                let (mut sink, mut stream) = active_ws.split();
                let mut need_resume = false;

                loop {
                    let msg_opt = pending_first_msg.take().map(Ok);
                    let incoming = if let Some(m) = msg_opt {
                        Some(m)
                    } else {
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                let _ = sink.send(WsMsg::Close(None)).await;
                                break 'outer;
                            }
                            cmd = cmd_rx.recv() => {
                                match cmd {
                                    Some(LiveCmd::Audio(pcm)) => {
                                        let msg = json!({
                                            "realtimeInput": {
                                                "audio": {
                                                    "mimeType": "audio/pcm;rate=16000",
                                                    "data": STANDARD.encode(&pcm),
                                                }
                                            }
                                        });
                                        if sink.send(WsMsg::Text(msg.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(LiveCmd::EndInput) => {
                                        let msg = json!({
                                            "realtimeInput": {
                                                "audioStreamEnd": true
                                            }
                                        });
                                        if sink.send(WsMsg::Text(msg.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(LiveCmd::ScreenFrame { jpeg_b64, ax_summary }) => {
                                        let frame_msg = json!({
                                            "realtimeInput": {
                                                "video": {
                                                    "mimeType": "image/jpeg",
                                                    "data": jpeg_b64,
                                                }
                                            }
                                        });
                                        let _ = sink.send(WsMsg::Text(frame_msg.to_string().into())).await;
                                        if !ax_summary.is_empty() {
                                            let ctx = json!({
                                                "clientContent": {
                                                    "turns": [{
                                                        "role": "user",
                                                        "parts": [{ "text": format!("[controlsContext]\n{ax_summary}") }]
                                                    }],
                                                    "turnComplete": false
                                                }
                                            });
                                            let _ = sink.send(WsMsg::Text(ctx.to_string().into())).await;
                                        }
                                    }
                                    Some(LiveCmd::ToolResponse(resp)) => {
                                        let msg = json!({
                                            "toolResponse": {
                                                "functionResponses": [{
                                                    "id": resp.call_id,
                                                    "name": resp.tool,
                                                    "response": resp.result,
                                                }]
                                            }
                                        });
                                        if sink.send(WsMsg::Text(msg.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(LiveCmd::Announce(text)) => {
                                        let msg = json!({
                                            "clientContent": {
                                                "turns": [{
                                                    "role": "user",
                                                    "parts": [{ "text": format!("[Background task finished, summarize aloud briefly]: {text}") }]
                                                }],
                                                "turnComplete": true
                                            }
                                        });
                                        let _ = sink.send(WsMsg::Text(msg.to_string().into())).await;
                                    }
                                    Some(LiveCmd::Interrupt) => {
                                        let _ = ev_tx.send(BrainEvent::Interrupted);
                                    }
                                    Some(LiveCmd::Close) | None => {
                                        let _ = sink.send(WsMsg::Close(None)).await;
                                        break 'outer;
                                    }
                                }
                                continue;
                            }
                            msg = stream.next() => msg,
                        }
                    };
                    match incoming {
                        Some(Ok(WsMsg::Text(txt))) => {
                            if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                                handle_gemini_live_json(
                                    &val,
                                    &ev_tx,
                                    &mut latest_handle,
                                    &mut need_resume,
                                    &mut turn_state,
                                );
                                if need_resume {
                                    let _ = sink.send(WsMsg::Close(None)).await;
                                    break;
                                }
                            }
                        }
                        Some(Ok(WsMsg::Binary(bytes))) => {
                            if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                                handle_gemini_live_json(
                                    &val,
                                    &ev_tx,
                                    &mut latest_handle,
                                    &mut need_resume,
                                    &mut turn_state,
                                );
                                if need_resume {
                                    let _ = sink.send(WsMsg::Close(None)).await;
                                    break;
                                }
                            }
                        }
                        Some(Ok(WsMsg::Close(_))) | None => break,
                        Some(Err(_)) => break,
                        Some(Ok(_)) => {}
                    }
                }

                if need_resume && !cancel.is_cancelled() {
                    let resume_started = std::time::Instant::now();
                    if let Ok((reconnected, early_msg)) =
                        open_gemini_live_ws(&cfg, &seed, latest_handle.as_deref()).await
                    {
                        let count = resumptions.fetch_add(1, Ordering::SeqCst) + 1;
                        let setup_ms = resume_started.elapsed().as_millis() as u64;
                        tracing::info!(
                            setup_ms,
                            resumption_count = count,
                            reason_code = "go_away_resumed",
                            "Gemini Live session resumed after goAway"
                        );
                        active_ws = reconnected;
                        pending_first_msg = early_msg;
                        continue 'outer;
                    }
                }

                if !cancel.is_cancelled() {
                    let _ = ev_tx.send(BrainEvent::Unavailable {
                        reason: "live_brain_unavailable".to_owned(),
                    });
                }
                break 'outer;
            }
        });

        Ok(ev_rx)
    }

    async fn send_audio_16k(&self, samples_16k: &[i16]) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::Audio(pcm16_to_le_bytes(samples_16k)));
        }
    }

    async fn end_input(&self) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::EndInput);
        }
    }

    async fn update_screen_frame(&self, jpeg_base64: String, ax_summary: String) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::ScreenFrame {
                jpeg_b64: jpeg_base64,
                ax_summary,
            });
        }
    }

    async fn submit_tool_response(&self, resp: BrainToolResponse) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::ToolResponse(resp));
        }
    }

    async fn announce_when_idle(&self, text: String) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::Announce(text));
        }
    }

    async fn interrupt(&self) {
        if let Some(tx) = self.cmd_tx.lock().await.as_ref() {
            let _ = tx.send(LiveCmd::Interrupt);
        }
    }

    async fn close(&self) {
        self.cancel.cancel();
        if let Some(tx) = self.cmd_tx.lock().await.take() {
            let _ = tx.send(LiveCmd::Close);
        }
    }
}

async fn open_gemini_live_ws(
    cfg: &GeminiLiveConfig,
    seed: &LiveVoiceSeedContext,
    resume_handle: Option<&str>,
) -> Result<
    (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Option<WsMsg>,
    ),
    String,
> {
    let path = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
    let url = to_ws_url(&cfg.base_url, path);
    let mut req = url
        .into_client_request()
        .map_err(|e| sanitize_voice_error_text(&e.to_string(), &[&cfg.api_key]))?;
    req.headers_mut().insert(
        "x-goog-api-key",
        HeaderValue::from_str(&cfg.api_key).map_err(|_| "Invalid Gemini API key".to_owned())?,
    );

    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(10), connect_async(req))
        .await
        .map_err(|_| "Gemini Live WS connect timeout".to_owned())?
        .map_err(|e| sanitize_voice_error_text(&e.to_string(), &[&cfg.api_key]))?;

    let mut gen_cfg = json!({
        "responseModalities": ["AUDIO"],
        "speechConfig": {
            "voiceConfig": {
                "prebuiltVoiceConfig": { "voiceName": cfg.voice }
            }
        }
    });
    if let Some(obj) = gen_cfg.as_object_mut() {
        if cfg.model.starts_with("gemini-4") {
            obj.insert(
                "thinkingConfig".to_owned(),
                json!({ "thinkingLevel": "MINIMAL" }),
            );
        } else if cfg.model.starts_with("gemini-2.5") || cfg.model.starts_with("gemini-3.1") {
            obj.insert("thinkingConfig".to_owned(), json!({ "thinkingBudget": 0 }));
        }
    }

    let mut setup = json!({
        "model": format!("models/{}", cfg.model),
        "generationConfig": gen_cfg,
        "realtimeInputConfig": {
            "automaticActivityDetection": {
                "endOfSpeechSensitivity": "END_SENSITIVITY_HIGH",
                "silenceDurationMs": 500
            }
        },
        "systemInstruction": {
            "parts": [{ "text": seed.system_instruction }]
        },
        "contextWindowCompression": {
            "slidingWindow": {}
        },
        "sessionResumption": if let Some(h) = resume_handle {
            json!({ "handle": h })
        } else {
            json!({})
        },
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
    });

    if let Some(obj) = setup.as_object_mut() {
        obj.insert(
            "tools".to_owned(),
            json!([{
                "functionDeclarations": [
                    { "name": "host_screen", "description": "Control host macOS screen via AX controls or normalized 0..1000 coordinates" },
                    { "name": "enable_screen_control", "description": "Enable live host screen control" },
                    { "name": "refresh_screen_controls", "description": "Refresh host AX controls snapshot" },
                    { "name": "dispatch_background_task", "description": "Delegate heavy non-blocking task to background worker" }
                ]
            }]),
        );
    }

    ws.send(WsMsg::Text(json!({ "setup": setup }).to_string().into()))
        .await
        .map_err(|e| sanitize_voice_error_text(&e.to_string(), &[&cfg.api_key]))?;

    // Wait for `setupComplete` (up to 8s on real Gemini Live servers) while preserving any
    // immediate non-setupComplete JSON message from mock servers and failing fast on Close/Err.
    let mut unhandled_first: Option<WsMsg> = None;
    match tokio::time::timeout(Duration::from_secs(8), ws.next()).await {
        Ok(Some(Ok(WsMsg::Close(frame)))) => {
            let detail = frame
                .map(|f| format!("{} {}", u16::from(f.code), f.reason))
                .unwrap_or_else(|| "closed".to_owned());
            return Err(sanitize_voice_error_text(
                &format!("Gemini Live WS closed before setupComplete: {detail}"),
                &[&cfg.api_key],
            ));
        }
        Ok(Some(Err(e))) => {
            return Err(sanitize_voice_error_text(&e.to_string(), &[&cfg.api_key]));
        }
        Ok(None) => {
            return Err("Gemini Live WS closed before setupComplete".to_owned());
        }
        Ok(Some(Ok(first_msg))) => {
            let txt_opt = match &first_msg {
                WsMsg::Text(t) => Some(t.as_str().to_owned()),
                WsMsg::Binary(b) => String::from_utf8(b.to_vec()).ok(),
                _ => None,
            };
            let mut is_setup_complete = false;
            if let Some(txt) = txt_opt
                && let Ok(val) = serde_json::from_str::<Value>(&txt)
            {
                if let Some(err_obj) = val.get("error") {
                    return Err(sanitize_voice_error_text(
                        &err_obj.to_string(),
                        &[&cfg.api_key],
                    ));
                }
                if val.get("setupComplete").is_some()
                    && val.get("serverContent").is_none()
                    && val.get("toolCall").is_none()
                {
                    is_setup_complete = true;
                }
            }
            if !is_setup_complete {
                unhandled_first = Some(first_msg);
            }
        }
        Err(_) => {
            return Err("Gemini Live setupComplete timeout".to_owned());
        }
    }

    // Inject seed conversation turns only on fresh connect (not resumption) with `turnComplete: false`
    if resume_handle.is_none() && !seed.turns.is_empty() {
        let turns: Vec<Value> = seed
            .turns
            .iter()
            .map(|t| {
                let role = if t.role == "assistant" {
                    "model"
                } else {
                    "user"
                };
                json!({
                    "role": role,
                    "parts": [{ "text": t.text }]
                })
            })
            .collect();
        let seed_msg = json!({
            "clientContent": {
                "turns": turns,
                "turnComplete": false
            }
        });
        let _ = ws.send(WsMsg::Text(seed_msg.to_string().into())).await;
    }

    Ok((ws, unhandled_first))
}

struct GeminiTurnTranscriptState {
    turn_id: String,
    pending_user: String,
    flushed_user: String,
}

impl GeminiTurnTranscriptState {
    fn new() -> Self {
        Self {
            turn_id: new_uuid_v7().to_string(),
            pending_user: String::new(),
            flushed_user: String::new(),
        }
    }

    fn flush_user_final(&mut self, ev_tx: &mpsc::UnboundedSender<BrainEvent>) {
        if self.pending_user.trim().is_empty() {
            self.pending_user.clear();
            return;
        }
        let pending = std::mem::take(&mut self.pending_user);
        merge_transcript_chunk(&mut self.flushed_user, &pending);
        let text = self.flushed_user.trim().to_owned();
        if !text.is_empty() {
            let _ = ev_tx.send(BrainEvent::UserFinal {
                turn_id: self.turn_id.clone(),
                text,
            });
        }
    }

    fn advance_turn(&mut self) {
        self.turn_id = new_uuid_v7().to_string();
        self.pending_user.clear();
        self.flushed_user.clear();
    }
}

fn merge_transcript_chunk(acc: &mut String, chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    if acc.is_empty() {
        acc.push_str(chunk);
        return;
    }
    if chunk.starts_with(acc.as_str()) {
        acc.clear();
        acc.push_str(chunk);
    } else if acc.ends_with(chunk) {
        // Ignore duplicate trailing fragment.
    } else {
        acc.push_str(chunk);
    }
}

fn handle_gemini_live_json(
    val: &Value,
    ev_tx: &mpsc::UnboundedSender<BrainEvent>,
    latest_handle: &mut Option<String>,
    need_resume: &mut bool,
    turn: &mut GeminiTurnTranscriptState,
) {
    // 1. Track sessionResumption handle
    if let Some(handle) = val
        .pointer("/sessionResumptionUpdate/newHandle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        *latest_handle = Some(handle.to_owned());
    }

    // 2. Seamless reconnect on `goAway`
    if val.get("goAway").is_some() {
        *need_resume = true;
        return;
    }

    // 3. Tool calls
    if let Some(calls) = val
        .pointer("/toolCall/functionCalls")
        .and_then(Value::as_array)
    {
        turn.flush_user_final(ev_tx);
        for c in calls {
            let call_id = c
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| new_uuid_v7().to_string());
            let tool = c
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let args = c.get("args").cloned().unwrap_or_else(|| json!({}));
            if !tool.is_empty() {
                let _ = ev_tx.send(BrainEvent::ToolCall(BrainToolCall {
                    call_id,
                    tool,
                    args,
                }));
            }
        }
    }

    // 4. Server content (user transcript, assistant text/audio, interrupt, turnComplete)
    if let Some(sc) = val.get("serverContent") {
        let interrupted = sc.get("interrupted").and_then(Value::as_bool) == Some(true);
        if interrupted {
            turn.flush_user_final(ev_tx);
            let _ = ev_tx.send(BrainEvent::Interrupted);
            turn.advance_turn();
        }
        if let Some(t) = sc
            .pointer("/inputTranscription/text")
            .and_then(Value::as_str)
            && !t.is_empty()
        {
            if !turn.flushed_user.is_empty() {
                // Late inputTranscription fragment arriving after assistant started replying:
                // update the finalized user turn in place rather than reopening a bottom partial.
                merge_transcript_chunk(&mut turn.flushed_user, t);
                let text = turn.flushed_user.trim().to_owned();
                if !text.is_empty() {
                    let _ = ev_tx.send(BrainEvent::UserFinal {
                        turn_id: turn.turn_id.clone(),
                        text,
                    });
                }
            } else {
                merge_transcript_chunk(&mut turn.pending_user, t);
                let finished = sc
                    .pointer("/inputTranscription/finished")
                    .and_then(Value::as_bool)
                    == Some(true);
                if finished {
                    turn.flush_user_final(ev_tx);
                } else {
                    let _ = ev_tx.send(BrainEvent::UserPartial {
                        turn_id: turn.turn_id.clone(),
                        text: turn.pending_user.clone(),
                    });
                }
            }
        }
        if let Some(t) = sc
            .pointer("/interimInputTranscription/text")
            .and_then(Value::as_str)
            && !t.is_empty()
            && turn.flushed_user.is_empty()
        {
            let mut preview = turn.pending_user.clone();
            merge_transcript_chunk(&mut preview, t);
            let _ = ev_tx.send(BrainEvent::UserPartial {
                turn_id: turn.turn_id.clone(),
                text: preview,
            });
        }
        if let Some(t) = sc
            .pointer("/outputTranscription/text")
            .and_then(Value::as_str)
        {
            let cleaned = strip_gemini_ctrl_tokens(t);
            if !cleaned.is_empty() {
                turn.flush_user_final(ev_tx);
                let _ = ev_tx.send(BrainEvent::AssistantText {
                    turn_id: turn.turn_id.clone(),
                    text: cleaned,
                });
            }
        }
        if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(Value::as_array) {
            for p in parts {
                if let Some(txt) = p.get("text").and_then(Value::as_str)
                    && !txt.is_empty()
                {
                    turn.flush_user_final(ev_tx);
                    let _ = ev_tx.send(BrainEvent::AssistantText {
                        turn_id: turn.turn_id.clone(),
                        text: txt.to_owned(),
                    });
                }
                if let Some(b64) = p.pointer("/inlineData/data").and_then(Value::as_str)
                    && let Ok(pcm) = STANDARD.decode(b64)
                    && !pcm.is_empty()
                {
                    turn.flush_user_final(ev_tx);
                    let _ = ev_tx.send(BrainEvent::AssistantAudio24k {
                        turn_id: turn.turn_id.clone(),
                        pcm_24k: pcm,
                    });
                }
            }
        }
        if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            turn.flush_user_final(ev_tx);
            let _ = ev_tx.send(BrainEvent::TurnDone {
                turn_id: turn.turn_id.clone(),
            });
            turn.advance_turn();
        }
    }
}

fn strip_gemini_ctrl_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<ctrl") {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 5 && j < bytes.len() && bytes[j] == b'>' {
                i = j + 1;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_live_flushes_user_final_before_assistant_reply() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut handle = None;
        let mut need_resume = false;
        let mut turn = GeminiTurnTranscriptState::new();
        let initial_turn_id = turn.turn_id.clone();

        // Incremental user inputTranscription chunks
        handle_gemini_live_json(
            &json!({ "serverContent": { "inputTranscription": { "text": "可以听到" } } }),
            &tx,
            &mut handle,
            &mut need_resume,
            &mut turn,
        );
        handle_gemini_live_json(
            &json!({ "serverContent": { "inputTranscription": { "text": "我说话吗？" } } }),
            &tx,
            &mut handle,
            &mut need_resume,
            &mut turn,
        );
        // Assistant output arrives -> MUST flush accumulated UserFinal first
        handle_gemini_live_json(
            &json!({ "serverContent": { "outputTranscription": { "text": "可以听到的，声音很清晰。" } } }),
            &tx,
            &mut handle,
            &mut need_resume,
            &mut turn,
        );
        // Trailing user fragment after reply started -> updates UserFinal, not UserPartial
        handle_gemini_live_json(
            &json!({ "serverContent": { "inputTranscription": { "text": "喂" } } }),
            &tx,
            &mut handle,
            &mut need_resume,
            &mut turn,
        );
        handle_gemini_live_json(
            &json!({ "serverContent": { "turnComplete": true } }),
            &tx,
            &mut handle,
            &mut need_resume,
            &mut turn,
        );

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }

        assert_eq!(events.len(), 6);
        assert!(matches!(
            &events[0],
            BrainEvent::UserPartial { turn_id, text } if turn_id == &initial_turn_id && text == "可以听到"
        ));
        assert!(matches!(
            &events[1],
            BrainEvent::UserPartial { turn_id, text } if turn_id == &initial_turn_id && text == "可以听到我说话吗？"
        ));
        assert!(matches!(
            &events[2],
            BrainEvent::UserFinal { turn_id, text } if turn_id == &initial_turn_id && text == "可以听到我说话吗？"
        ));
        assert!(matches!(
            &events[3],
            BrainEvent::AssistantText { turn_id, text } if turn_id == &initial_turn_id && text == "可以听到的，声音很清晰。"
        ));
        assert!(matches!(
            &events[4],
            BrainEvent::UserFinal { turn_id, text } if turn_id == &initial_turn_id && text == "可以听到我说话吗？喂"
        ));
        assert!(matches!(
            &events[5],
            BrainEvent::TurnDone { turn_id } if turn_id == &initial_turn_id
        ));
        assert_ne!(turn.turn_id, initial_turn_id);
    }
}
