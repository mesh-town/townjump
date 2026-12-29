//! What a connection learns when its stream moves from the relay to the direct path: the socket
//! stays held, and the peer gets a route once it has answered over that socket.
// JS: hyperdht/lib/connect.js (`onsocket`, socket pool routes)

use std::net::SocketAddr;

use libudx::UdxSocket;

use crate::hyperdht::reuse::{Lease, Reuse};
use crate::messages::Ipv4Peer;
use crate::rpc::{DhtError, DhtHandle};

/// How many times the peer is asked before it counts as silent.
const TRIES: u32 = 4;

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

    /// Ping `addr` over the held `socket` up to [`TRIES`] times, 1 s each, and remember the
    /// route when the peer answers. A peer that does not read its socket stays silent: a route
    /// to it would delay every new connection. IPv6 has no routes.
    pub(crate) async fn route(self, socket: UdxSocket, addr: SocketAddr) {
        let SocketAddr::V4(v4) = addr else {
            return;
        };
        let peer = Ipv4Peer {
            host: v4.ip().to_string(),
            port: v4.port(),
        };
        for _ in 0..TRIES {
            match self.dht.ping_via_socket(peer.clone(), socket.clone()).await {
                Ok(_) => {
                    self.reuse.add_route(self.key, &socket, peer);
                    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: route learned");
                    return;
                }
                // No reply in time: ask again.
                Err(DhtError::RequestFailed(_)) => {}
                Err(e) => {
                    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: ping failed: {e}");
                    return;
                }
            }
        }
        tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, "upgrade: no route, the peer is silent");
    }
}

#[cfg(test)]
#[path = "learn_tests.rs"]
mod tests;
