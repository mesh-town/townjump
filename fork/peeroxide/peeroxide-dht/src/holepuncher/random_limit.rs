//! A punch from a random NAT opens up to 256 sockets, and a punch to a random NAT sends many
//! packets. A punch takes a place on the passive side of a DHT node when the own NAT or the NAT
//! of the client is random. A consistent pair takes no place.
//!
//! - A node with a random NAT runs up to three such punches at a time.
//! - A new call of a client stops all its old punches when the own NAT is random, or when a
//!   relay can reach the client and no direct path to it is proven. Such a client dials again
//!   while the node still answers its old dial: those packets reach no one. In all other cases
//!   the dials of a client run side by side.
//! - "A relay can reach the client" is the outcome of its last relay pair, for 10 min. With no
//!   outcome, the handshake names a relay or it does not. To refuse the punch of a handshake
//!   that names no relay, an idle node trusts a pair that worked for 1 min only.
//! - A direct path to a client is a proof for 10 min. A punch that runs out without a
//!   connection removes an older proof.
//!
//! Unlike JS, the limit is three and not one, and the node's own dials are not counted: a node
//! behind a random NAT finds its peers by dialing them, several at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio::time::Instant;

use super::Holepuncher;
use super::random_callers::Callers;
use crate::hyperdht_messages::FIREWALL_RANDOM;

/// The most punches from a random NAT of one DHT node at a time (JS `_randomPunchLimit` is 1).
const RANDOM_PUNCHES: usize = 3;

/// The places for the random punches of one DHT node.
#[derive(Clone, Default)]
pub(crate) struct RandomPunches {
    places: Arc<Mutex<Places>>,
    /// A loopback NAT is never random: a test of a running punch sets this.
    #[cfg(test)]
    assume_random: Arc<AtomicBool>,
}

#[derive(Default)]
struct Places {
    /// The number of the last puncher that the node counts.
    last: u64,
    owners: Vec<Owner>,
    callers: Callers,
}

/// A punch that has a place now.
struct Owner {
    number: u64,
    caller: Option<[u8; 32]>,
    /// The own NAT was random: only these punches count against the limit.
    own_random: bool,
    stop: Arc<Stop>,
}

/// How a newer punch of the same client stops this one.
#[derive(Default)]
struct Stop {
    signal: Arc<Notify>,
    stopped: AtomicBool,
}

impl Places {
    /// With `replace`, the punch stops all other punches of its client. `false`: the punch
    /// counts against the limit and there is no free place.
    fn put(&mut self, own: Owner, replace: bool) -> bool {
        let caller = own.caller;
        let old = |o: &Owner| replace && caller.is_some() && o.caller == caller;
        let counted = self.owners.iter().filter(|o| o.own_random && !old(o));
        if own.own_random && counted.count() >= RANDOM_PUNCHES {
            return false;
        }
        let before = self.owners.len();
        self.owners.retain(|o| {
            let replaced = old(o);
            if replaced {
                o.stop.stopped.store(true, Ordering::Release);
                o.stop.signal.notify_one();
            }
            !replaced
        });
        let stopped = before - self.owners.len();
        if stopped > 0 {
            tracing::debug!(stopped, "server: random punch replaced");
        }
        self.owners.push(own);
        true
    }
}

impl RandomPunches {
    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn has_direct_path(&self, key: &[u8; 32]) -> bool {
        self.places().callers.has_direct_path(key, Instant::now())
    }

    /// `true`: the node saw a relay pair of the client work.
    #[cfg(test)]
    pub(crate) fn has_relay_mark(&self, key: &[u8; 32]) -> bool {
        let now = Instant::now();
        self.places().callers.uses_relay(key, false, now)
    }

    #[cfg(test)]
    pub(crate) fn assume_random_nat(&self) {
        self.assume_random.store(true, Ordering::Release);
    }

    #[cfg(test)]
    fn assumes_random_nat(&self) -> bool {
        self.assume_random.load(Ordering::Acquire)
    }

    #[cfg(not(test))]
    fn assumes_random_nat(&self) -> bool {
        false
    }
}

/// One handshake of a client, for the news about its paths. It outlives the puncher.
#[derive(Clone)]
pub(crate) struct CallerPath {
    node: RandomPunches,
    key: [u8; 32],
    stop: Arc<Stop>,
}

impl CallerPath {
    pub(crate) fn is_direct(&self) {
        let now = Instant::now();
        self.node.places().callers.path_is_direct(self.key, now);
    }

