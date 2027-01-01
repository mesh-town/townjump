// JS: the `HyperDHT` node (connect, mutablePut, mutableGet, destroy, suspend, resume, createServer).
// See also: factory.rs creates the node, node.rs holds its state, server.rs — the node server, stream.rs — the connection stream.
use crate::error::map_error;
use crate::lan_race;
use crate::node::{Node, fork_pair};
use crate::opts_map::fork_connect_opts;
use crate::server::PeeroxideServer;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use townjump_dht::{
    ConnectOpts, Dht, DhtConnection, DhtError, Incoming, MutableRecord, NodeMode, ServerOpts,
};
use townjump_keys::KeyPair;

/// DHT node; one `UdxRuntime` per node (in `Node`).
pub struct PeeroxideDht {
    pub(crate) node: Arc<Node>,
}

impl PeeroxideDht {
    pub(crate) fn new(node: Arc<Node>) -> PeeroxideDht {
        PeeroxideDht { node }
    }

    /// Sets how long the tunnels to the peer `remote` repeat packets without an answer before they fail, for a peer
    /// that sleeps. It applies to the live tunnels and to the later ones. `None` restores the default (six repeats,
    /// about 13 s on a fast link) and forgets the peer.
    pub fn set_silence_limit(&self, remote: [u8; 32], limit: Option<Duration>) {
        self.node.tunnels.set_silence_limit(remote, limit);
    }

    /// The limit set by [`Self::set_silence_limit`] for the peer `remote`; `None` — the default.
    pub fn silence_limit(&self, remote: [u8; 32]) -> Option<Duration> {
        self.node.tunnels.silence_limit(remote)
    }

    /// For a device that saves its battery: the node sends its maintenance packets only on [`Self::beat`], so the
    /// radio wakes once for all of them. These are the keepalives of the tunnels, the pings of the relays that hold
    /// the record of its server, the pings and the refresh of the routing table, and the keepalives of the
    /// connections to blind relays. `false`, the default: each packet goes out on its own timer, 3 to 40 s.
    pub fn set_on_beat(&self, on: bool) {
        self.node.tunnels.set_on_beat(on);
        self.node.handle.dht().set_on_beat(on);
    }

    /// The mode set by [`Self::set_on_beat`].
    pub fn on_beat(&self) -> bool {
        self.node.tunnels.on_beat()
    }

    /// Sends the maintenance packets that are due; nothing unless [`Self::set_on_beat`] is on. Give a beat at least
    /// every 20 s: the NAT mappings live on these packets. A tunnel written to at the beat sends no keepalive.
    pub fn beat(&self) {
        self.node.tunnels.beat();
        self.node.handle.dht().beat();
    }

    /// Whether the peer `remote` keeps the tunnels alive on its own beat, so it can sleep between the beats. This node
    /// then sends it a keepalive only after 25 s without a packet in either direction: when the beats stop, that holds
    /// the NAT mappings open. While this node is on the beat itself, its keepalives go out on the beat.
    pub fn set_quiet(&self, remote: [u8; 32], quiet: bool) {
        self.node.tunnels.set_quiet(remote, quiet);
    }

    /// The mark set by [`Self::set_quiet`] for the peer `remote`.
    pub fn is_quiet(&self, remote: [u8; 32]) -> bool {
        self.node.tunnels.is_quiet(remote)
    }

    /// The IPv4 address other nodes see this node at: behind a NAT, the outside address of the router. `None` while it
    /// is not known: the node needs answers of three other nodes that agree. After a network change it can go back to
    /// `None` and then to a new address.
    pub async fn outside_ip(&self) -> Result<Option<Ipv4Addr>, DhtError> {
        self.node.outside_ip().await
    }
}

impl fmt::Debug for PeeroxideDht {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeeroxideDht").finish_non_exhaustive()
    }
}

impl Dht for PeeroxideDht {
    type Server = PeeroxideServer;

    async fn to_array(&self, limit: Option<usize>) -> Result<Vec<SocketAddrV4>, DhtError> {
        self.node.to_array(limit).await
    }

    fn create_server(&self, opts: ServerOpts) -> Result<(PeeroxideServer, Incoming), DhtError> {
        PeeroxideServer::create(Arc::clone(&self.node), opts)
    }

    /// `opts.reusable_socket` — retry along the route of the previous connection to the same server (JS `reusableSocket`).
    async fn connect(
        &self,
        remote: [u8; 32],
        opts: ConnectOpts,
    ) -> Result<DhtConnection, DhtError> {
        let conn = lan_race::connect(&self.node, remote, fork_connect_opts(opts)).await?;
        self.node.adopt(conn)
    }

    /// Does not wait for the node bootstrap and does no DHT lookup: dials `addr` directly with default options.
    async fn connect_direct(
        &self,
        remote: [u8; 32],
        addr: SocketAddrV4,
    ) -> Result<DhtConnection, DhtError> {
        self.node.check_alive()?;
        let node = &self.node;
        let target = SocketAddr::V4(addr);
        let connected = node
            .handle
            .connect_to(&node.identity, remote, target, &node.runtime);
        node.adopt(connected.await.map_err(map_error)?)
    }

    /// Port of the node's DHT socket.
    async fn local_port(&self) -> Result<u16, DhtError> {
        self.node.check_alive()?;
        self.node.handle.local_port().await.map_err(map_error)
    }

    /// Fails with `Backend("Too few nodes responded")` when no node answered the put query (JS `_endAfterCommit`).
    async fn mutable_put(
        &self,
        kp: &KeyPair,
        value: &[u8],
        seq: Option<u64>,
    ) -> Result<u64, DhtError> {
        self.node.check_alive()?;
        let pair = fork_pair(kp);
        let put = self.node.handle.mutable_put(&pair, value, seq.unwrap_or(0));
        Ok(put.await.map_err(map_error)?.seq)
    }

    /// `latest` is not read: the fork always returns the highest `seq`.
    async fn mutable_get(
        &self,
        pk: [u8; 32],
        latest: Option<bool>,
    ) -> Result<Option<MutableRecord>, DhtError> {
        let _ = latest;
        self.node.check_alive()?;
        let got = self
            .node
            .handle
            .mutable_get(&pk, 0)
            .await
            .map_err(map_error)?;
        Ok(got.map(|r| MutableRecord {
            seq: r.seq,
            value: r.value,
        }))
    }

    async fn destroy(&self) -> Result<(), DhtError> {
        self.node.destroy().await
    }

    /// Like `dht.suspend()`: servers go silent, issued tunnels are torn down (`Node::suspend`).
    async fn suspend(&self) -> Result<(), DhtError> {
        self.node.suspend().await
    }

    async fn resume(&self) -> Result<(), DhtError> {
        self.node.resume().await
    }

    fn node_mode(&self) -> NodeMode {
        self.node.mode()
    }

    async fn mode_changed(&self, last: NodeMode) -> Result<NodeMode, DhtError> {
        self.node.mode_changed(last).await
    }

    async fn set_adaptive(&self, on: bool) -> Result<(), DhtError> {
        self.node.set_adaptive(on).await
    }
}

#[cfg(test)]
#[path = "dht_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dht_lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
#[path = "addr_tests.rs"]
mod addr_tests;

#[cfg(test)]
#[path = "dht_put_tests.rs"]
mod put_tests;

#[cfg(test)]
#[path = "dht_start_tests.rs"]
mod dht_start_tests;

#[cfg(test)]
#[path = "dht_fresh_tests.rs"]
mod dht_fresh_tests;

#[cfg(test)]
#[path = "dht_beat_tests.rs"]
mod beat_tests;
