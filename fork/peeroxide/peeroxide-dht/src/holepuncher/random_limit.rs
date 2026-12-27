//! A punch from a random NAT opens up to 256 sockets. The passive side of a DHT node runs up to
//! three such punches at a time, when the NAT of the node itself is random. A punch from any other
//! NAT uses one socket and takes no place. A new call of a client that has a place replaces its old
//! punch.
//!
//! Unlike JS, the limit is three and not one, no pause follows a punch and the node's own dials are
//! not counted: a node behind a random NAT finds its peers by dialing them, several at once.

#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use super::Holepuncher;
use crate::hyperdht_messages::FIREWALL_RANDOM;

/// The most random punches of one DHT node at a time (JS `_randomPunchLimit` is 1).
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
}

/// A punch that has a place now.
struct Owner {
    number: u64,
    caller: Option<[u8; 32]>,
    replaced: Arc<Notify>,
}

impl RandomPunches {
    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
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

/// The claim of one puncher to a place of its node; dropping it gives the place back.
pub(crate) struct RandomPlace {
    node: RandomPunches,
    number: u64,
    /// The public key of the client, from the Noise handshake.
    caller: Option<[u8; 32]>,
    replaced: Arc<Notify>,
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
            replaced: Arc::default(),
        }
    }

    /// `false`: punches of other clients have all the places. The check and the change are under
    /// one lock.
    fn reserve(&self) -> bool {
        let mut places = self.node.places();
        if places.owners.iter().any(|o| o.number == self.number) {
            return true;
        }
        let own = Owner {
            number: self.number,
            caller: self.caller,
            replaced: self.replaced.clone(),
        };
        let owners = &mut places.owners;
        let caller = self.caller;
        match owners
            .iter()
            .position(|o| caller.is_some() && o.caller == caller)
        {
            Some(old) => std::mem::replace(&mut owners[old], own)
                .replaced
                .notify_one(),
            None if owners.len() < RANDOM_PUNCHES => owners.push(own),
            None => return false,
        }
        true
    }

    /// A replaced punch does not have a place, so it frees nothing.
    fn release(&self) {
        let mut places = self.node.places();
        places.owners.retain(|o| o.number != self.number);
    }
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
    pub(crate) fn punch_for(&mut self, key: [u8; 32]) {
        if let Some(place) = self.random.as_mut() {
            place.caller = Some(key);
        }
    }

    /// `false`: the own NAT is random and punches of other clients have all the places.
    pub(crate) fn reserve_random_place(&mut self) -> bool {
        let random = self.nat.firewall >= FIREWALL_RANDOM;
        match self.random.as_ref() {
            Some(place) if random || place.node.assumes_random_nat() => place.reserve(),
            _ => true,
        }
    }

    /// Fires when a newer punch of the same client takes the place.
    pub(super) fn replaced_signal(&self) -> Arc<Notify> {
        let place = self.random.as_ref();
        place.map(|p| p.replaced.clone()).unwrap_or_default()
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
