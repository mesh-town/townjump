//! What a connection learns when its stream moves from the relay to the direct path: the socket
//! stays held, and the peer gets a route once it has answered over that socket.
// JS: hyperdht/lib/connect.js (`onsocket`, socket pool routes)

use std::net::SocketAddr;
use std::time::Duration;

use libudx::UdxSocket;

use crate::hyperdht::reuse::{Lease, Reuse};
use crate::messages::Ipv4Peer;
use crate::rpc::{DhtError, DhtHandle};

/// How many times the peer is asked before it counts as silent.
const TRIES: u32 = 4;

/// A peer of an earlier version answers while its punch still runs, up to the close of its relay
/// session: the second question comes after that close (2 s at most).
const RECHECK_AFTER: Duration = Duration::from_secs(3);

/// Given to the supervisor only when both sides agreed on reusable sockets and the direct
/// socket is a punch socket (never the node's own: a hold takes its receive path).
pub(crate) struct Learn {
    pub(crate) dht: DhtHandle,
    pub(crate) reuse: Reuse,
    /// Public key of the peer.
    pub(crate) key: [u8; 32],
}

impl Learn {
    pub(crate) fn hold(&self, socket: &UdxSocket) -> Option<Lease> {
        self.reuse.hold(socket)
    }

    /// Remember the route once the peer answers over the held `socket`, then ask again and drop
    /// it if the peer went silent. A peer that does not read its socket stays silent: a route
    /// to it would delay every new connection. IPv6 has no routes.
    pub(crate) async fn route(self, socket: UdxSocket, addr: SocketAddr) {
        let SocketAddr::V4(v4) = addr else {
            return;
        };
        let peer = Ipv4Peer {
            host: v4.ip().to_string(),
            port: v4.port(),
        };
        if self.answers(&peer, &socket).await != Some(true) {
            tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: no route");
            return;
        }
        self.reuse.add_route(self.key, &socket, peer.clone());
        tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: route learned");
        tokio::time::sleep(RECHECK_AFTER).await;
        if self.answers(&peer, &socket).await == Some(false) {
            self.reuse.drop_route(&self.key, &socket);
            tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: route dropped, the peer went silent");
        }
    }

    /// Ping up to [`TRIES`] times, 1 s each. `None`: the node cannot send (closed, suspended).
    async fn answers(&self, peer: &Ipv4Peer, socket: &UdxSocket) -> Option<bool> {
        for _ in 0..TRIES {
            match self.dht.ping_via_socket(peer.clone(), socket.clone()).await {
                Ok(_) => return Some(true),
                // No reply in time: ask again.
                Err(DhtError::RequestFailed(_)) => {}
                Err(e) => {
                    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", "upgrade: ping failed: {e}");
                    return None;
                }
            }
        }
        Some(false)
    }
}

#[cfg(test)]
#[path = "learn_tests.rs"]
mod tests;
