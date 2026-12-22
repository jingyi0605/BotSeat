//! Real X11 PNG screenshot capture (`scrot` / `ffmpeg -f x11grab`) and 15 fps MJPEG frame
//! streaming hub (`FP-052`).
//!
//! Enforces a maximum of 3 concurrent subscribers per screen, drops stale frames so slow
//! consumers never accumulate unbounded memory (`watch` channel keeps only the latest frame),
//! and releases the capture channel once the last subscriber disconnects.
//! NEVER serves fake 1x1 placeholder PNGs when no live capture is available.

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, Mutex};

use botseat_core::CoreError;
use bytes::Bytes;
use tokio::sync::watch;

use crate::screen::broker::binary_exists;

pub const FRAME_STREAM_BOUNDARY: &str = "botseat-frame";
pub const MAX_STREAM_SUBSCRIBERS: usize = 3;

const PNG_MAGIC: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Capture a real full-resolution PNG frame from an active X11 `DISPLAY` using `scrot`
/// (with `ffmpeg -f x11grab` fallback). Returns an honest error if capture fails or no X11
/// display is running.
pub fn capture_x11_png(display: &str) -> Result<Bytes, CoreError> {
    if binary_exists("scrot") {
        let tmp_path =
            std::env::temp_dir().join(format!("botseat-frame-{}.png", uuid::Uuid::now_v7()));
        let status = Command::new("scrot")
            .env("DISPLAY", display)
            .args(["-z", "-o"])
            .arg(&tmp_path)
            .output();
        match status {
            Ok(out) if out.status.success() => {
                let bytes = std::fs::read(&tmp_path);
                let _ = std::fs::remove_file(&tmp_path);
                if let Ok(buf) = bytes
                    && buf.starts_with(PNG_MAGIC)
                {
                    return Ok(Bytes::from(buf));
                }
            }
            _ => {
                let _ = std::fs::remove_file(&tmp_path);
            }
        }
    }

    if binary_exists("ffmpeg") {
        let output = Command::new("ffmpeg")
            .env("DISPLAY", display)
            .args([
                "-loglevel",
                "error",
                "-f",
                "x11grab",
                "-i",
                display,
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "pipe:1",
            ])
            .output()
            .map_err(|e| {
                CoreError::unavailable(
                    "screen_capture_failed",
                    format!("Failed to execute ffmpeg x11grab on {display}: {e}"),
                )
            })?;
        if output.status.success() && output.stdout.starts_with(PNG_MAGIC) {
            return Ok(Bytes::from(output.stdout));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CoreError::unavailable(
            "screen_capture_failed",
            format!("ffmpeg x11grab on {display} failed: {stderr}"),
        ));
    }

    Err(CoreError::unavailable(
        "screen_capture_tool_missing",
        format!("Neither scrot nor ffmpeg is available to capture X11 display {display}"),
    ))
}

