//! Pre-warmed WS TTS session pool for warmable cloud engines (Volcengine / Deepgram).

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::voice::{StreamingTtsSession, VoiceStageError, VoiceTtsFactory};

const WARM_TTL: Duration = Duration::from_secs(20);

struct WarmEntry {
    voice: String,
    session: Arc<dyn StreamingTtsSession>,
    rx: mpsc::UnboundedReceiver<Result<Vec<u8>, VoiceStageError>>,
    created_at: Instant,
}

/// Keeps at most 1 pre-warmed TTS WebSocket session ready to minimize first-audio latency.
pub struct WarmTtsPool {
    factory: Arc<dyn VoiceTtsFactory>,
    entry: Mutex<Option<WarmEntry>>,
}

impl WarmTtsPool {
    pub fn new(factory: Arc<dyn VoiceTtsFactory>) -> Self {
        Self {
            factory,
            entry: Mutex::new(None),
        }
    }

    pub fn is_warmable(&self) -> bool {
        self.factory.capabilities().warmable
    }

    /// Pre-open a warm TTS connection if the factory supports warming and none is cached.
    pub async fn warm(&self, voice: Option<&str>, cancel: CancellationToken) {
        if !self.is_warmable() {
            return;
        }
        let target_voice = voice
            .unwrap_or_else(|| self.factory.default_voice())
            .to_owned();
        {
            let guard = self.entry.lock().await;
            if let Some(existing) = guard.as_ref()
                && existing.voice == target_voice
                && existing.created_at.elapsed() < WARM_TTL
            {
                return;
            }
        }
        if let Ok((session, rx)) = self.factory.open_session(Some(&target_voice), cancel).await {
            let mut guard = self.entry.lock().await;
            if let Some(old) = guard.replace(WarmEntry {
                voice: target_voice,
                session,
                rx,
                created_at: Instant::now(),
            }) {
                old.session.abort().await;
            }
        }
    }

    /// Acquire a warm session matching `voice`, or open a fresh session on demand.
    pub async fn acquire(
        &self,
        voice: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingTtsSession>,
            mpsc::UnboundedReceiver<Result<Vec<u8>, VoiceStageError>>,
        ),
        VoiceStageError,
    > {
        let target_voice = voice
            .unwrap_or_else(|| self.factory.default_voice())
            .to_owned();
        let taken = {
            let mut guard = self.entry.lock().await;
            guard.take()
        };
        if let Some(entry) = taken {
            if entry.voice == target_voice && entry.created_at.elapsed() < WARM_TTL {
                return Ok((entry.session, entry.rx));
            }
            entry.session.abort().await;
        }
        self.factory.open_session(Some(&target_voice), cancel).await
    }

    /// Close and release any cached warm TTS session immediately.
    pub async fn close_all(&self) {
        let taken = {
            let mut guard = self.entry.lock().await;
            guard.take()
        };
        if let Some(entry) = taken {
            entry.session.abort().await;
        }
    }
}
