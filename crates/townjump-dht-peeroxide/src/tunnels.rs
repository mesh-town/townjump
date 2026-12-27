// JS: `dht.rawStreams` (hyperdht/index.js) — the node's stream registry that `suspend()` clears.
// See also: slot.rs (what lies in the registry), node_suspend.rs (who calls `close_all`), stream.rs (`wrap_slot`).
use crate::path::bridge_path;
use crate::slot::Slot;
use crate::stream::wrap_slot;
use peeroxide_dht::hyperdht::PeerConnection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use townjump_dht::DhtConnection;

/// Tunnels handed upward: weak references, the consumer owns the stream (dropping the stream frees the slot).
#[derive(Default)]
pub(crate) struct Tunnels {
    registry: Mutex<Registry>,
}

/// Under one lock: a new tunnel cannot miss a limit that is set at the same time.
#[derive(Default)]
struct Registry {
    slots: Vec<Weak<Slot>>,
    /// Silence limits by the public key of the peer.
    silence: HashMap<[u8; 32], Duration>,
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
        let alive = registry.slots.iter().filter_map(Weak::upgrade);
        alive
            .filter(|slot| slot.remote_public_key == remote)
            .for_each(|slot| slot.set_silence_limit(limit));
    }

    /// The silence limit kept for `remote`.
    pub fn silence_limit(&self, remote: [u8; 32]) -> Option<Duration> {
        self.lock().silence.get(&remote).copied()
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
        let alive = registry.slots.iter().filter_map(Weak::upgrade);
        alive.filter(|slot| !slot.is_killed()).collect()
    }

    /// How many tunnels are still in the registry and not aborted (for tests).
    #[cfg(test)]
    pub fn open(&self) -> usize {
        let registry = self.lock();
        let alive = registry.slots.iter().filter_map(Weak::upgrade);
        alive.filter(|slot| !slot.is_killed()).count()
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
#[path = "tunnels_tests.rs"]
mod tests;
