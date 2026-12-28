//! Pair, unpair, and sweep operations of the relay server.

use super::server::{ActivePairing, PendingLink, PendingPairing};
use super::*;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::sync::mpsc;
use tracing::{debug, trace};

impl BlindRelayServer {
    /// Register a `pair` request from a session. See [`PairOutcome`].
    #[allow(clippy::too_many_arguments)]
    pub fn try_pair(
        &self,
        session_id: u64,
        is_initiator: bool,
        token: [u8; 32],
        client_stream_id: u64,
        session_pairing_count: usize,
        outbound_tx: mpsc::UnboundedSender<SessionOutbound>,
    ) -> PairOutcome {
        self.touch_session(session_id);

        if session_pairing_count >= self.inner.config.max_pairings_per_session {
            return PairOutcome::LimitExceeded;
        }

        self.inner
            .stats
            .pairings_requested
            .fetch_add(1, Ordering::Relaxed);

        let mut pairing = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
        // Lock order: the pending table, then the active one. A match moves the token between them
        // under both locks, so `unpair` and `release_session` always find it in one of the two.
        let mut active = self.active_pairings();
        if active.contains_key(&token) {
            return PairOutcome::AlreadyPairing;
        }
        let pair = pairing.entry(token).or_insert_with(PendingPairing::empty);

        if pair.slot(is_initiator).is_some() {
            // Mirrors Node: a duplicate pair message for a slot already
            // occupied by this session is a silent no-op.
            return PairOutcome::AlreadyPairing;
        }

        let link = PendingLink {
            session_id,
            is_initiator,
            client_stream_id,
            outbound_tx,
            created_at: Instant::now(),
        };
        pair.links[usize::from(is_initiator)] = Some(link);

        let other = &pair.links[usize::from(!is_initiator)];
        let Some(other_link) = other else {
            self.inner
                .stats
                .pairings_pending
                .fetch_add(1, Ordering::Relaxed);
            return PairOutcome::Pending;
        };

        // Both sides present: matched. Take ownership of both links and
        // remove the pairing table entry.
        let first = MatchedSide {
            session_id: other_link.session_id,
            is_initiator: other_link.is_initiator,
            client_stream_id: other_link.client_stream_id,
            outbound_tx: other_link.outbound_tx.clone(),
        };
        let second = MatchedSide {
            session_id,
            is_initiator,
            client_stream_id,
            outbound_tx: pair.links[usize::from(is_initiator)]
                .as_ref()
                .expect("just inserted")
                .outbound_tx
                .clone(),
        };
        pairing.remove(&token);
        let (teardown_tx, teardown_rx) = mpsc::unbounded_channel();
        active.insert(
            token,
            ActivePairing {
                session_ids: [first.session_id, second.session_id],
                teardown_tx,
            },
        );

        // Only the first side ever incremented `pairings_pending`.
        self.inner
            .stats
            .pairings_pending
            .fetch_sub(1, Ordering::Relaxed);
        self.inner
            .stats
            .pairings_matched
            .fetch_add(1, Ordering::Relaxed);
        self.inner
            .stats
            .pairings_active
            .fetch_add(1, Ordering::Relaxed);

        debug!(
            token = %format_args!("{:02x?}", &token[..4]),
            "blind-relay pairing matched"
        );

        PairOutcome::Matched(MatchedPairing {
            token,
            first,
            second,
            teardown_rx,
        })
    }

    /// Remove the active pair of `token` whose `teardown_rx` the caller has
    /// dropped. Call after the streams of a [`MatchedPairing`] failed to open.
    /// A newer pair with the same token stays.
    pub fn forget_dropped_pair(&self, token: [u8; 32]) {
        self.remove_active(token, |pair| pair.teardown_tx.is_closed());
    }

    /// Cancel a pairing for `session_id`/`token`. See [`UnpairOutcome`].
    ///
    /// Checks the *pending* (unmatched) table first; if not found there,
    /// checks *active* (already-matched) pairings and signals their
    /// `teardown_tx` — mirrors Node's `_onunpair`, which does the same
    /// two-step lookup and calls `.destroy(errors.PAIRING_CANCELLED())` on
    /// an active stream it finds in `this._streams`.
    pub fn unpair(&self, session_id: u64, token: [u8; 32]) -> UnpairOutcome {
        self.touch_session(session_id);

        let mut pairing = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pair) = pairing.get_mut(&token) else {
            drop(pairing);
            // Mirrors Node, where `_streams` belongs to the session: a session cannot end a pair of others.
            return self.remove_active(token, |pair| pair.session_ids.contains(&session_id));
        };

