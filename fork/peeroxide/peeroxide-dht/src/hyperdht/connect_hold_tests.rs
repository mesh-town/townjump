//! Tests for the client side of the socket hold: a connection whose server is silent still owns
//! a lease on its socket (`finish_via`, `punched_connection`). Real time (live UDX sockets): the
//! `LINGER` delay is waited out with a real `sleep`.

use std::net::SocketAddr;
use std::time::Duration;

use libudx::{UdxRuntime, UdxSocket};
use tokio::time::{sleep, timeout};

use crate::hyperdht::connect_flow::Handshaken;
use crate::hyperdht::connect_route::Via;
use crate::hyperdht::connection::ConnectResult;
use crate::hyperdht::{HyperDhtConfig, HyperDhtHandle, LINGER, spawn};
use crate::hyperdht_messages::{FIREWALL_OPEN, NoisePayload, UdxInfo};
use crate::messages::Ipv4Peer;
use crate::noise_wrap::NoiseWrapResult;
use crate::router::HandshakeResult;
use crate::rpc::DhtConfig;

const REMOTE_ID: u32 = 4242;

async fn bound(rt: &UdxRuntime) -> UdxSocket {
    let socket = rt.create_socket().await.expect("socket");
    let any: SocketAddr = "127.0.0.1:0".parse().expect("address");
    socket.bind(any).await.expect("bind");
    socket
}

/// A node with no bootstrap: only its `Reuse` pool is used.
async fn node(rt: &UdxRuntime) -> HyperDhtHandle {
    let cfg = HyperDhtConfig {
        dht: DhtConfig {
            bootstrap: vec![],
            host: "127.0.0.1".to_string(),
            ephemeral: Some(true),
            firewalled: true,
            ..DhtConfig::default()
        },
        ..HyperDhtConfig::default()
    };
    let (_task, handle, _events) = spawn(rt, cfg).await.expect("spawn node");
    handle
}

fn noise() -> NoiseWrapResult {
    NoiseWrapResult {
        is_initiator: true,
        remote_public_key: [7; 32],
        holepunch_secret: [0; 32],
        handshake_hash: [3; 64],
        tx: [1; 32],
        rx: [2; 32],
    }
}

fn udx_info() -> UdxInfo {
    UdxInfo {
        version: 1,
        reusable_socket: true,
        id: u64::from(REMOTE_ID),
        seq: 0,
    }
}

fn peer(addr: SocketAddr) -> Ipv4Peer {
    Ipv4Peer {
        host: addr.ip().to_string(),
        port: addr.port(),
    }
}

fn handshaken(server: SocketAddr, local_stream_id: u32) -> Handshaken {
    Handshaken {
        relay: peer(server),
        nw_result: noise(),
        remote_payload: NoisePayload {
            version: 1,
            error: 0,
            firewall: FIREWALL_OPEN,
            holepunch: None,
            addresses4: vec![],
            addresses6: vec![],
            udx: Some(udx_info()),
            secret_stream: None,
            relay_through: None,
            relay_addresses: None,
        },
        hs_result: HandshakeResult {
            noise: vec![],
            relayed: false,
            server_address: peer(server),
            client_address: peer(server),
        },
        local_stream_id,
        relay_ask: None,
        via: None,
        direct_dial: true,
    }
}

#[tokio::test]
async fn client_route_holds_the_socket_while_the_server_is_silent() {
    // given: a client socket held in the pool, and a server socket that never answers
    let rt = UdxRuntime::new().expect("runtime");
    let handle = node(&rt).await;
    let (socket, silent_server) = (bound(&rt).await, bound(&rt).await);
    let server_addr = silent_server.local_addr().await.expect("server address");
    let first_lease = handle.reuse.hold(&socket).expect("hold of a bound socket");
    let via = Via::open(&rt, &socket).await.expect("open");
    let h = handshaken(server_addr, via.stream.local_id());

    // when: the client finishes the connection over the route; the server sends no header
    let mut conn = timeout(Duration::from_secs(2), handle.finish_via(h, via))
        .await
        .expect("no connection in 2 s: the client waits for the server's header")
        .expect("finish_via");

    // then: the connection is handed out at once, and it is silent
    let read = timeout(Duration::from_millis(200), conn.stream.read()).await;
    assert!(read.is_err(), "a silent server must leave the read waiting");

    // and: the connection itself holds the socket after the first lease is gone
    drop(first_lease);
    sleep(LINGER + Duration::from_millis(700)).await;
    assert!(
        handle.reuse.is_held(&socket),
        "the socket expired while the connection lives"
    );

    // and: the hold ends with the connection
    drop(conn);
    sleep(LINGER + Duration::from_millis(700)).await;
    assert!(
        !handle.reuse.is_held(&socket),
        "the socket stays held after the connection is gone"
    );
}

#[tokio::test]
async fn client_relayed_holds_the_punch_socket_while_the_server_is_silent() {
    // given: a punch socket that the node does not hold yet, and a server that never answers
    let rt = UdxRuntime::new().expect("runtime");
    let handle = node(&rt).await;
    let (socket, silent_server) = (bound(&rt).await, bound(&rt).await);
    let server_addr = silent_server.local_addr().await.expect("server address");
    let punched = ConnectResult {
        remote_public_key: [7; 32],
        server_address: peer(server_addr),
        client_address: peer(server_addr),
        is_relayed: false,
        noise: noise(),
        local_stream_id: 0,
        remote_udx: Some(udx_info()),
        udx_socket: Some(socket.clone()),
    };

    // when: the client turns the punched path into a connection; the server sends no header
    let mut conn = timeout(
        Duration::from_secs(2),
        handle.punched_connection(&punched, None, &rt, true, &[7; 32]),
    )
    .await
    .expect("no connection in 2 s: the client waits for the server's header")
    .expect("punched_connection");

    // then: the connection is silent, and it holds the punch socket
    let read = timeout(Duration::from_millis(200), conn.stream.read()).await;
    assert!(read.is_err(), "a silent server must leave the read waiting");
    sleep(LINGER + Duration::from_millis(700)).await;
    assert!(
        handle.reuse.is_held(&socket),
        "the punch socket expired while the connection lives"
    );

    // and: the hold ends with the connection
    drop(conn);
    sleep(LINGER + Duration::from_millis(700)).await;
    assert!(
        !handle.reuse.is_held(&socket),
        "the punch socket stays held after the connection is gone"
    );
}
