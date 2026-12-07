//! Host names that resolved once: raw string -> current `ip:port` and the time of the last resolution.
//! js `dht-rpc` resolves bootstrap names on every short query; here they are resolved again at most
//! once per `RERESOLVE_INTERVAL`. Neighbour: `node_bootstrap` (the resolution round itself).

use std::time::Duration;

use tokio::time::Instant;

/// A resolved name is resolved again when its last resolution is at least this old.
pub(super) const RERESOLVE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct BootstrapNames {
    entries: Vec<Entry>,
    /// Literal `ip:port` strings of the start list; they are never resolved again.
    literals: Vec<String>,
}

struct Entry {
    raw: String,
    addr: String,
    at: Instant,
}

impl BootstrapNames {
    /// Remembers an address that came from a literal `ip:port` string.
    pub(super) fn record_literal(&mut self, addr: &str) {
        if !self.literals.iter().any(|a| a == addr) {
            self.literals.push(addr.into());
        }
    }

    /// True when `addr` is held by a literal or by a name other than `raw`.
    pub(super) fn held_by_other(&self, raw: &str, addr: &str) -> bool {
        self.literals.iter().any(|a| a == addr)
            || self.entries.iter().any(|e| e.raw != raw && e.addr == addr)
    }

    /// Names whose last resolution is old enough to run again.
    pub(super) fn due(&self) -> Vec<String> {
        let now = Instant::now();
        self.entries
            .iter()
            .filter(|e| now.duration_since(e.at) >= RERESOLVE_INTERVAL)
            .map(|e| e.raw.clone())
            .collect()
    }

    /// Stores the result of a resolution; returns the address the name had before, if any.
    pub(super) fn record(&mut self, raw: &str, addr: &str) -> Option<String> {
        let at = Instant::now();
        let Some(e) = self.entries.iter_mut().find(|e| e.raw == raw) else {
            let entry = Entry {
                raw: raw.into(),
                addr: addr.into(),
                at,
            };
            self.entries.push(entry);
            return None;
        };
        e.at = at;
        Some(std::mem::replace(&mut e.addr, addr.into()))
    }
}
