//! Standalone entry point that runs a blind-relay server on top of a
//! [`crate::hyperdht::HyperDhtHandle`].
//!
//! This module wires the protocol-only engine in [`crate::blind_relay`] to
//! real transport: it accepts incoming `PEER_HANDSHAKE` requests (via
//! [`crate::hyperdht::ServerEvent`]), finalizes each into an encrypted
//! connection, opens a `"blind-relay"` Protomux channel on it, and drives a
//! [`crate::blind_relay::BlindRelaySession`] against a shared
//! [`crate::blind_relay::BlindRelayServer`]. When a pairing matches, it
//! creates the two raw UDX data-plane streams and bridges them with
//! [`libudx::UdxStream::relay_to`] (packet-level, blind — peeroxide never
//! decrypts relayed application data).
//!
//! With `RelayServiceConfig::announce` the control-connection server listens with
//! [`crate::server::Server::listen`], as any server does: it announces `hash(public_key)` to three
//! nodes (what `dht.connect()`/`findPeer` clients look up), pings them to keep the NAT mapping of
//! the relay open, and announces again when they are lost or every ~5 min. When `listen` returns
//! an error (the node is suspended), it runs again every 10 s. With no network `listen` succeeds
//! with no node, and the keep-alive tries again after 3, 6, 12, 24, 48 s, then every 60 s.
//! Without `announce` the relay sends no record and no pings and answers only handshakes sent
//! straight to its address.
//!
//! The service additionally runs periodic maintenance around the shared
//! pairing table: it sweeps expired pending pairings, closes sessions with no active pair
//! that are idle past `idle_session_timeout`, and tears down bridged data-plane streams when an
//! active token is unpaired or either session closes. See
//! [`crate::blind_relay`] for the protocol-level pairing/session lifecycle.
//!
//! Deliberately independent of upstream `peeroxide::Swarm`: a relay has no topics,
//! no peer discovery, and no retry bookkeeping, so this reimplements only
//! the minimal "accept a handshake, finalize a connection" path rather than
//! reusing `Swarm`'s internals.
//!
//! Control connections come from a regular [`crate::server::Server`] listening on the relay's
//! key: a client behind a NAT is hole-punched (or dialed back when it is open), a peer whose
//! own NAT is random is refused a punch.
//!
//! Admission: `RelayServiceConfig::peer_firewall` sees each connecting peer's
//! key; a refused peer gets no reply and no session (like a server firewall).
//!
//! Stop: every task of the service (accept loop, announce, sweep, bridge,
//! sessions and their Mux drivers) is owned by the returned
//! [`RelayServiceHandle`]; `close` stops them and withdraws the relay,
//! dropping the handle aborts them.
//!
//! Files: `accept` (server options, control connections), `announce` (listen and retry), `session` (control session and its socket),
//! `bridge` (data plane), `stop` (task ownership and the stop handle).
// JS: blind-relay/index.js

mod accept;
mod announce;
mod bridge;
#[cfg(test)]
#[path = "idle_tests.rs"]
mod idle_tests;
#[cfg(test)]
#[path = "nat_tests.rs"]
mod nat_tests;
#[cfg(test)]
#[path = "quiet_tests.rs"]
mod quiet_tests;
#[cfg(test)]
#[path = "relays_tests.rs"]
mod relays_tests;
mod session;
mod stop;
#[cfg(test)]
mod test_net;

use std::sync::Arc;
use std::time::Duration;

use libudx::{RuntimeHandle, UdxRuntime};
use tokio::sync::mpsc;

use crate::blind_relay::{BlindRelayServer, BlindRelayServerConfig, MatchedPairing};
use crate::hyperdht::{HyperDhtHandle, KeyPair, ServerEvent};
use crate::secret_stream::BEAT_LIMIT;
use crate::server::Server;

use bridge::bridge_matched_pairings;
use session::SessionSockets;
use stop::TaskSet;

pub use stop::RelayServiceHandle;

/// Configuration for [`run_relay_server`].
#[derive(Clone)]
#[non_exhaustive]
pub struct RelayServiceConfig {
    /// Limits/timeouts for the shared [`BlindRelayServer`] engine.
    pub relay: BlindRelayServerConfig,
    /// How often to sweep expired (timed-out) pending pairings.
    pub sweep_interval: Duration,
    /// Announce `hash(public_key)` on the DHT and keep the record alive (default `true`).
    pub announce: bool,
    /// Pause before the next try when the first announce failed.
    pub(crate) announce_retry: Duration,
    /// How long a control connection has no packet in either direction before the relay sends a keepalive. The
    /// client sends its own, on its timer or on its beat, so the relay stays silent and does not wake it. A client
    /// that sleeps longer still needs its NAT mapping: hence [`BEAT_LIMIT`], shorter than the time a NAT keeps it.
    pub(crate) quiet_keep_alive: Duration,
    /// Admission callback for connecting peers; `true` refuses (silence, no reply). `None` admits all.
    pub peer_firewall: Option<crate::server::Firewall>,
    /// How long a control connection repeats packets to a silent client before it fails, for clients that sleep.
    /// `None` (default): six repeats, about 13 s on a fast link. The end of the connection ends the pairs of the client.
    pub silence_limit: Option<Duration>,
}

