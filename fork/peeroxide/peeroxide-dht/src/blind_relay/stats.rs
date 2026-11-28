//! Relay statistics counters and snapshots.

use portable_atomic::{AtomicI64, AtomicU64};
use std::sync::atomic::Ordering;

/// Relay statistics, named to mirror `blind-relay-service`'s `relay.stats`
/// Prometheus fields 1:1 for easy cross-reference against the Node
/// reference implementation.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct RelayStats {
    /// Total sessions ever accepted.
    pub sessions_accepted: AtomicU64,
    /// Currently active (open) sessions.
    pub sessions_active: AtomicI64,
    /// Total pairing requests ever received.
    pub pairings_requested: AtomicU64,
    /// Total pairings that successfully matched both sides.
    pub pairings_matched: AtomicU64,
    /// Total pairings cancelled (via `unpair`, timeout, or session close
    /// before a match).
    pub pairings_cancelled: AtomicU64,
    /// Currently pending (registered, unmatched) pairings.
    pub pairings_pending: AtomicI64,
    /// Currently active (matched, bridging) pairings.
    pub pairings_active: AtomicI64,
    /// Total data-plane streams ever opened (2 per matched pairing).
    pub streams_opened: AtomicU64,
    /// Total data-plane streams ever closed.
    pub streams_closed: AtomicU64,
    /// Total data-plane stream errors.
    pub streams_errors: AtomicU64,
}

/// Point-in-time snapshot of [`RelayStats`], for logging/inspection.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct RelayStatsSnapshot {
    /// See [`RelayStats::sessions_accepted`].
    pub sessions_accepted: u64,
    /// See [`RelayStats::sessions_active`].
    pub sessions_active: i64,
    /// See [`RelayStats::pairings_requested`].
    pub pairings_requested: u64,
    /// See [`RelayStats::pairings_matched`].
    pub pairings_matched: u64,
    /// See [`RelayStats::pairings_cancelled`].
    pub pairings_cancelled: u64,
    /// See [`RelayStats::pairings_pending`].
    pub pairings_pending: i64,
    /// See [`RelayStats::pairings_active`].
    pub pairings_active: i64,
    /// See [`RelayStats::streams_opened`].
    pub streams_opened: u64,
    /// See [`RelayStats::streams_closed`].
    pub streams_closed: u64,
    /// See [`RelayStats::streams_errors`].
    pub streams_errors: u64,
}

impl RelayStats {
    /// Take a point-in-time snapshot of all counters.
    pub fn snapshot(&self) -> RelayStatsSnapshot {
        RelayStatsSnapshot {
            sessions_accepted: self.sessions_accepted.load(Ordering::Relaxed),
            sessions_active: self.sessions_active.load(Ordering::Relaxed),
            pairings_requested: self.pairings_requested.load(Ordering::Relaxed),
            pairings_matched: self.pairings_matched.load(Ordering::Relaxed),
            pairings_cancelled: self.pairings_cancelled.load(Ordering::Relaxed),
            pairings_pending: self.pairings_pending.load(Ordering::Relaxed),
            pairings_active: self.pairings_active.load(Ordering::Relaxed),
            streams_opened: self.streams_opened.load(Ordering::Relaxed),
            streams_closed: self.streams_closed.load(Ordering::Relaxed),
            streams_errors: self.streams_errors.load(Ordering::Relaxed),
        }
    }
}
