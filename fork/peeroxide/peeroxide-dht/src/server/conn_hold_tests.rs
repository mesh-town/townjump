//! Tests for `conn::finish`: the connection of a peer that finished the DHT handshake but sends no
//! `SecretStream` header. `from_session` reads the peer's header at the first read, so the server
//! still hands the connection out, and the connection keeps its lease on the socket.
//! Real time (live UDX sockets): the `LINGER` delay is waited out with a real `sleep`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use libudx::{UdxRuntime, UdxSocket};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use super::conn::{Pending, finish};
use super::relay::learn_of;
use super::test_net::cluster;
use crate::hyperdht::{LINGER, NodeLimits, PeerConnection, Reuse, alloc_stream_id};
use crate::noise_wrap::NoiseWrapResult;

const REMOTE_ID: u32 = 4242;

async fn bound(rt: &UdxRuntime) -> UdxSocket {
    let socket = rt.create_socket().await.expect("socket");
    let any: SocketAddr = "127.0.0.1:0".parse().expect("address");
    socket.bind(any).await.expect("bind");
    socket
}

fn noise() -> NoiseWrapResult {
    NoiseWrapResult {
        is_initiator: false,
        remote_public_key: [7; 32],
        holepunch_secret: [0; 32],
        handshake_hash: [3; 64],
        tx: [1; 32],
        rx: [2; 32],
    }
}

#[tokio::test]
async fn server_holds_the_socket_while_the_peer_is_silent() {
    // given: a server socket held in the pool, and a peer socket that never answers
    let rt = UdxRuntime::new().expect("runtime");
    let (socket, silent_peer) = (bound(&rt).await, bound(&rt).await);
    let peer_addr = silent_peer.local_addr().await.expect("peer address");
    let reuse = Reuse::new(Arc::new(|_, _, _| {}));
    let first_lease = reuse.hold(&socket).expect("hold of a bound socket");
    let stream = rt.create_stream(alloc_stream_id()).await.expect("stream");
    stream
        .connect(&socket, REMOTE_ID, peer_addr)
        .await
        .expect("connect");
    let pending = Pending {
        stream,
        socket: socket.clone(),
        noise: noise(),
        remote_udx_id: REMOTE_ID,
        punch: None,
        punch_socket: false,
        keep: Some(reuse.clone()),
        relay: None,
        limits: NodeLimits::default(),
    };
    let (tx, mut incoming) = mpsc::channel(1);

    // when: the server finishes the connection; the peer sends no header
    finish(pending, peer_addr, tx).await;

    // then: the connection is handed out at once, and it is silent
    let mut conn = timeout(Duration::from_secs(2), incoming.recv())
        .await
        .expect("no connection in 2 s: the server waits for the peer's header")
        .expect("incoming channel closed");
    let read = timeout(Duration::from_millis(200), conn.stream.read()).await;
    assert!(read.is_err(), "a silent peer must leave the read waiting");

    // and: the connection itself holds the socket after the first lease is gone
    drop(first_lease);
    sleep(LINGER + Duration::from_millis(700)).await;
    assert!(
        reuse.is_held(&socket),
        "the socket expired while the connection lives"
    );
    drop(conn);
}

/// `finish` for a peer that answers nothing, with no puzzle left in the slot.
async fn finish_without_puzzle(punch_socket: bool) -> (Reuse, UdxSocket, PeerConnection) {
    let rt = UdxRuntime::new().expect("runtime");
    let (socket, peer) = (bound(&rt).await, bound(&rt).await);
    let peer_addr = peer.local_addr().await.expect("peer address");
    let reuse = Reuse::new(Arc::new(|_, _, _| {}));
    let stream = rt.create_stream(alloc_stream_id()).await.expect("stream");
    stream
        .connect(&socket, REMOTE_ID, peer_addr)
        .await
        .expect("connect");
    let pending = Pending {
        stream,
        socket: socket.clone(),
        noise: noise(),
        remote_udx_id: REMOTE_ID,
        punch: None,
        punch_socket,
        keep: Some(reuse.clone()),
        relay: None,
        limits: NodeLimits::default(),
    };
    let (tx, mut incoming) = mpsc::channel(1);
    finish(pending, peer_addr, tx).await;
    let conn = timeout(Duration::from_secs(2), incoming.recv()).await;
    let conn = conn.expect("no connection in 2 s").expect("channel closed");
    (reuse, socket, conn)
}

#[tokio::test]
async fn a_client_that_came_before_the_relay_holds_the_punch_socket() {
    let (reuse, socket, _conn) = finish_without_puzzle(true).await;
    assert!(reuse.is_held(&socket), "the punch socket is not held");
    assert_eq!(reuse.route_sockets(&noise().remote_public_key).len(), 1);
}

#[tokio::test]
async fn the_node_socket_is_never_held() {
    let (reuse, socket, _conn) = finish_without_puzzle(false).await;
    assert!(!reuse.is_held(&socket), "the node socket is held");
    assert_eq!(reuse.route_sockets(&noise().remote_public_key).len(), 1);
}

#[tokio::test]
async fn only_a_punch_socket_of_a_reusable_pair_learns_a_route() {
    let cl = cluster(2).await;
    let dht = cl.nodes[0].handle.dht().clone();
    let rt = UdxRuntime::new().expect("runtime");
    let reuse = Reuse::new(Arc::new(|_, _, _| {}));
    let cases = [
        (false, Some(reuse.clone()), false),
        (true, Some(reuse.clone()), true),
        (true, None, false),
    ];
    for (punch_socket, keep, learns) in cases {
        let pending = Pending {
            stream: rt.create_stream(alloc_stream_id()).await.expect("stream"),
            socket: bound(&rt).await,
            noise: noise(),
            remote_udx_id: REMOTE_ID,
            punch: None,
            punch_socket,
            keep,
            relay: None,
            limits: NodeLimits::default(),
        };
        assert_eq!(learn_of(&pending, dht.clone()).is_some(), learns);
    }
}
