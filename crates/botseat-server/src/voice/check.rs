//! Connectivity probe & TTS audio preview (`POST /api/v0/server-settings/voice/check`, `FP-068`).
//!
//! - Uses saved settings resolved through the single `resolve_effective_route` function.
//! - 10s hard timeout, cancellable by serialized settings switching, zero session/message/run creation.
//! - `stage = "tts" && preview = true` returns `200 audio/wav` (24kHz mono PCM16 WAV).

use std::time::{Duration, Instant};

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_messaging::voice::{VoiceProviderRegistry, encode_pcm16_wav};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::{ApiError, ApiResult};
use crate::voice::settings::EffectiveVoiceRuntimePlan;

const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCheckRequest {
    pub stage: String,
    #[serde(default)]
    pub preview: bool,
}

pub async fn run_voice_check(
    plan: &EffectiveVoiceRuntimePlan,
    req: &VoiceCheckRequest,
    cancel: CancellationToken,
) -> ApiResult<Response> {
    let stage = req.stage.trim().to_ascii_lowercase();
    if !matches!(stage.as_str(), "stt" | "tts") {
        return Err(ApiError::bad_request(
            "invalid_request",
            "stage must be 'stt' or 'tts'",
        ));
    }

    let start = Instant::now();
    let check_cancel = cancel.child_token();

    if stage == "stt" {
        let Some(stt_cfg) = &plan.stt_stage else {
            return Ok(no_store_json(json!({
                "stage": "stt",
                "ok": false,
                "latencyMs": start.elapsed().as_millis() as u64,
                "code": "voice_provider_unconfigured",
                "message": plan.effective_route.stt.reason.as_deref().unwrap_or("STT route is not configured"),
            })));
        };

        let factory = match VoiceProviderRegistry::build_stt(stt_cfg) {
            Ok(f) => f,
            Err(e) => {
                return Ok(no_store_json(json!({
                    "stage": "stt",
                    "ok": false,
                    "latencyMs": start.elapsed().as_millis() as u64,
                    "code": e.code,
                    "message": e.message,
                })));
            }
        };

        let res = tokio::time::timeout(CHECK_TIMEOUT, factory.check_connection(check_cancel)).await;
        return match res {
            Ok(Ok(())) => Ok(no_store_json(json!({
                "stage": "stt",
                "ok": true,
                "latencyMs": start.elapsed().as_millis() as u64,
                "code": "ok",
            }))),
            Ok(Err(e)) => Ok(no_store_json(json!({
                "stage": "stt",
                "ok": false,
                "latencyMs": start.elapsed().as_millis() as u64,
                "code": e.code,
                "message": e.message,
            }))),
            Err(_) => Ok(no_store_json(json!({
                "stage": "stt",
                "ok": false,
                "latencyMs": start.elapsed().as_millis() as u64,
                "code": "voice_check_timeout",
                "message": "Voice STT check timed out (10s)",
            }))),
        };
    }

    // stage == "tts"
    let Some(tts_cfg) = &plan.tts_stage else {
        return Ok(no_store_json(json!({
            "stage": "tts",
            "ok": false,
            "latencyMs": start.elapsed().as_millis() as u64,
            "code": "voice_provider_unconfigured",
            "message": plan.effective_route.tts.reason.as_deref().unwrap_or("TTS route is not configured"),
        })));
    };

    let factory = match VoiceProviderRegistry::build_tts(tts_cfg) {
        Ok(f) => f,
        Err(e) => {
            return Ok(no_store_json(json!({
                "stage": "tts",
                "ok": false,
                "latencyMs": start.elapsed().as_millis() as u64,
                "code": e.code,
                "message": e.message,
            })));
        }
    };

    let sample_text = if tts_cfg
        .language
        .as_deref()
        .is_some_and(|l| l.to_ascii_lowercase().starts_with("en"))
    {
        "Hello, BotSeat voice check succeeded."
    } else {
        "你好，实时语音连通性测试成功。"
    };

    let synth_fut = async {
        let (sess, mut rx) = factory.open_session(None, check_cancel.clone()).await?;
        sess.send_text(sample_text).await?;
        sess.finish().await?;
        let mut pcm = Vec::new();
        while let Some(item) = rx.recv().await {
            let chunk = item?;
            pcm.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, botseat_messaging::voice::VoiceStageError>(pcm)
    };

    match tokio::time::timeout(CHECK_TIMEOUT, synth_fut).await {
        Ok(Ok(pcm)) => {
            if req.preview {
                let wav = encode_pcm16_wav(&pcm, 24_000, 1);
                Ok((
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, HeaderValue::from_static("audio/wav")),
                        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                    ],
                    wav,
                )
                    .into_response())
            } else {
                Ok(no_store_json(json!({
                    "stage": "tts",
                    "ok": true,
                    "latencyMs": start.elapsed().as_millis() as u64,
                    "code": "ok",
                })))
            }
        }
        Ok(Err(e)) => Ok(no_store_json(json!({
            "stage": "tts",
            "ok": false,
            "latencyMs": start.elapsed().as_millis() as u64,
            "code": e.code,
            "message": e.message,
        }))),
        Err(_) => Ok(no_store_json(json!({
            "stage": "tts",
            "ok": false,
            "latencyMs": start.elapsed().as_millis() as u64,
            "code": "voice_check_timeout",
            "message": "Voice TTS check timed out (10s)",
        }))),
    }
}

fn no_store_json(val: serde_json::Value) -> Response {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(val),
    )
        .into_response()
}
