//! `Learn::route` against a peer socket that answers, stays silent, or misses the first request.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::super::test_support::{TestNet, net};
use super::*;

const KEY: [u8; 32] = [7; 32];

/// A socket that counts its datagrams, ignores the first `ignored` and hands the rest to node `b`.
async fn peer(n: &TestNet, ignored: usize) -> (SocketAddr, Arc<AtomicUsize>) {
    let socket = n.b.rt.create_socket().await.expect("socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    let addr = socket.local_addr().await.expect("address");
    let mut rx = socket.recv_start().expect("recv");
    let seen = Arc::new(AtomicUsize::new(0));
    let (count, dht) = (seen.clone(), n.b.handle.dht().clone());
    tokio::spawn(async move {
        while let Some(dg) = rx.recv().await {
            if count.fetch_add(1, Ordering::SeqCst) >= ignored {
                dht.forward_inbound_via(dg.addr, dg.data, socket.clone());
            }
        }
    });
    (addr, seen)
}

/// Runs `route` from node `a` to a peer that ignores `ignored` requests; whether a route is
/// there, and how many datagrams the peer got.
async fn search(ignored: usize) -> (bool, usize) {
    let n = net().await;
    let (addr, seen) = peer(&n, ignored).await;
    let socket = n.a.rt.create_socket().await.expect("socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    let learn = Learn {
        dht: n.a.handle.dht().clone(),
        reuse: n.a.handle.reuse.clone(),
        key: KEY,
    };
    let _lease = learn.hold(&socket).expect("hold");
    let done = tokio::time::timeout(Duration::from_secs(8), learn.route(socket, addr));
    done.await.expect("the search ends");
    let routed = !n.a.handle.reuse.route_sockets(&KEY).is_empty();
    (routed, seen.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_peer_that_answers_gives_a_route() {
    assert!(search(0).await.0);
}

#[tokio::test]
async fn a_silent_peer_gives_no_route() {
    let (routed, packets) = search(usize::MAX).await;
    assert!(!routed);
    assert!((1..=4).contains(&packets), "{packets} packets");
}

#[tokio::test]
async fn a_late_answer_still_gives_a_route() {
    assert!(search(1).await.0);
}