impl Default for RelayServiceConfig {
    fn default() -> Self {
        Self {
            relay: BlindRelayServerConfig::default(),
            sweep_interval: Duration::from_secs(30),
            announce: true,
            announce_retry: announce::ANNOUNCE_RETRY,
            quiet_keep_alive: BEAT_LIMIT,
            peer_firewall: None,
            silence_limit: None,
        }
    }
}

impl std::fmt::Debug for RelayServiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayServiceConfig")
            .field("relay", &self.relay)
            .field("sweep_interval", &self.sweep_interval)
            .field("announce", &self.announce)
            .field("announce_retry", &self.announce_retry)
            .field("quiet_keep_alive", &self.quiet_keep_alive)
            .field(
                "peer_firewall",
                &self.peer_firewall.as_ref().map(|_| "<callback>"),
            )
            .field("silence_limit", &self.silence_limit)
            .finish()
    }
}

/// Everything a control session needs from the running service (cheap to clone).
#[derive(Clone)]
struct Service {
    relay: BlindRelayServer,
    matched_tx: mpsc::UnboundedSender<MatchedPairing>,
    sockets: SessionSockets,
    tasks: TaskSet,
    /// See [`RelayServiceConfig::silence_limit`].
    silence_limit: Option<Duration>,
    /// See [`RelayServiceConfig::quiet_keep_alive`].
    quiet_keep_alive: Duration,
}

/// Errors from running the relay service.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RelayServiceError {
    /// The DHT server-event channel closed unexpectedly.
    #[error("DHT server-event channel closed")]
    ChannelClosed,
}

/// Run a blind-relay server against an already-spawned [`HyperDhtHandle`].
///
/// Consumes `server_rx` (the `ServerEvent` receiver returned by
/// `hyperdht::spawn`) until it closes or the service is stopped. Returns the
/// shared [`BlindRelayServer`] handle (for stats/inspection — e.g. periodic
/// logging) alongside the [`RelayServiceHandle`] that owns every task of the
/// service: `close` withdraws it, dropping the handle aborts it.
pub fn run_relay_server(
    runtime_handle: Arc<RuntimeHandle>,
    dht: HyperDhtHandle,
    key_pair: KeyPair,
    server_rx: mpsc::UnboundedReceiver<ServerEvent>,
    config: RelayServiceConfig,
) -> (BlindRelayServer, RelayServiceHandle) {
    let target = crate::crypto::hash(&key_pair.public_key);
    let tasks = TaskSet::new();
    let (to_server_tx, to_server_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let (server, incoming) = Server::new(
        dht.clone(),
        to_server_rx,
        UdxRuntime::shared(Arc::clone(&runtime_handle)),
        accept::server_opts(&config),
    );
    let server = Arc::new(server);
    tasks.spawn(forward_events(server_rx, to_server_tx, tasks.clone()));
    if config.announce {
        tasks.spawn(announce::announce(
            Arc::clone(&server),
            key_pair.clone(),
            config.announce_retry,
        ));
    } else if let Err(e) = server.listen_unannounced(key_pair.clone()) {
        tracing::warn!(err = %e, "relay: control-connection server failed to start");
    }

    let relay = BlindRelayServer::new(config.relay.clone());
    let (matched_tx, matched_rx) = mpsc::unbounded_channel::<MatchedPairing>();

    // Wires the raw UDX data-plane streams for every matched pairing and
    // bridges them bidirectionally.
    let sockets = SessionSockets::default();
    tasks.spawn(bridge_matched_pairings(
        Arc::clone(&runtime_handle),
        relay.clone(),
        matched_rx,
        tasks.clone(),
        sockets.clone(),
    ));
    tasks.spawn(sweep_loop(relay.clone(), config.sweep_interval));

    let service = Service {
        relay: relay.clone(),
        matched_tx,
        sockets,
        tasks: tasks.clone(),
        silence_limit: config.silence_limit,
        quiet_keep_alive: config.quiet_keep_alive,
    };
    tasks.spawn(accept::accept_loop(service, incoming));

    let handle = RelayServiceHandle::new(tasks, dht, key_pair, target, config.announce, server);
    (relay, handle)
}

/// Periodically sweep pending pairings that timed out and sessions with no active pair
/// that are idle past `idle_session_timeout` (peeroxide-only — see
/// `BlindRelayServerConfig::idle_session_timeout`).
async fn sweep_loop(relay: BlindRelayServer, interval: Duration) {
    let mut ticker = tokio::time::interval(interval);
    ticker.tick().await; // skip immediate first tick
    loop {
        ticker.tick().await;
        relay.sweep_expired_pairings();
        relay.sweep_idle_sessions();
    }
}

/// Pass the node's server events on to the control-connection server; once the node's
/// channel closes the service is useless without its node, so every task is aborted (the
/// server's own task does not notice a closed event channel).
async fn forward_events(
    mut from: mpsc::UnboundedReceiver<ServerEvent>,
    to: mpsc::UnboundedSender<ServerEvent>,
    tasks: TaskSet,
) {
    while let Some(event) = from.recv().await {
        let _ = to.send(event);
    }
    tasks.abort_now();
}
