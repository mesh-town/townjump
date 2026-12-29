//! What a node remembers about the clients of its random punches: the outcome of the last relay
//! pair of a client, and whether a direct path to the client was seen.

use std::collections::HashMap;

use tokio::time::{Duration, Instant};

/// How long a relay outcome or a direct path stays true.
const MARK_LIFE: Duration = Duration::from_secs(600);

/// How long a pair that worked stays true for a handshake that names no relay, when the node
/// refuses a punch. The relay can be dead by then, and such a client has no other path.
const UNNAMED_LIFE: Duration = Duration::from_secs(60);

/// The clients by the public key of the Noise handshake. Old entries are removed, so a client
/// that does not call again costs no memory.
#[derive(Default)]
pub(super) struct Callers(HashMap<[u8; 32], Caller>);

#[derive(Default)]
struct Caller {
    /// `true`: the last relay pair of the client worked; and when it ended.
    relay: Option<(bool, Instant)>,
    /// When a direct path was last seen.
    direct: Option<Instant>,
}

impl Caller {
    fn relay_outcome(&self, now: Instant) -> Option<bool> {
        let fresh = self.relay.filter(|(_, at)| now - *at < MARK_LIFE);
        fresh.map(|(paired, _)| paired)
    }

    fn proven(&self, now: Instant) -> bool {
        self.direct.is_some_and(|at| now - at < MARK_LIFE)
    }

    fn matters(&self, now: Instant) -> bool {
        self.relay_outcome(now).is_some() || self.proven(now)
    }
}

impl Callers {
    pub(super) fn has_direct_path(&self, key: &[u8; 32], now: Instant) -> bool {
        self.0.get(key).is_some_and(|c| c.proven(now))
    }

    /// `true`: a relay can reach the client. A fresh outcome of a pair is the answer. With no
    /// outcome, `named` says if this handshake names a relay.
    pub(super) fn uses_relay(&self, key: &[u8; 32], named: bool, now: Instant) -> bool {
        let outcome = self.0.get(key).and_then(|c| c.relay_outcome(now));
        outcome.unwrap_or(named)
    }

    /// `uses_relay` for the refusal of a punch: the answer must be more certain there.
    pub(super) fn relay_serves_idle(&self, key: &[u8; 32], named: bool, now: Instant) -> bool {
        if named {
            return self.uses_relay(key, named, now);
        }
        let relay = self.0.get(key).and_then(|c| c.relay);
        relay.is_some_and(|(paired, at)| paired && now - at < UNNAMED_LIFE)
    }

    pub(super) fn relay_ended(&mut self, key: [u8; 32], paired: bool, now: Instant) {
        self.0.entry(key).or_default().relay = Some((paired, now));
        self.forget_old(now);
    }

    pub(super) fn path_is_direct(&mut self, key: [u8; 32], now: Instant) {
        self.0.entry(key).or_default().direct = Some(now);
        self.forget_old(now);
    }

    /// A punch that began at `began` did not connect: an older proof is not true now.
    pub(super) fn punch_failed(&mut self, key: &[u8; 32], began: Instant) {
        if let Some(caller) = self.0.get_mut(key) {
            caller.direct = caller.direct.filter(|at| *at >= began);
        }
    }

    fn forget_old(&mut self, now: Instant) {
        self.0.retain(|_, c| c.matters(now));
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
#[path = "random_callers_tests.rs"]
mod tests;
