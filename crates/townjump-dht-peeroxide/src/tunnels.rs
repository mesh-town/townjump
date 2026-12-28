// JS: `dht.rawStreams` (hyperdht/index.js) — the node's stream registry that `suspend()` clears.
// See also: slot.rs (what lies in the registry), node_suspend.rs (who calls `close_all`), stream.rs (`wrap_slot`).
use crate::path::bridge_path;
use crate::slot::{KeepAlive, Slot};
use crate::stream::wrap_slot;
use peeroxide_dht::hyperdht::PeerConnection;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use townjump_dht::DhtConnection;

/// On the beat a tunnel waits this long for a write of the consumer, which makes the keepalive needless.
const BEAT_GRACE: Duration = Duration::from_millis(250);

/// Tunnels handed upward: weak references, the consumer owns the stream (dropping the stream frees the slot).
#[derive(Default)]
pub(crate) struct Tunnels {
    registry: Mutex<Registry>,
}

/// Under one lock: a new tunnel cannot miss a limit or a keepalive period that is set at the same time.
#[derive(Default)]
struct Registry {
    slots: Vec<Weak<Slot>>,
    /// Silence limits by the public key of the peer.
    silence: HashMap<[u8; 32], Duration>,
    /// The keepalives of this node go out on the beat.
    on_beat: bool,
    /// Public keys of the peers that keep the tunnels alive on their own beat.
    quiet: HashSet<[u8; 32]>,
}

impl Registry {
    /// The keepalive of the tunnels to `remote`. The beat of this node has priority: two nodes that save their
    /// batteries must not both be silent.
    fn keep_alive(&self, remote: &[u8; 32]) -> KeepAlive {
        match (self.on_beat, self.quiet.contains(remote)) {
            (true, _) => KeepAlive::Beat,
            (false, true) => KeepAlive::Quiet,
            (false, false) => KeepAlive::Timer,
        }
    }

    fn alive(&self) -> impl Iterator<Item = Arc<Slot>> + '_ {
        self.slots.iter().filter_map(Weak::upgrade)
    }
}

impl Tunnels {
    /// Fork connection → stream for the consumer (keepalive on), the slot is recorded in the registry; dead entries are purged.
    pub fn register(&self, conn: PeerConnection) -> DhtConnection {
        let path = conn.relay_path();
        let slot = Arc::new(Slot::new(conn));
        let mut registry = self.lock();
        if let Some(&limit) = registry.silence.get(&slot.remote_public_key) {
            slot.set_silence_limit(Some(limit));
        }
        slot.set_keep_alive(registry.keep_alive(&slot.remote_public_key));
        registry.slots.retain(|w| w.strong_count() > 0);
        registry.slots.push(Arc::downgrade(&slot));
        drop(registry);
        let wrapped = wrap_slot(slot);
        match path {
            Some(rx) => wrapped.with_relay_path(bridge_path(rx)),
            None => wrapped,
        }
    }

    /// Sets the silence limit of all live tunnels to `remote` and of the later ones; `None` forgets the peer.
    pub fn set_silence_limit(&self, remote: [u8; 32], limit: Option<Duration>) {
        let mut registry = self.lock();
        match limit {
            Some(limit) => registry.silence.insert(remote, limit),
            None => registry.silence.remove(&remote),
        };
        registry
            .alive()
            .filter(|slot| slot.remote_public_key == remote)
            .for_each(|slot| slot.set_silence_limit(limit));
    }

    /// Whether the keepalives of all tunnels go out on [`Self::beat`] and not 5 s after the last write.
    pub fn set_on_beat(&self, on: bool) {
        let mut registry = self.lock();
        if registry.on_beat == on {
            return;
        }
        registry.on_beat = on;
        registry
            .alive()
            .for_each(|slot| slot.set_keep_alive(registry.keep_alive(&slot.remote_public_key)));
    }

    /// The keepalive of every tunnel that the consumer does not write to within `BEAT_GRACE`; nothing with own timers.
    pub fn beat(&self) {
        let registry = self.lock();
        if registry.on_beat {
            registry
                .alive()
                .for_each(|slot| slot.keep_alive_within(BEAT_GRACE));
        }
    }

    /// Whether the peer `remote` keeps the tunnels alive on its own beat: this node then sends it a keepalive only when its
    /// packets stop.
    pub fn set_quiet(&self, remote: [u8; 32], quiet: bool) {
        let mut registry = self.lock();
        let changed = match quiet {
            true => registry.quiet.insert(remote),
            false => registry.quiet.remove(&remote),
        };
        if !changed {
            return;
        }
        let mode = registry.keep_alive(&remote);
        registry
            .alive()
            .filter(|slot| slot.remote_public_key == remote)
            .for_each(|slot| slot.set_keep_alive(mode));
    }

    /// The silence limit kept for `remote`.
    pub fn silence_limit(&self, remote: [u8; 32]) -> Option<Duration> {
        self.lock().silence.get(&remote).copied()
    }

    pub fn on_beat(&self) -> bool {
        self.lock().on_beat
    }

    pub fn is_quiet(&self, remote: [u8; 32]) -> bool {
        self.lock().quiet.contains(&remote)
    }

    /// JS `rawStreams.clear()`: tears down all live tunnels, the registry empties.
    pub fn close_all(&self) {
        let mut registry = self.lock();
        let alive: Vec<Arc<Slot>> = registry
            .slots
            .drain(..)
            .filter_map(|w| w.upgrade())
            .collect();
        drop(registry);
        alive.iter().for_each(|slot| slot.kill());
    }

    /// The live slots, oldest first (for tests).
    #[cfg(test)]
    pub fn live(&self) -> Vec<Arc<Slot>> {
        let registry = self.lock();
        registry.alive().filter(|slot| !slot.is_killed()).collect()
    }

    /// How many tunnels are still in the registry and not aborted (for tests).
    #[cfg(test)]
    pub fn open(&self) -> usize {
        let registry = self.lock();
        registry.alive().filter(|slot| !slot.is_killed()).count()
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
#[path = "tunnels_tests.rs"]
mod tests;
