// JS: dht-rpc/index.js (`ephemeral`, `adaptive`, `remoteAddress`): fork `DhtMode` → `NodeMode`, and the node methods that use it.
// See also: dht.rs (the `Dht` trait methods call these), node.rs (the node state).
use crate::error::map_error;
use crate::node::Node;
use peeroxide_dht::messages::Ipv4Peer;
use peeroxide_dht::rpc::DhtMode;
use std::net::{Ipv4Addr, SocketAddrV4};
use townjump_dht::{DhtError, NodeMode};

/// `persistent = !ephemeral`; `firewalled` is copied; an address whose host is not a numeric IPv4 becomes `None`.
pub(crate) fn node_mode(mode: &DhtMode) -> NodeMode {
    let address = mode.address.as_ref().and_then(|peer| {
        let host = peer.host.parse().ok()?;
        Some(SocketAddrV4::new(host, peer.port))
    });
    NodeMode {
        persistent: !mode.ephemeral,
        adaptive: mode.adaptive,
        firewalled: mode.firewalled,
        address,
    }
}

/// The host of `observed`, else the one of `declared`: the mode keeps its address after the outside address changes.
/// A host that is not a numeric IPv4, or is `0.0.0.0`, is no address.
fn outside_ip_of(observed: Option<&Ipv4Peer>, declared: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    let known = |host: &Ipv4Addr| !host.is_unspecified();
    let observed = observed.and_then(|peer| peer.host.parse().ok());
    observed.filter(known).or(declared.filter(known))
}

impl Node {
    /// The IPv4 address other nodes see: the one from their answers, else the address of the node mode.
    pub async fn outside_ip(&self) -> Result<Option<Ipv4Addr>, DhtError> {
        self.check_alive()?;
        let observed = self.handle.remote_address().await.map_err(map_error)?;
        let declared = self.mode().address.map(|address| *address.ip());
        Ok(outside_ip_of(observed.as_ref(), declared))
    }

    pub fn mode(&self) -> NodeMode {
        node_mode(&self.handle.mode())
    }

    /// Waits until the mode differs from `last`; a closed channel is a destroyed node.
    pub async fn mode_changed(&self, last: NodeMode) -> Result<NodeMode, DhtError> {
        self.check_alive()?;
        let mut watch = self.handle.watch_mode();
        let changed = watch.wait_for(|m| node_mode(m) != last).await;
        let mode = changed.map_err(|_| DhtError::Destroyed)?;
        Ok(node_mode(&mode))
    }

    pub async fn set_adaptive(&self, on: bool) -> Result<(), DhtError> {
        self.check_alive()?;
        self.handle.set_adaptive(on).await.map_err(map_error)
    }
}

#[cfg(test)]
#[path = "node_mode_tests.rs"]
mod tests;
