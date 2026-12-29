//! The held socket and the route after a confirmed switch (the parent's two sides and relay).

use super::super::super::Learn;
use super::*;
use crate::hyperdht::connection::ConnectResult;
use crate::hyperdht::reuse::LINGER;
use crate::hyperdht_messages::UdxInfo;
use crate::messages::Ipv4Peer;
use crate::noise_wrap::NoiseWrapResult;

const KEY_A: [u8; 32] = [0xa1; 32];
const KEY_B: [u8; 32] = [0xb2; 32];

fn learn(p: &TestPeer, key: [u8; 32]) -> Option<Learn> {
    Some(Learn {
        dht: p.handle.dht().clone(),
        reuse: p.handle.reuse.clone(),
        key,
    })
}

fn punched(s: &Side, other: &Side) -> DirectSource {
    DirectSource::Punched {
        socket: s.second.clone(),
        addr: other.second_addr,
        remote_id: other.own_id,
    }
}

/// Switches both sides; `a` learns, `b` learns only when `b_learns` (else it never reads its
/// socket, as a peer of an earlier version). Returns once `a` is direct.
async fn switched(n: &TestNet, b_learns: bool) -> (Side, Side, RelayLink, RelayLink) {
    let (mut a, mut b) = sides(n).await;
    let la = Upgrade::spawn(
        a.control.clone(),
        a.session.take().unwrap(),
        punched(&a, &b),
        learn(&n.a, KEY_B),
    );
    let lb = Upgrade::spawn(
        b.control.clone(),
        b.session.take().unwrap(),
        punched(&b, &a),
        learn(&n.b, KEY_A).filter(|_| b_learns),
    );
    let direct = tokio::time::timeout(Duration::from_secs(10), becomes_direct(la.path()));
    assert!(matches!(direct.await, Ok(true)), "a not direct in 10 s");
    (a, b, la, lb)
}

#[tokio::test]
async fn a_confirmed_switch_holds_the_socket_until_the_stream_closes() {
    let n = net().await;
    let (a, b, _la, _lb) = switched(&n, true).await;
    let reuse = &n.a.handle.reuse;
    let learned = wait_for(Duration::from_secs(5), || {
        !reuse.route_sockets(&KEY_B).is_empty()
    });
    assert!(learned.await, "no route");
    tokio::time::sleep(LINGER + Duration::from_millis(700)).await;
    assert!(reuse.is_held(&a.second), "released while the stream lives");
    a.stream.destroy().await.expect("destroy a");
    tokio::time::sleep(LINGER + Duration::from_millis(700)).await;
    assert!(!reuse.is_held(&a.second), "held after the stream closed");
    assert!(reuse.route_sockets(&KEY_B).is_empty());
    b.stream.destroy().await.expect("destroy b");
}

#[tokio::test]
async fn a_stream_that_stays_on_the_relay_holds_nothing() {
    let n = net().await;
    let (_rt, stream, Side2(socket)) = lone().await;
    let (session, _closed) = RelaySession::probe();
    let direct = DirectSource::Punched {
        socket,
        addr: "127.0.0.1:0".parse().unwrap(),
        remote_id: 100,
    };
    let _link = Upgrade::spawn(stream.control(), session, direct, learn(&n.a, KEY_B));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(n.a.handle.reuse.held_count(), 0);
    assert!(n.a.handle.reuse.route_sockets(&KEY_B).is_empty());
    stream.destroy().await.expect("destroy");
}

#[tokio::test]
async fn the_socket_is_held_before_the_path_turns_direct() {
    let n = net().await;
    let (a, b, _la, _lb) = switched(&n, true).await;
    // No await since the path was seen direct.
    assert!(n.a.handle.reuse.is_held(&a.second));
    a.stream.destroy().await.expect("destroy a");
    b.stream.destroy().await.expect("destroy b");
}

#[tokio::test]
async fn a_closed_stream_ends_the_search_for_a_route() {
    let n = net().await;
    let (a, b, _la, _lb) = switched(&n, false).await;
    assert!(n.a.handle.reuse.is_held(&a.second));
    a.stream.destroy().await.expect("destroy a");
    // The ping alone takes 4 s; the linger starts at the close, not after the ping.
    tokio::time::sleep(LINGER + Duration::from_millis(500)).await;
    assert!(
        !n.a.handle.reuse.is_held(&a.second),
        "the search held the socket"
    );
    b.stream.destroy().await.expect("destroy b");
}

#[tokio::test]
async fn the_node_socket_is_not_held_after_a_punch_without_a_socket() {
    let n = net().await;
    let (mut a, mut b) = sides(&n).await;
    let result = ConnectResult {
        remote_public_key: KEY_B,
        server_address: Ipv4Peer {
            host: "127.0.0.1".into(),
            port: b.second_addr.port(),
        },
        client_address: Ipv4Peer {
            host: "127.0.0.1".into(),
            port: a.second_addr.port(),
        },
        is_relayed: false,
        noise: NoiseWrapResult {
            is_initiator: true,
            remote_public_key: KEY_B,
            holepunch_secret: [0; 32],
            handshake_hash: [0; 64],
            tx: [0; 32],
            rx: [0; 32],
        },
        local_stream_id: a.own_id,
        remote_udx: Some(UdxInfo {
            version: 1,
            reusable_socket: true,
            id: u64::from(b.own_id),
            seq: 0,
        }),
        udx_socket: None,
    };
    let socket = a.second.clone();
    let punch = AbortOnDrop(tokio::spawn(async move { Ok((result, socket)) }));
    let session = a.session.take().unwrap();
    let la = Upgrade::spawn_after_punch(a.control.clone(), session, punch, learn(&n.a, KEY_B));
    let session = b.session.take().unwrap();
    let _lb = Upgrade::spawn(b.control.clone(), session, punched(&b, &a), None);
    let direct = tokio::time::timeout(Duration::from_secs(10), becomes_direct(la.path()));
    assert!(matches!(direct.await, Ok(true)), "a not direct in 10 s");
    assert_eq!(n.a.handle.reuse.held_count(), 0);
    assert!(n.a.handle.reuse.route_sockets(&KEY_B).is_empty());
    a.stream.destroy().await.expect("destroy a");
    b.stream.destroy().await.expect("destroy b");
}