/// Capture a real JPEG frame from an active X11 `DISPLAY` using `ffmpeg -f x11grab`.
pub fn capture_x11_jpeg(display: &str) -> Result<Bytes, CoreError> {
    if !binary_exists("ffmpeg") {
        return Err(CoreError::unavailable(
            "screen_capture_tool_missing",
            format!("ffmpeg is required for MJPEG capture on {display}"),
        ));
    }
    let output = Command::new("ffmpeg")
        .env("DISPLAY", display)
        .args([
            "-loglevel",
            "error",
            "-f",
            "x11grab",
            "-i",
            display,
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ])
        .output()
        .map_err(|e| {
            CoreError::unavailable(
                "screen_capture_failed",
                format!("Failed to execute ffmpeg mjpeg capture on {display}: {e}"),
            )
        })?;
    if output.status.success() && output.stdout.starts_with(&[0xFF, 0xD8]) {
        return Ok(Bytes::from(output.stdout));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(CoreError::unavailable(
        "screen_capture_failed",
        format!("ffmpeg mjpeg capture on {display} failed: {stderr}"),
    ))
}

struct StreamChannel {
    tx: watch::Sender<Bytes>,
    subscriber_count: usize,
}

#[derive(Default)]
pub struct FrameStreamHub {
    channels: Arc<Mutex<HashMap<String, StreamChannel>>>,
    latest_png: Mutex<HashMap<String, Bytes>>,
}

/// RAII subscription handle that automatically decrements subscriber count and reaps the
/// capture channel on drop of the last subscriber.
pub struct FrameSubscription {
    bot_id: String,
    rx: watch::Receiver<Bytes>,
    channels: Arc<Mutex<HashMap<String, StreamChannel>>>,
}

impl FrameSubscription {
    pub fn latest_frame(&self) -> Bytes {
        self.rx.borrow().clone()
    }

    pub async fn next_frame(&mut self) -> Option<Bytes> {
        self.rx.changed().await.ok()?;
        Some(self.rx.borrow().clone())
    }
}

impl Drop for FrameSubscription {
    fn drop(&mut self) {
        if let Ok(mut map) = self.channels.lock()
            && let Some(ch) = map.get_mut(&self.bot_id)
        {
            ch.subscriber_count = ch.subscriber_count.saturating_sub(1);
            if ch.subscriber_count == 0 {
                map.remove(&self.bot_id);
            }
        }
    }
}

impl FrameStreamHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update_png_frame(&self, bot_id: &str, png: Bytes) {
        self.latest_png
            .lock()
            .expect("png cache mutex poisoned")
            .insert(bot_id.to_owned(), png);
    }

    /// Return the most recently captured PNG frame if one exists (never fabricates a 1x1 dummy).
    pub fn current_png_frame(&self, bot_id: &str) -> Option<Bytes> {
        self.latest_png
            .lock()
            .expect("png cache mutex poisoned")
            .get(bot_id)
            .cloned()
    }

    /// Publish a new MJPEG frame; overwrites any unconsumed older frame for slow subscribers.
    pub fn publish_mjpeg_frame(&self, bot_id: &str, jpeg: Bytes) {
        if let Some(ch) = self
            .channels
            .lock()
            .expect("stream channels mutex poisoned")
            .get(bot_id)
        {
            let _ = ch.tx.send(jpeg);
        }
    }

    /// Subscribe to a screen's MJPEG stream (enforcing max 3 subscribers per screen).
    pub fn subscribe(&self, bot_id: &str) -> Result<FrameSubscription, CoreError> {
        let mut map = self
            .channels
            .lock()
            .expect("stream channels mutex poisoned");
        let ch = map.entry(bot_id.to_owned()).or_insert_with(|| {
            let (tx, _) = watch::channel(Bytes::new());
            StreamChannel {
                tx,
                subscriber_count: 0,
            }
        });
        if ch.subscriber_count >= MAX_STREAM_SUBSCRIBERS {
            return Err(CoreError::unavailable(
                "screen_stream_limit_exceeded",
                format!(
                    "Screen '{bot_id}' already has {MAX_STREAM_SUBSCRIBERS} active stream subscribers"
                ),
            ));
        }
        ch.subscriber_count += 1;
        let rx = ch.tx.subscribe();
        Ok(FrameSubscription {
            bot_id: bot_id.to_owned(),
            rx,
            channels: Arc::clone(&self.channels),
        })
    }

    pub fn subscriber_count(&self, bot_id: &str) -> usize {
        self.channels
            .lock()
            .expect("stream channels mutex poisoned")
            .get(bot_id)
            .map(|c| c.subscriber_count)
            .unwrap_or(0)
    }
}

/// Format a single MJPEG multipart chunk using the canonical `botseat-frame` boundary.
pub fn format_mjpeg_part(jpeg: &[u8]) -> Vec<u8> {
    let header = format!(
        "--{FRAME_STREAM_BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        jpeg.len()
    );
    let mut out = Vec::with_capacity(header.len() + jpeg.len() + 2);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(jpeg);
    out.extend_from_slice(b"\r\n");
    out
}
