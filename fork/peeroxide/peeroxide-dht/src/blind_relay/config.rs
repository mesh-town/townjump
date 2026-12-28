//! Server configuration limits.

use std::time::Duration;

// ── Server ───────────────────────────────────────────────────────────────────
//
// Protocol-only implementation of the relay-matching engine (Node's
// `blind-relay` `Server`/`BlindRelaySession`/`BlindRelayPair` from
// `index.js`). This module has no dependency on libudx or UdxRuntime: it
// tracks the shared pairing table, per-session bookkeeping, and configurable
// limits, and hands a [`MatchedPairing`] to the caller once both sides of a
// token have registered. The caller (see `peeroxide-dht::relay_service`) is
// responsible for creating the two raw UDX streams and bridging them with
// `UdxStream::relay_to` — this module never touches transport.
//
// Node has no equivalent of `max_sessions`/`max_pairings_per_session`/
// `pairing_timeout`/`idle_session_timeout` — its `blind-relay` package is
// effectively unbounded and timeout-free. Peeroxide adds these as hardening
// measures with deliberately generous defaults, so normal deployments should
// not hit them in practice; see the field docs below for the exact behavior.

/// Configuration limits for a [`BlindRelayServer`].
///
/// Node's `blind-relay`/`blind-relay-service` has none of these — see the
/// module-level notes above. Peeroxide's defaults are intentionally generous,
/// but they are still real limits/timeouts rather than a literally unbounded
/// replica of Node's behavior.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BlindRelayServerConfig {
    /// Maximum number of concurrently accepted sessions. New connections
    /// past this cap are rejected by the caller (see `relay_service`).
    pub max_sessions: usize,
    /// Maximum number of concurrent pending+active pairings a single
    /// session may hold. Guards against one peer exhausting the relay's
    /// pairing table.
    pub max_pairings_per_session: usize,
    /// How long an unmatched (pending) pairing may wait for its other side
    /// before being dropped. Node has no such timeout; a pending pairing
    /// there lives forever until `unpair`/session close.
    pub pairing_timeout: Duration,
    /// How long a session may go without an active pair and without any
    /// activity (pair/unpair messages) before it is closed. A session with
    /// an active pair stays open for as long as the pair does. **No Node precedent** — confirmed
    /// against `blind-relay`'s source, a session and its streams there
    /// live until the channel actually closes or `unpair`/`destroy` is
    /// called explicitly; this is a deliberate peeroxide-only hardening
    /// addition, not a protocol requirement.
    pub idle_session_timeout: Duration,
}

impl Default for BlindRelayServerConfig {
    fn default() -> Self {
        Self {
            max_sessions: 10_000,
            max_pairings_per_session: 256,
            pairing_timeout: Duration::from_secs(300),
            idle_session_timeout: Duration::from_secs(600),
        }
    }
}
