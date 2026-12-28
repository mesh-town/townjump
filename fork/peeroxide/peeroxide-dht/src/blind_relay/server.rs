//! Shared pairing/session-limit engine: state, accounting, and session slots.

use super::*;
use portable_atomic::AtomicU64;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::mpsc;

pub(super) struct PendingLink {
    pub(super) session_id: u64,
    pub(super) is_initiator: bool,
    pub(super) client_stream_id: u64,
    pub(super) outbound_tx: mpsc::UnboundedSender<SessionOutbound>,
    pub(super) created_at: Instant,
}

pub(super) struct PendingPairing {
    pub(super) links: [Option<PendingLink>; 2],
}

impl PendingPairing {
    pub(super) fn empty() -> Self {
        Self {
            links: [None, None],
        }
    }

    pub(super) fn slot(&self, is_initiator: bool) -> &Option<PendingLink> {
        &self.links[usize::from(is_initiator)]
    }
}

/// An already-matched pairing. Held from the match on, so
/// [`BlindRelayServer::unpair`] (on an active token) and
/// [`BlindRelayServer::release_session`] can signal the caller to tear
/// the streams down, also while it still wires them — mirrors Node's
/// `session._streams` map.
pub(super) struct ActivePairing {
    pub(super) session_ids: [u64; 2],
    pub(super) teardown_tx: mpsc::UnboundedSender<()>,
}

pub(super) struct ServerState {
    pub(super) config: BlindRelayServerConfig,
    pub(super) pairing: Mutex<HashMap<[u8; 32], PendingPairing>>,
    pub(super) active_pairings: Mutex<HashMap<[u8; 32], ActivePairing>>,
    pub(super) session_count: AtomicU64,
    pub(super) next_session_id: AtomicU64,
    /// Last-activity timestamp per live session, for [`BlindRelayServer::sweep_idle_sessions`].
    /// Peeroxide-only — see [`BlindRelayServerConfig::idle_session_timeout`].
    pub(super) session_activity: Mutex<HashMap<u64, Instant>>,
    /// Outbound channel per session, so the idle-sweep task can reach a
    /// specific session to send [`SessionOutbound::Close`].
    pub(super) session_outbound: Mutex<HashMap<u64, mpsc::UnboundedSender<SessionOutbound>>>,
    pub(super) stats: RelayStats,
}

/// Shared pairing/session-limit engine for a blind-relay server.
///
/// Protocol-only — see the module-level docs above. Cloning shares the same
/// underlying state (cheap `Arc` clone), so every accepted
/// [`BlindRelaySession`] holds its own clone.
#[derive(Clone)]
pub struct BlindRelayServer {
    pub(super) inner: Arc<ServerState>,
}

impl BlindRelayServer {
    /// Create a new relay server with the given configuration.
    pub fn new(config: BlindRelayServerConfig) -> Self {
        Self {
            inner: Arc::new(ServerState {
                config,
                pairing: Mutex::new(HashMap::new()),
                active_pairings: Mutex::new(HashMap::new()),
                session_count: AtomicU64::new(0),
                next_session_id: AtomicU64::new(1),
                session_activity: Mutex::new(HashMap::new()),
                session_outbound: Mutex::new(HashMap::new()),
                stats: RelayStats::default(),
            }),
        }
    }

    /// The table of active pairs. Never lock `pairing` while holding it.
    pub(super) fn active_pairings(&self) -> MutexGuard<'_, HashMap<[u8; 32], ActivePairing>> {
        self.inner
            .active_pairings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Current statistics snapshot.
    pub fn stats(&self) -> RelayStatsSnapshot {
        self.inner.stats.snapshot()
    }

    /// Count one opened data-plane stream (see [`RelayStats::streams_opened`]).
    pub(crate) fn note_stream_opened(&self) {
        self.inner
            .stats
            .streams_opened
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Count one closed data-plane stream (see [`RelayStats::streams_closed`]).
    pub(crate) fn note_stream_closed(&self) {
        self.inner
            .stats
            .streams_closed
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Count one data-plane stream error (see [`RelayStats::streams_errors`]).
    pub(crate) fn note_stream_error(&self) {
        self.inner
            .stats
            .streams_errors
            .fetch_add(1, Ordering::Relaxed);
    }

    /// The configured limits.
    pub fn config(&self) -> &BlindRelayServerConfig {
        &self.inner.config
    }

    /// Reserve a new session slot, returning its id, or `None` if
    /// `max_sessions` is already at capacity.
    pub fn try_accept_session(&self) -> Option<u64> {
        loop {
            let current = self.inner.session_count.load(Ordering::Acquire);
            if current as usize >= self.inner.config.max_sessions {
                return None;
            }
            if self
                .inner
                .session_count
                .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let id = self.inner.next_session_id.fetch_add(1, Ordering::Relaxed);
                self.inner
                    .stats
                    .sessions_accepted
                    .fetch_add(1, Ordering::Relaxed);
                self.inner
                    .stats
                    .sessions_active
                    .fetch_add(1, Ordering::Relaxed);
                return Some(id);
            }
        }
    }

    /// Register a newly-accepted session's outbound channel and seed its
    /// activity baseline, so a session with zero `pair`/`unpair` traffic
    /// doesn't immediately look infinitely idle to
    /// [`Self::sweep_idle_sessions`]. Call once, right after
    /// [`Self::try_accept_session`] succeeds.
    pub fn register_session(
        &self,
        session_id: u64,
        outbound_tx: mpsc::UnboundedSender<SessionOutbound>,
    ) {
        self.inner
            .session_outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, outbound_tx);
        self.touch_session(session_id);
    }

    /// Record activity for `session_id` (called on every `pair`/`unpair`
    /// message processed), resetting its idle clock.
    pub fn touch_session(&self, session_id: u64) {
        self.inner
            .session_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, Instant::now());
    }

    /// Release a session slot (call when a session's connection closes).
    /// Also cancels any pending pairings still held by that session, and
    /// tears down any *active* (already-matched) pairings it was part of
    /// (mirrors Node's `_onclose`, which destroys every stream in
    /// `this._streams` when a session's channel closes).
    pub fn release_session(&self, session_id: u64) {
        self.inner.session_count.fetch_sub(1, Ordering::AcqRel);
        self.inner
            .stats
            .sessions_active
            .fetch_sub(1, Ordering::Relaxed);
        self.inner
            .session_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&session_id);
        self.inner
            .session_outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&session_id);

        let mut pairing = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
        pairing.retain(|_token, pair| {
            let mut touched = false;
            for slot in &mut pair.links {
                if slot.as_ref().is_some_and(|l| l.session_id == session_id) {
                    *slot = None;
                    touched = true;
                }
            }
            if touched && pair.links.iter().all(Option::is_none) {
                self.inner
                    .stats
                    .pairings_cancelled
                    .fetch_add(1, Ordering::Relaxed);
                self.inner
                    .stats
                    .pairings_pending
                    .fetch_sub(1, Ordering::Relaxed);
                false // remove entry
            } else {
                true
            }
        });
        drop(pairing);

        // Mirrors Node's `_onclose`: destroy every active stream this
        // session was part of.
        let mut active = self.active_pairings();
        active.retain(|_token, pair| {
            if pair.session_ids.contains(&session_id) {
                let _ = pair.teardown_tx.send(());
                self.inner
                    .stats
                    .pairings_active
                    .fetch_sub(1, Ordering::Relaxed);
                false // remove entry
            } else {
                true
            }
        });
    }
}