        let mut found = false;
        for slot in &mut pair.links {
            if slot.as_ref().is_some_and(|l| l.session_id == session_id) {
                *slot = None;
                found = true;
            }
        }

        if !found {
            return UnpairOutcome::NotFound;
        }

        if pair.links.iter().all(Option::is_none) {
            pairing.remove(&token);
        }

        self.inner
            .stats
            .pairings_cancelled
            .fetch_add(1, Ordering::Relaxed);
        self.inner
            .stats
            .pairings_pending
            .fetch_sub(1, Ordering::Relaxed);

        UnpairOutcome::Cancelled
    }

    /// Remove the active pair of `token` if it passes `ends`, and signal its
    /// `teardown_tx`.
    fn remove_active(
        &self,
        token: [u8; 32],
        ends: impl FnOnce(&ActivePairing) -> bool,
    ) -> UnpairOutcome {
        let mut active = self.active_pairings();
        let Some(pair) = active.get(&token).filter(|pair| ends(pair)) else {
            return UnpairOutcome::NotFound;
        };
        let _ = pair.teardown_tx.send(());
        active.remove(&token);
        self.inner
            .stats
            .pairings_active
            .fetch_sub(1, Ordering::Relaxed);
        UnpairOutcome::Destroyed
    }

    /// Count both sessions of every active pair as active now. The relay does
    /// not read the data of a pair, so it cannot use the data as a sign of
    /// activity. A pair with a session released in the meantime does not count.
    fn touch_paired_sessions(&self) {
        let paired: Vec<[u64; 2]> = self
            .active_pairings()
            .values()
            .map(|pair| pair.session_ids)
            .collect();
        let mut activity = self
            .inner
            .session_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        for ids in paired {
            if ids.iter().all(|id| activity.contains_key(id)) {
                activity.extend(ids.map(|id| (id, now)));
            }
        }
    }

    /// Sweep sessions idle (no active pair and no `pair`/`unpair` activity)
    /// longer than `idle_session_timeout`, returning their ids so the caller
    /// can send each a [`SessionOutbound::Close`]. After a pair ends, the idle
    /// time counts from the last sweep that saw the pair. Peeroxide-only — see
    /// [`BlindRelayServerConfig::idle_session_timeout`]. Callers should
    /// invoke this periodically (see `relay_service`), alongside
    /// [`Self::sweep_expired_pairings`].
    pub fn sweep_idle_sessions(&self) -> Vec<u64> {
        self.touch_paired_sessions();
        let timeout = self.inner.config.idle_session_timeout;
        let activity = self
            .inner
            .session_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let idle: Vec<u64> = activity
            .iter()
            .filter(|(_, last)| last.elapsed() > timeout)
            .map(|(id, _)| *id)
            .collect();
        drop(activity);

        if idle.is_empty() {
            return idle;
        }

        let outbound = self
            .inner
            .session_outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let closed: Vec<u64> = idle
            .into_iter()
            .filter(|id| {
                if let Some(tx) = outbound.get(id) {
                    let _ = tx.send(SessionOutbound::Close);
                    true
                } else {
                    false
                }
            })
            .collect();
        if !closed.is_empty() {
            trace!(count = closed.len(), "swept idle blind-relay sessions");
        }
        closed
    }

    /// Sweep pending pairings older than `pairing_timeout`, cancelling them.
    /// Callers should invoke this periodically (see `relay_service`).
    /// Returns the number of pairings dropped.
    pub fn sweep_expired_pairings(&self) -> usize {
        let timeout = self.inner.config.pairing_timeout;
        let mut pairing = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
        let before = pairing.len();
        pairing.retain(|_token, pair| {
            let oldest = pair
                .links
                .iter()
                .filter_map(|l| l.as_ref().map(|l| l.created_at))
                .min();
            !matches!(oldest, Some(created_at) if created_at.elapsed() > timeout)
        });
        let dropped = before - pairing.len();
        if dropped > 0 {
            self.inner
                .stats
                .pairings_cancelled
                .fetch_add(dropped as u64, Ordering::Relaxed);
            self.inner
                .stats
                .pairings_pending
                .fetch_sub(dropped as i64, Ordering::Relaxed);
            trace!(dropped, "swept expired blind-relay pairings");
        }
        dropped
    }
}
