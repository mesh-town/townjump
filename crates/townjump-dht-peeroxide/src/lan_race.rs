// JS: none (townjump extension): connect by key races the DHT path against a LAN multicast probe.
// See also: dht.rs (`connect` calls `connect` here), node.rs (`Lan` responder), townjump-lan (probe protocol).
use crate::error::{map_error, refused};
use crate::node::Node;
use peeroxide_dht::hyperdht::{ConnectOpts as ForkConnectOpts, HyperDhtError, PeerConnection};
use std::future::Future;
use std::net::SocketAddr;
use townjump_dht::DhtError;

/// Connect by key: the DHT path (A) against the LAN probe (B); the first connection wins, the loser is dropped.
/// An error is always A's; B's errors are `debug` lines. If A fails first, B is awaited to the end of its window,
/// unless A's failure is a refusal (the node is destroyed or suspended, the server said no): the LAN cannot change it.
pub(crate) async fn connect(
    node: &Node,
    remote: [u8; 32],
    opts: ForkConnectOpts,
) -> Result<PeerConnection, DhtError> {
    if !node.lan.setup.enabled || !lan_allowed(&opts) {
        return Box::pin(dht_path(node, remote, opts))
            .await
            .map_err(|f| f.error);
    }
    node.check_alive()?;
    // Boxed: the futures are large and the callers run on small test stacks.
    race(
        Box::pin(dht_path(node, remote, opts)),
        Box::pin(lan_path(node, remote)),
    )
    .await
}

/// The LAN path dials the server directly, so it is skipped when the caller routes the connection explicitly:
/// through a relay, or with LAN shortcuts switched off.
pub(crate) fn lan_allowed(opts: &ForkConnectOpts) -> bool {
    opts.relay_through.is_none() && opts.local_connection
}

/// Why the DHT path failed, and whether that is a final answer (`refused`) the LAN path cannot improve.
pub(crate) struct DhtFailure {
    pub error: DhtError,
    pub refused: bool,
}

impl From<DhtError> for DhtFailure {
    fn from(error: DhtError) -> Self {
        Self {
            error,
            refused: false,
        }
    }
}

async fn dht_path(
    node: &Node,
    remote: [u8; 32],
    opts: ForkConnectOpts,
) -> Result<PeerConnection, DhtFailure> {
    let refusal = |error| DhtFailure {
        error,
        refused: true,
    };
    node.ready().await.map_err(refusal)?;
    let connected =
        node.handle
            .connect_with_options(&node.identity, remote, &[], &node.runtime, opts);
    connected.await.map_err(failure_of)
}

/// Classifies a fork error: the mapped error plus whether the LAN cannot fix it.
pub(crate) fn failure_of(e: HyperDhtError) -> DhtFailure {
    DhtFailure {
        refused: refused(&e),
        error: map_error(e),
    }
}

/// `None` at once when the node is destroyed: no probe leaves a node that is gone.
pub(crate) async fn lan_path(node: &Node, remote: [u8; 32]) -> Option<PeerConnection> {
    alive(node)?;
    let target = peeroxide_dht::crypto::hash(&remote);
    let Some(addr) =
        townjump_lan::find(&node.lan.setup.config, target, &node.lan.setup.timing).await
    else {
        tracing::debug!("lan: discovery found no server on the local network");
        return None;
    };
    let dialed =
        node.handle
            .connect_to(&node.identity, remote, SocketAddr::V4(addr), &node.runtime);
    dialed
        .await
        .inspect_err(|e| tracing::debug!("lan: dialing {addr} failed: {e}"))
        .ok()
}

fn alive(node: &Node) -> Option<()> {
    node.check_alive().ok()
}

pub(crate) async fn race<A, B>(dht: A, lan: B) -> Result<PeerConnection, DhtError>
where
    A: Future<Output = Result<PeerConnection, DhtFailure>>,
    B: Future<Output = Option<PeerConnection>>,
{
    tokio::pin!(dht, lan);
    let mut dht_error = None;
    let mut lan_open = true;
    loop {
        tokio::select! {
            result = &mut dht, if dht_error.is_none() => match result {
                Ok(conn) => return Ok(conn),
                Err(f) if f.refused => return Err(f.error),
                Err(f) => dht_error = Some(f.error),
            },
            found = &mut lan, if lan_open => match found {
                Some(conn) => return Ok(conn),
                None => lan_open = false,
            },
        }
        if !lan_open && let Some(e) = dht_error.take() {
            return Err(e);
        }
    }
}