    /// The relay pair of this handshake worked (`paired`) or failed.
    pub(crate) fn relay_ended(&self, paired: bool) {
        let now = Instant::now();
        self.node
            .places()
            .callers
            .relay_ended(self.key, paired, now);
    }

    /// `true`: a relay can serve the client, so an idle node can refuse its punch. `named`: this
    /// handshake names a relay.
    pub(crate) fn relay_serves_idle(&self, named: bool) -> bool {
        let now = Instant::now();
        self.node
            .places()
            .callers
            .relay_serves_idle(&self.key, named, now)
    }

    /// The punch that began at `began` ran out of time. A replaced punch did not run out.
    pub(crate) fn punch_failed(&self, began: Instant) {
        if !self.stop.stopped.load(Ordering::Acquire) {
            let mut places = self.node.places();
            places.callers.punch_failed(&self.key, began);
        }
    }
}

/// What decides if a punch needs a place.
#[derive(Clone, Copy)]
struct Call {
    own_random: bool,
    client_random: bool,
    relayed: bool,
}

/// The claim of one puncher to a place of its node; dropping it gives the place back.
pub(crate) struct RandomPlace {
    node: RandomPunches,
    number: u64,
    /// The public key of the client, from the Noise handshake.
    caller: Option<[u8; 32]>,
    stop: Arc<Stop>,
}

impl RandomPlace {
    fn new(node: RandomPunches) -> Self {
        let number = {
            let mut places = node.places();
            places.last += 1;
            places.last
        };
        Self {
            node,
            number,
            caller: None,
            stop: Arc::default(),
        }
    }

    /// `false`: the punch must not start now. The check and the change are under one lock.
    fn reserve(&self, call: Call) -> bool {
        let mut places = self.node.places();
        if places.owners.iter().any(|o| o.number == self.number) {
            return true;
        }
        if !(call.own_random || call.client_random) {
            return true;
        }
        let now = Instant::now();
        let caller = self.caller;
        let by_relay_only = caller.is_some_and(|k| {
            let callers = &places.callers;
            callers.uses_relay(&k, call.relayed, now) && !callers.has_direct_path(&k, now)
        });
        let own = Owner {
            number: self.number,
            caller,
            own_random: call.own_random,
            stop: self.stop.clone(),
        };
        if !places.put(own, call.own_random || by_relay_only) {
            return refused("places");
        }
        true
    }

    /// A replaced punch does not have a place, so it frees nothing.
    fn release(&self) {
        let mut places = self.node.places();
        places.owners.retain(|o| o.number != self.number);
    }
}

fn refused(reason: &'static str) -> bool {
    tracing::debug!(reason, "server: random punch refused");
    false
}

impl Drop for RandomPlace {
    fn drop(&mut self) {
        self.release();
    }
}

impl Holepuncher {
    /// From now on the random punches of this puncher count against `node`.
    pub(crate) fn count_random_punches(&mut self, node: &RandomPunches) {
        self.random = Some(RandomPlace::new(node.clone()));
    }

    /// This puncher serves the client with `key`.
    pub(crate) fn punch_for(&mut self, key: [u8; 32]) -> Option<CallerPath> {
        let place = self.random.as_mut()?;
        place.caller = Some(key);
        Some(CallerPath {
            node: place.node.clone(),
            key,
            stop: place.stop.clone(),
        })
    }

    fn own_nat_is_random(&self) -> bool {
        let place = self.random.as_ref();
        self.nat.firewall >= FIREWALL_RANDOM || place.is_some_and(|p| p.node.assumes_random_nat())
    }

    pub(crate) fn a_nat_is_random(&self) -> bool {
        self.own_nat_is_random() || self.remote_firewall >= FIREWALL_RANDOM
    }

    /// `false`: the punch must not start now (see the module text). `relayed`: a relay serves
    /// this handshake too.
    pub(crate) fn reserve_random_place(&mut self, relayed: bool) -> bool {
        let call = Call {
            own_random: self.own_nat_is_random(),
            client_random: self.remote_firewall >= FIREWALL_RANDOM,
            relayed,
        };
        self.random.as_ref().is_none_or(|place| place.reserve(call))
    }

    /// Fires when a newer punch of the same client takes the place.
    pub(super) fn replaced_signal(&self) -> Arc<Notify> {
        let place = self.random.as_ref();
        place.map(|p| p.stop.signal.clone()).unwrap_or_default()
    }

    /// The punch is over.
    pub(super) fn release_random_place(&mut self) {
        if let Some(place) = self.random.as_ref() {
            place.release();
        }
    }
}

#[cfg(test)]
#[path = "random_limit_tests.rs"]
mod tests;
