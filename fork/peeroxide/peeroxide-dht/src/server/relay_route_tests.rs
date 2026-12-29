//! Cluster tests of the route that both sides learn when a relayed connection goes direct.

use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::ServerOpts;
use super::relay_flow_tests::{Relay, relay};
use crate::hyperdht::{ConnectOpts, LINGER, PeerConnection, RelayPath, RelayThrough};
use crate::server::test_net::{Cluster, Node, cluster, key, node, serve, within};

struct Fixture {
    _cluster: Cluster,
    _relay: Relay,
    client: Node,
    server: crate::hyperdht::HyperDhtHandle,
    opts: ConnectOpts,
    /// The echo task of each connection that the server accepted; it owns that end.
    accepted: mpsc::UnboundedReceiver<tokio::task::JoinHandle<()>>,
}

async fn setup(client_reusable: bool, server_reusable: bool) -> Fixture {
    setup_on(client_reusable, server_reusable, true).await
}

/// An open server (`firewalled: false`) awaits the client on the node socket.
async fn setup_on(client_reusable: bool, server_reusable: bool, firewalled: bool) -> Fixture {
    let cl = cluster(4).await;
    let r = relay(&cl).await;
    let server_opts = ServerOpts {
        relay_through: Some(RelayThrough::Key(r.pk)),
        reusable_socket: server_reusable,
        ..ServerOpts::default()
    };
    let served = serve(node(&cl, firewalled).await, &key(1), server_opts).await;
    let server = served.handle.clone();
    let (tx, accepted) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        // The whole of it: the server stops when it goes.
        let mut served = served;
        while let Some(mut conn) = served.incoming.recv().await {
            let echo = tokio::spawn(async move {
                while let Ok(Some(data)) = conn.stream.read().await {
                    if conn.stream.write(&data).await.is_err() {
                        return;
                    }
                }
            });
            let _ = tx.send(echo);
        }
    });
    let client = node(&cl, true).await;
    let opts = ConnectOpts {
        local_connection: false,
        reusable_socket: client_reusable,
        punch_delay: Some(Duration::from_secs(2)),
        ..ConnectOpts::default()
    };
    Fixture {
        _cluster: cl,
        _relay: r,
        client,
        server,
        opts,
        accepted,
    }
}

impl Fixture {
    async fn connect(&self) -> PeerConnection {
        let me = key(2);
        let to = key(1).public_key;
        let found = self.client.handle.connect_with_options(
            &me,
            to,
            &[],
            &self.client.rt,
            self.opts.clone(),
        );
        let conn = tokio::time::timeout(Duration::from_secs(20), found).await;
        conn.expect("connect in 20 s").expect("connected")
    }

    /// Connects, echoes, and waits until the path of the client is direct.
    async fn connect_and_switch(&mut self) -> PeerConnection {
        let mut conn = self.connect().await;
        let mut path = conn.relay_path().expect("relayed connection");
        echo(&mut conn).await;
        let direct = path.wait_for(|p| *p == RelayPath::Direct);
        let direct = tokio::time::timeout(Duration::from_secs(15), direct).await;
        assert!(direct.is_ok(), "client path became direct in 15 s");
        echo(&mut conn).await;
        conn
    }

    fn client_routes(&self) -> usize {
        self.client
            .handle
            .reuse
            .route_sockets(&key(1).public_key)
            .len()
    }

    fn server_routes(&self) -> usize {
        self.server.reuse.route_sockets(&key(2).public_key).len()
    }
}

async fn echo(conn: &mut PeerConnection) {
    let data = vec![5u8; 16 * 1024];
    conn.stream.write(&data).await.expect("write");
    let mut got = 0;
    while got < data.len() {
        got += conn.stream.read().await.expect("read").expect("open").len();
    }
}

async fn until(limit: Duration, ok: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !ok() {
        if start.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_connection_after_a_switch_goes_over_the_route() {
    within(async {
        let mut fx = setup(true, true).await;
        let mut first = fx.connect_and_switch().await;
        assert!(until(Duration::from_secs(5), || fx.client_routes() == 1).await);
        let hits = fx.client.handle.reuse.hits();
        let start = Instant::now();
        let mut second = fx.connect().await;
        echo(&mut second).await;
        assert!(start.elapsed() < Duration::from_secs(2), "slow");
        assert_eq!(fx.client.handle.reuse.hits(), hits + 1);
        assert_eq!(fx.client.handle.reuse.drops(), 0);
        assert!(second.relay_path().is_none());
        echo(&mut first).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_read_its_socket_leaves_no_route() {
    within(async {
        let mut fx = setup(true, true).await;
        fx.server.reuse.fail_next_hold();
        let _first = fx.connect_and_switch().await;
        tokio::time::sleep(Duration::from_secs(12)).await;
        assert_eq!(fx.server.reuse.held_count(), 0, "the server held a socket");
        assert_eq!((fx.client_routes(), fx.server_routes()), (0, 0));
        let mut second = fx.connect().await;
        echo(&mut second).await;
        assert_eq!(fx.client.handle.reuse.hits(), 0);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_sides_learn_the_route() {
    within(async {
        let mut fx = setup(true, true).await;
        let _first = fx.connect_and_switch().await;
        let both = until(Duration::from_secs(5), || {
            fx.client_routes() == 1 && fx.server_routes() == 1
        });
        assert!(
            both.await,
            "client {}, server {}",
            fx.client_routes(),
            fx.server_routes()
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_consent_nothing_is_held() {
    within(async {
        for (client, server) in [(false, true), (true, false)] {
            let mut fx = setup(client, server).await;
            let _first = fx.connect_and_switch().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(fx.client.handle.reuse.held_count(), 0);
            assert_eq!(fx.server.reuse.held_count(), 0);
            assert_eq!((fx.client_routes(), fx.server_routes()), (0, 0));
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_routes_go_with_the_stream() {
    within(async {
        let mut fx = setup(true, true).await;
        let first = fx.connect_and_switch().await;
        assert!(until(Duration::from_secs(5), || fx.client_routes() == 1).await);
        drop(first);
        // The server's end closes with its echo task.
        fx.accepted.recv().await.expect("accepted").abort();
        tokio::time::sleep(LINGER + Duration::from_secs(1)).await;
        assert_eq!((fx.client_routes(), fx.server_routes()), (0, 0));
        assert_eq!(fx.client.handle.reuse.held_count(), 0);
        assert_eq!(fx.server.reuse.held_count(), 0);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_on_its_node_socket_holds_nothing() {
    within(async {
        let fx = setup_on(true, true, false).await;
        let mut conn = fx.connect().await;
        echo(&mut conn).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(fx.server.reuse.held_count(), 0);
    })
    .await;
}
