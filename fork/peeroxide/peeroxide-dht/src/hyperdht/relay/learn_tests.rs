//! `Learn::route` against a peer socket that answers, stays silent, or misses the first request.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use libudx::UdxRuntime;

use super::super::test_support::{TestNet, net};
use super::*;

const KEY: [u8; 32] = [7; 32];

/// A socket that counts its datagrams and hands those with an index in `answered` to node `b`.
async fn peer(n: &TestNet, answered: Range<usize>) -> (SocketAddr, Arc<AtomicUsize>) {
    let socket = bound(&n.b.rt).await;
    let addr = socket.local_addr().await.expect("address");
    let mut rx = socket.recv_start().expect("recv");
    let seen = Arc::new(AtomicUsize::new(0));
    let (count, dht) = (seen.clone(), n.b.handle.dht().clone());
    tokio::spawn(async move {
        while let Some(dg) = rx.recv().await {
            if answered.contains(&count.fetch_add(1, Ordering::SeqCst)) {
                dht.forward_inbound_via(dg.addr, dg.data, socket.clone());
            }
        }
    });
    (addr, seen)
}

async fn bound(rt: &UdxRuntime) -> UdxSocket {
    let socket = rt.create_socket().await.expect("socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    socket
}

fn learn(n: &TestNet) -> Learn {
    Learn {
        dht: n.a.handle.dht().clone(),
        reuse: n.a.handle.reuse.clone(),
        key: KEY,
    }
}

fn routed(n: &TestNet) -> bool {
    !n.a.handle.reuse.route_sockets(&KEY).is_empty()
}

/// Runs `route` from node `a` to a peer that answers the requests in `answered`: whether a
/// route was there at any time, whether it is there at the end, and how many datagrams the
/// peer got.
async fn search(answered: Range<usize>) -> (bool, bool, usize) {
    let n = net().await;
    let (addr, seen) = peer(&n, answered).await;
    let socket = bound(&n.a.rt).await;
    let learn = learn(&n);
    let _lease = learn.hold(&socket).expect("hold");
    let search = learn.route(socket, addr);
    tokio::pin!(search);
    let mut was_routed = false;
    let done = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            tokio::select! {
                _ = &mut search => break,
                _ = tokio::time::sleep(Duration::from_millis(50)) => was_routed |= routed(&n),
            }
        }
    });
    done.await.expect("the search ends");
    (was_routed, routed(&n), seen.load(Ordering::SeqCst))
}

#[tokio::test]
async fn a_peer_that_answers_gives_a_route() {
    // The route stays after the second question.
    assert_eq!(search(0..usize::MAX).await, (true, true, 2));
}

#[tokio::test]
async fn a_peer_that_answers_once_loses_the_route() {
    assert_eq!(search(0..1).await, (true, false, 5));
}

#[tokio::test]
async fn a_silent_peer_gives_no_route() {
    let (was_routed, routed, packets) = search(0..0).await;
    assert!(!was_routed && !routed);
    assert!((1..=4).contains(&packets), "{packets} packets");
}

#[tokio::test]
async fn a_late_answer_still_gives_a_route() {
    assert!(search(1..usize::MAX).await.1);
}

#[tokio::test]
async fn an_ipv6_address_gets_no_route() {
    let n = net().await;
    let socket = bound(&n.a.rt).await;
    let search = learn(&n).route(socket, "[::1]:9".parse().unwrap());
    let done = tokio::time::timeout(Duration::from_millis(500), search);
    done.await.expect("returns at once");
    assert!(!routed(&n));
}
