use libudx::UdxRuntime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::holepuncher::Holepuncher;
use crate::hyperdht::{
    self, HyperDhtConfig, HyperDhtError, HyperDhtHandle, KeyPair, ServerEvent, StreamLimits,
};
use crate::messages::Ipv4Peer;
use crate::rpc::DhtConfig;

/// One DHT node with its own UDX runtime; `events` feeds a `Server`.
pub(in crate::server) struct Node {
    pub(in crate::server) rt: UdxRuntime,
    pub(in crate::server) handle: HyperDhtHandle,
    pub(in crate::server) events: mpsc::UnboundedReceiver<ServerEvent>,
    pub(super) _task: JoinHandle<Result<(), HyperDhtError>>,
}

/// Nodes that are neither firewalled nor ephemeral (they join each other's routing
/// tables), so an ANNOUNCE reaches every one of them and each keeps a relay record.
pub(in crate::server) struct Cluster {
    /// The cluster nodes; `nodes[i]` listens at `addrs[i]`.
    pub(in crate::server) nodes: Vec<Node>,
    /// Addresses of the cluster nodes (`127.0.0.1:port`).
    pub(in crate::server) addrs: Vec<Ipv4Peer>,
}

fn peer(port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: "127.0.0.1".into(),
        port,
    }
}

async fn spawn_node(bootstrap: Vec<String>, firewalled: bool, ephemeral: bool) -> Node {
    spawn_node_on(bootstrap, "127.0.0.1", firewalled, ephemeral).await
}

/// As `spawn_node`, bound to `host` (the node's source address as the relays see it).
async fn spawn_node_on(
    bootstrap: Vec<String>,
    host: &str,
    firewalled: bool,
    ephemeral: bool,
) -> Node {
    spawn_node_limited(
        bootstrap,
        host,
        firewalled,
        ephemeral,
        StreamLimits::default(),
    )
    .await
}

/// As `spawn_node_on`, with the node-wide stream limits set.
async fn spawn_node_limited(
    bootstrap: Vec<String>,
    host: &str,
    firewalled: bool,
    ephemeral: bool,
    limits: StreamLimits,
) -> Node {
    let rt = UdxRuntime::new().expect("udx runtime");
    let dht = DhtConfig {
        bootstrap,
        host: host.into(),
        port: 0,
        firewalled,
        ephemeral: Some(ephemeral),
        ..DhtConfig::default()
    };
    let cfg = HyperDhtConfig {
        dht,
        stream_limits: limits,
        ..HyperDhtConfig::default()
    };
    let (task, handle, events) = hyperdht::spawn(&rt, cfg).await.expect("spawn node");
    handle.bootstrapped().await.expect("bootstrapped");
    Node {
        rt,
        handle,
        events,
        _task: task,
    }
}

/// A cluster of `n >= 2` nodes; the first one is the bootstrap of the rest.
pub(in crate::server) async fn cluster(n: usize) -> Cluster {
    assert!(n >= 2, "a cluster needs at least 2 nodes");
    let first = spawn_node(vec![], false, false).await;
    let first_port = first.handle.local_port().await.expect("port");
    let bootstrap = vec![format!("127.0.0.1:{first_port}")];
    let mut addrs = vec![peer(first_port)];
    let mut nodes = vec![first];
    for _ in 1..n {
        let node = spawn_node(bootstrap.clone(), false, false).await;
        addrs.push(peer(node.handle.local_port().await.expect("port")));
        nodes.push(node);
    }
    Cluster { nodes, addrs }
}

/// A routable node that joins the cluster, bound to `host` (a relay node: it must keep its
/// announcement, and clients on this machine reach it by a name other than loopback).
pub(in crate::server) async fn member_on(cluster: &Cluster, host: &str) -> Node {
    let port = cluster.addrs[0].port;
    spawn_node_on(vec![format!("127.0.0.1:{port}")], host, false, false).await
}

/// A node outside the cluster list that bootstraps through the cluster.
pub(in crate::server) async fn node(cluster: &Cluster, firewalled: bool) -> Node {
    let port = cluster.addrs[0].port;
    spawn_node(vec![format!("127.0.0.1:{port}")], firewalled, true).await
}

/// As [`node`], with the node-wide stream limits set.
pub(in crate::server) async fn node_limited(
    cluster: &Cluster,
    firewalled: bool,
    limits: StreamLimits,
) -> Node {
    let port = cluster.addrs[0].port;
    spawn_node_limited(
        vec![format!("127.0.0.1:{port}")],
        "127.0.0.1",
        firewalled,
        true,
        limits,
    )
    .await
}

/// As [`node`], bound to `host` instead of `127.0.0.1` (a LAN address of this machine, see
/// [`lan_host`]): the cluster sees the node coming from another host than its own.
pub(in crate::server) async fn node_on(cluster: &Cluster, host: &str, firewalled: bool) -> Node {
    let port = cluster.addrs[0].port;
    spawn_node_on(vec![format!("127.0.0.1:{port}")], host, firewalled, true).await
}

/// The first non-loopback IPv4 address of this machine; panics when there is none.
pub(in crate::server) fn lan_host() -> String {
    Holepuncher::local_addresses(0)
        .into_iter()
        .map(|a| a.host)
        .find(|host| !host.starts_with("127."))
        .expect("the test needs a non-loopback IPv4 interface")
}

/// Deterministic key pair: seed `[tag; 32]`.
pub(in crate::server) fn key(tag: u8) -> KeyPair {
    KeyPair::from_seed([tag; 32])
}
