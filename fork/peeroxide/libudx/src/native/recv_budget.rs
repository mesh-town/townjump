//! A receive-memory budget shared by the streams of one node: a limit in bytes and a counter of the bytes
//! received and not yet read by all of them (in-order unread data and out-of-order data).
//! The streams advertise a window from the remainder (`stream/recv_window.rs`); the counter is only advice,
//! it never drops data by itself.

use portable_atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Limit and live counter of the receive memory of a node. Share it with `Arc`.
#[derive(Debug)]
pub struct RecvBudget {
    limit: u64,
    used: AtomicU64,
    /// Streams that hold at least one byte now.
    holders: AtomicUsize,
}

impl RecvBudget {
    /// A budget of `limit` bytes with nothing used.
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            used: AtomicU64::new(0),
            holders: AtomicUsize::new(0),
        }
    }

    /// The limit in bytes.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Bytes received and not yet read, summed over the streams that hold this budget.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// Streams that hold bytes of this budget now (the remainder is shared between them).
    pub fn holders(&self) -> usize {
        self.holders.load(Ordering::Relaxed)
    }

    pub(crate) fn holder_add(&self) {
        self.holders.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn holder_sub(&self) {
        let _ = self
            .holders
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |h| {
                Some(h.saturating_sub(1))
            });
    }

    pub(crate) fn add(&self, n: usize) {
        self.used.fetch_add(n as u64, Ordering::Relaxed);
    }

    pub(crate) fn sub(&self, n: usize) {
        // Saturating: a stream returns exactly what it added, but the counter must never wrap.
        let _ = self
            .used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |u| {
                Some(u.saturating_sub(n as u64))
            });
    }
}

#[cfg(test)]
#[path = "recv_budget_tests.rs"]
mod tests;
