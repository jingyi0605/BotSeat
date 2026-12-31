//! Dual-path zero-race event wakeup hub combining in-process `watch`/`broadcast`
//! with PostgreSQL `LISTEN botseat_events` and automatic `1500 ms` fallback polling on disconnect.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use botseat_db::EventLogRepo;
use sqlx::PgPool;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

/// Fallback polling interval used whenever the PG `LISTEN` connection is temporarily disconnected.
pub const LISTEN_FALLBACK_POLL_MS: u64 = 1_500;

/// Race-free event wakeup coordinator shared across all SSE/Long-Poll connections.
pub struct EventWakeupHub {
    tx: watch::Sender<u64>,
    listen_healthy: AtomicBool,
}

impl Default for EventWakeupHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventWakeupHub {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(0u64);
        Self {
            tx,
            listen_healthy: AtomicBool::new(false),
        }
    }

    /// Current monotonic wakeup counter. Sample BEFORE querying the database to avoid lost wakeups.
    pub fn version(&self) -> u64 {
        *self.tx.borrow()
    }

    /// Atomically increment the watch version under the channel lock and wake all waiting SSE /
    /// Long-Poll subscribers immediately. Using a single `watch::Sender<u64>` source of truth
    /// prevents out-of-order concurrent `notify()` calls from leaving `version()` desynced from
    /// `*tx` (which would otherwise cause `wait_change` to spin in a 0ns tight loop).
    pub fn notify(&self) -> u64 {
        let mut next = 0u64;
        self.tx.send_modify(|v| {
            *v = v.wrapping_add(1);
            next = *v;
        });
        next
    }

    /// Whether the PostgreSQL `LISTEN botseat_events` background listener is currently connected.
    pub fn is_listen_healthy(&self) -> bool {
        self.listen_healthy.load(Ordering::Acquire)
    }

    /// Manually override listen health (useful in tests simulating `LISTEN` disconnect).
    pub fn set_listen_healthy(&self, healthy: bool) {
        self.listen_healthy.store(healthy, Ordering::Release);
    }

    /// Wait until `version` advances past `observed`, or until `max_wait` elapses.
    /// When `LISTEN` is unhealthy, caps each wait slice at `1500 ms` for fallback polling.
    /// Returns `true` if woken by a change, `false` if timed out.
    pub async fn wait_change(&self, observed: u64, max_wait: Duration) -> bool {
        if self.version() != observed {
            return true;
        }
        let effective_wait = if self.is_listen_healthy() {
            max_wait
        } else {
            max_wait.min(Duration::from_millis(LISTEN_FALLBACK_POLL_MS))
        };
        if effective_wait.is_zero() {
            return false;
        }

        let mut rx = self.tx.subscribe();
        let fut = async {
            loop {
                if *rx.borrow_and_update() != observed {
                    return true;
                }
                if rx.changed().await.is_err() {
                    return false;
                }
            }
        };

        tokio::time::timeout(effective_wait, fut)
            .await
            .unwrap_or(false)
    }

    /// Spawn the resilient background PostgreSQL `LISTEN botseat_events` loop.
    pub fn spawn_pg_listener(
        self: &Arc<Self>,
        pool: PgPool,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            let repo = EventLogRepo::new(pool);
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                match repo.listen().await {
                    Ok(mut listener) => {
                        hub.set_listen_healthy(true);
                        hub.notify();
                        debug!("PG LISTEN botseat_events connected");
                        loop {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    hub.set_listen_healthy(false);
                                    return;
                                }
                                msg = listener.try_recv() => {
                                    match msg {
                                        Ok(Some(_)) => {
                                            hub.set_listen_healthy(true);
                                            hub.notify();
                                        }
                                        Ok(None) => {
                                            // Connection dropped and sqlx PgListener re-established;
                                            // wake all subscribers immediately so zero events are missed.
                                            warn!("PG LISTEN botseat_events reconnected after drop; waking subscribers");
                                            hub.set_listen_healthy(true);
                                            hub.notify();
                                        }
                                        Err(e) => {
                                            warn!(error = %e, "PG LISTEN botseat_events disconnected; falling back to 1500ms polling");
                                            hub.set_listen_healthy(false);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        hub.set_listen_healthy(false);
                        warn!(error = %e, "Failed to establish PG LISTEN botseat_events; retrying in 1s");
                    }
                }

                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            }
            hub.set_listen_healthy(false);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_notify_never_desyncs_version_from_wait_change() {
        let hub = Arc::new(EventWakeupHub::new());
        hub.set_listen_healthy(true);

        let mut handles = Vec::new();
        for _ in 0..16 {
            let h = Arc::clone(&hub);
            handles.push(tokio::spawn(async move {
                for _ in 0..500 {
                    h.notify();
                }
            }));
        }
        for handle in handles {
            handle.await.expect("notify task joined");
        }

        assert_eq!(hub.version(), 16 * 500);

        let observed = hub.version();
        let started = Instant::now();
        let woke = hub.wait_change(observed, Duration::from_millis(80)).await;
        assert!(
            !woke,
            "wait_change must sleep when no further notify occurs"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(60),
            "wait_change returned prematurely in {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn wait_change_wakes_promptly_on_notify() {
        let hub = Arc::new(EventWakeupHub::new());
        hub.set_listen_healthy(true);

        let observed = hub.version();
        let h = Arc::clone(&hub);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            h.notify();
        });

        let started = Instant::now();
        let woke = hub.wait_change(observed, Duration::from_secs(2)).await;
        assert!(woke);
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
