//! Flow-controlled 64-stream mux table with epoch fencing, `128/256 KiB` window credit,
//! `16 MiB` global queue cap, and `Fin` half-close tracking (`FP-092`).

use std::collections::HashMap;

use botseat_core::CoreError;
use botseat_core::host_bridge::{DEFAULT_STREAM_WINDOW, MAX_QUEUE_BYTES, MAX_STREAMS};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct MuxStreamState {
    pub stream_id: u32,
    pub epoch: String,
    pub send_credit: u32,
    pub queued_bytes: usize,
    pub peer_fin: bool,
    pub local_fin: bool,
    pub cancel: CancellationToken,
}

/// Manages active proxied TCP streams on a single `botseat-browser-network.v1` tunnel.
#[derive(Debug, Default)]
pub struct MuxStreamTable {
    current_epoch: Option<String>,
    stream_window: u32,
    total_queued_bytes: usize,
    streams: HashMap<u32, MuxStreamState>,
}

impl MuxStreamTable {
    pub fn new(stream_window: u32) -> Self {
        Self {
            current_epoch: None,
            stream_window: if stream_window == 0 {
                DEFAULT_STREAM_WINDOW
            } else {
                stream_window
            },
            total_queued_bytes: 0,
            streams: HashMap::new(),
        }
    }

    pub fn current_epoch(&self) -> Option<&str> {
        self.current_epoch.as_deref()
    }

    pub fn active_count(&self) -> usize {
        self.streams.len()
    }

    pub fn total_queued_bytes(&self) -> usize {
        self.total_queued_bytes
    }

    /// Install a new active `routeEpoch` and fence/cancel EVERY stream belonging to any prior epoch.
    pub fn set_epoch(&mut self, epoch: String, stream_window: u32) -> Vec<u32> {
        let changed = self.current_epoch.as_deref() != Some(epoch.as_str());
        self.current_epoch = Some(epoch);
        if stream_window > 0 {
            self.stream_window = stream_window;
        }
        if changed {
            self.fence_all()
        } else {
            Vec::new()
        }
    }

    /// Immediately cancel and remove every active stream (on `invalidate`, disconnect, or sleep).
    pub fn fence_all(&mut self) -> Vec<u32> {
        let mut ids = Vec::with_capacity(self.streams.len());
        for (id, st) in self.streams.drain() {
            st.cancel.cancel();
            ids.push(id);
        }
        self.total_queued_bytes = 0;
        ids
    }

    /// Open a stream under `epoch`, enforcing epoch match and the `64` concurrent stream cap.
    pub fn open_stream(
        &mut self,
        stream_id: u32,
        epoch: &str,
    ) -> Result<CancellationToken, CoreError> {
        if self.current_epoch.as_deref() != Some(epoch) {
            return Err(CoreError::conflict(
                "network_epoch_stale",
                format!(
                    "Stream {stream_id} carries stale epoch '{epoch}' (active: {:?})",
                    self.current_epoch
                ),
            ));
        }
        if self.streams.contains_key(&stream_id) {
            return Err(CoreError::conflict(
                "stream_id_duplicate",
                format!("Stream {stream_id} already exists"),
            ));
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(CoreError::unavailable(
                "provider_capacity_exceeded",
                format!("Provider reached maximum {MAX_STREAMS} concurrent streams"),
            ));
        }
        let cancel = CancellationToken::new();
        self.streams.insert(
            stream_id,
            MuxStreamState {
                stream_id,
                epoch: epoch.to_owned(),
                send_credit: self.stream_window,
                queued_bytes: 0,
                peer_fin: false,
                local_fin: false,
                cancel: cancel.clone(),
            },
        );
        Ok(cancel)
    }

    pub fn consume_send_credit(&mut self, stream_id: u32, bytes: usize) -> Result<(), CoreError> {
        let st = self
            .streams
            .get_mut(&stream_id)
            .ok_or_else(|| CoreError::not_found("stream_not_found", "Stream does not exist"))?;
        let needed = u32::try_from(bytes).unwrap_or(u32::MAX);
        if st.send_credit < needed {
            return Err(CoreError::unavailable(
                "stream_window_exhausted",
                "Stream flow-control window exhausted",
            ));
        }
        st.send_credit -= needed;
        Ok(())
    }

    pub fn add_send_credit(&mut self, stream_id: u32, increment: u32) -> Result<(), CoreError> {
        let st = self
            .streams
            .get_mut(&stream_id)
            .ok_or_else(|| CoreError::not_found("stream_not_found", "Stream does not exist"))?;
        st.send_credit = st.send_credit.saturating_add(increment);
        Ok(())
    }

    pub fn enqueue_bytes(&mut self, stream_id: u32, bytes: usize) -> Result<(), CoreError> {
        if self.total_queued_bytes.saturating_add(bytes) > MAX_QUEUE_BYTES {
            return Err(CoreError::unavailable(
                "provider_queue_exceeded",
                format!("Mux backpressure queue exceeded {MAX_QUEUE_BYTES} bytes"),
            ));
        }
        let st = self
            .streams
            .get_mut(&stream_id)
            .ok_or_else(|| CoreError::not_found("stream_not_found", "Stream does not exist"))?;
        st.queued_bytes = st.queued_bytes.saturating_add(bytes);
        self.total_queued_bytes = self.total_queued_bytes.saturating_add(bytes);
        Ok(())
    }

    pub fn dequeue_bytes(&mut self, stream_id: u32, bytes: usize) {
        if let Some(st) = self.streams.get_mut(&stream_id) {
            let dec = bytes.min(st.queued_bytes);
            st.queued_bytes -= dec;
            self.total_queued_bytes = self.total_queued_bytes.saturating_sub(dec);
        }
    }

    pub fn mark_peer_fin(&mut self, stream_id: u32) -> bool {
        if let Some(st) = self.streams.get_mut(&stream_id) {
            st.peer_fin = true;
            if st.local_fin {
                let removed = self.streams.remove(&stream_id);
                if let Some(r) = removed {
                    self.total_queued_bytes =
                        self.total_queued_bytes.saturating_sub(r.queued_bytes);
                }
                return true;
            }
        }
        false
    }

    pub fn mark_local_fin(&mut self, stream_id: u32) -> bool {
        if let Some(st) = self.streams.get_mut(&stream_id) {
            st.local_fin = true;
            if st.peer_fin {
                let removed = self.streams.remove(&stream_id);
                if let Some(r) = removed {
                    self.total_queued_bytes =
                        self.total_queued_bytes.saturating_sub(r.queued_bytes);
                }
                return true;
            }
        }
        false
    }

    pub fn close_stream(&mut self, stream_id: u32) -> bool {
        if let Some(st) = self.streams.remove(&stream_id) {
            st.cancel.cancel();
            self.total_queued_bytes = self.total_queued_bytes.saturating_sub(st.queued_bytes);
            true
        } else {
            false
        }
    }
}
