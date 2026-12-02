use libudx::UdxRuntime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::cluster::{Cluster, Node, cluster, key, node};
use crate::hyperdht::{self, HyperDhtError, HyperDhtHandle, KeyPair, PeerConnection};
use crate::server::{Server, ServerOpts};

/// A started `Server` together with the node it runs on.
pub(in crate::server) struct Served {
    pub(in crate::server) server: Server,
    pub(in crate::server) incoming: mpsc::Receiver<PeerConnection>,
    pub(in crate::server) handle: HyperDhtHandle,
    _rt: UdxRuntime,
    _task: JoinHandle<Result<(), HyperDhtError>>,
}

impl Served {
    /// The UDX runtime of this server's node.
    pub(in crate::server) fn rt(&self) -> &UdxRuntime {
        &self._rt
    }

    /// Connects from this node (as `from`) to the peer listening on `to`.
    pub(in crate::server) async fn connect(
        &self,
        from: &KeyPair,
        to: [u8; 32],
        opts: hyperdht::ConnectOpts,
    ) -> Result<PeerConnection, HyperDhtError> {
        let rt = self.rt();
        self.handle
            .connect_with_options(from, to, &[], rt, opts)
            .await
    }
}

/// Two nodes that both listen (A on `key(2)`, B on `key(1)`), on one cluster.
pub(in crate::server) struct Listening {
    pub(in crate::server) _cluster: Cluster,
    pub(in crate::server) a: Served,
    pub(in crate::server) b: Served,
    pub(in crate::server) a_key: KeyPair,
    pub(in crate::server) b_key: KeyPair,
}

/// Starts [`Listening`]: both nodes firewalled (punch) or both open (direct); `a_opts` and
/// `b_opts` are the nodes' server options.
pub(in crate::server) async fn both_listen(
    firewalled: bool,
    a_opts: ServerOpts,
    b_opts: ServerOpts,
) -> Listening {
    let cluster = cluster(3).await;
    let (a_key, b_key) = (key(2), key(1));
    let a = serve(node(&cluster, firewalled).await, &a_key, a_opts).await;
    let b = serve(node(&cluster, firewalled).await, &b_key, b_opts).await;
    Listening {
        _cluster: cluster,
        a,
        b,
        a_key,
        b_key,
    }
}

/// Starts a `Server` on `node` (no `listen` yet).
pub(in crate::server) fn start(node: Node, opts: ServerOpts) -> Served {
    let rt = UdxRuntime::shared(node.rt.handle());
    let (server, incoming) = Server::new(node.handle.clone(), node.events, rt, opts);
    Served {
        server,
        incoming,
        handle: node.handle,
        _rt: node.rt,
        _task: node._task,
    }
}

/// Starts a `Server` on `node` and listens on `key`.
pub(in crate::server) async fn serve(node: Node, key: &KeyPair, opts: ServerOpts) -> Served {
    let served = start(node, opts);
    served.server.listen(key.clone()).await.expect("listen");
    served
}
