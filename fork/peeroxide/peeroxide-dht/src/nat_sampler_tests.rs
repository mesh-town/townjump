//! Tests for [`crate::nat_sampler`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::*;
use crate::hyperdht_messages::FIREWALL_CONSISTENT;
use crate::nat::Nat;
use crate::rpc::{DhtConfig, DhtHandle};
use crate::socket_pool::SocketPool;

async fn loopback_dht(
    runtime: &libudx::UdxRuntime,
    firewalled: bool,
) -> (
    tokio::task::JoinHandle<Result<(), crate::rpc::DhtError>>,
    DhtHandle,
) {
    let cfg = DhtConfig {
        bootstrap: vec![],
        host: "127.0.0.1".to_string(),
        ephemeral: Some(true),
        firewalled,
        ..DhtConfig::default()
    };
    crate::rpc::spawn(runtime, cfg).await.expect("spawn dht")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_receiver_stops_sampler_without_pongs() {
    let runtime = libudx::UdxRuntime::new().expect("runtime");
    let (_pt, primary) = loopback_dht(&runtime, true).await;
    // Black hole: never answers, so without the `closed()` branch the task keeps running until the ping fails (~1 s).
    let hole = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("hole");
    primary.insert_node_for_test(crate::routing_table::Node {
        id: rand::random(),
        host: "127.0.0.1".to_string(),
        port: hole.local_addr().unwrap().port(),
        token: None,
        added_tick: 0,
        seen_tick: 0,
        pinged_tick: 0,
        down_hints: 0,
    });
    let pool = SocketPool::new("127.0.0.1".to_string());
    let socket_ref = pool.acquire(&runtime).await.expect("acquire");

    let metrics = tokio::runtime::Handle::current().metrics();
    let base = metrics.num_alive_tasks();
    let rx = spawn_sampler(&primary, socket_ref.socket.clone(), 4);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        metrics.num_alive_tasks() > base,
        "sampler task must be running while the ping waits"
    );
    drop(rx);

    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while metrics.num_alive_tasks() > base && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        metrics.num_alive_tasks() <= base,
        "sampler and its pings must end within 400 ms of dropping the receiver"
    );
    drop(hole);
    let _ = primary.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarder_keeps_reply_lane_open() {
    let runtime = libudx::UdxRuntime::new().expect("runtime");
    let (_task, primary) = loopback_dht(&runtime, true).await;
    let (tx, rx) = mpsc::unbounded_channel::<libudx::Datagram>();
    let _forwarder = spawn_dht_reply_forwarder(primary.clone(), rx);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!tx.is_closed(), "forwarder must keep the reply lane open");
    let _ = primary.destroy().await;
}

/// A network of fake nodes (port = index) under paused time.
#[derive(Clone)]
struct Fake {
    start: Instant,
    pings: Arc<AtomicUsize>,
    /// Ports below this never answer.
    dead_below: u16,
    /// Ports below this fail at once: no pong, and no wait for the timeout.
    refused_below: u16,
    /// Pings sent earlier than this after the start are lost.
    lost_for: Duration,
    /// Time from a ping to its pong.
    delay: Duration,
}

impl Fake {
    fn new(dead_below: u16, lost_for: Duration) -> Self {
        Self {
            start: Instant::now(),
            pings: Arc::default(),
            dead_below,
            refused_below: 0,
            lost_for,
            delay: Duration::ZERO,
        }
    }

    fn pings(&self) -> usize {
        self.pings.load(Ordering::SeqCst)
    }

    /// Runs `sample` against `nodes` nodes with 4 wanted pongs.
    fn run(&self, nodes: u16) -> mpsc::UnboundedReceiver<Pong> {
        let (tx, rx) = mpsc::unbounded_channel();
        let fake = self.clone();
        let list = move || (0..nodes).map(|port| peer("192.0.2.1", port)).collect();
        let ping = move |node: Ipv4Peer| {
            fake.pings.fetch_add(1, Ordering::SeqCst);
            let lost = node.port < fake.dead_below || fake.start.elapsed() < fake.lost_for;
            let delay = fake.delay;
            let refused = node.port < fake.refused_below;
            async move {
                tokio::time::sleep(delay).await;
                if lost {
                    std::future::pending::<()>().await;
                }
                (!refused).then(|| (peer("198.51.100.7", 4000), node))
            }
        };
        tokio::spawn(sample(list, ping, 4, tx));
        rx
    }
}

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.to_string(),
        port,
    }
}

/// Feeds the pongs into a NAT until the channel closes.
async fn drain(mut rx: mpsc::UnboundedReceiver<Pong>) -> Nat {
    let mut nat = Nat::new(true);
    while let Some((to, from)) = rx.recv().await {
        nat.add(&to, &from);
    }
    nat
}

#[tokio::test(start_paused = true)]
async fn silent_first_nodes_are_replaced() {
    let fake = Fake::new(4, Duration::ZERO);
    let mut rx = fake.run(9);
    for _ in 0..3 {
        rx.recv().await.expect("pong");
    }
    assert!(fake.start.elapsed() < Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn lost_first_pings_are_sent_again() {
    for nodes in [3, 9] {
        let fake = Fake::new(0, Duration::from_millis(1500));
        let nat = drain(fake.run(nodes)).await;
        assert_eq!(nat.firewall, FIREWALL_CONSISTENT, "{nodes} nodes");
    }
}

#[tokio::test(start_paused = true)]
async fn enough_pongs_end_the_sampling() {
    let fake = Fake::new(0, Duration::ZERO);
    let nat = drain(fake.run(9)).await;
    assert_eq!((nat.sampled, fake.pings()), (4, 4));
    assert!(fake.start.elapsed() < HEDGE_AFTER);
}

#[tokio::test(start_paused = true)]
async fn three_pongs_end_the_sampling_without_retries() {
    let fake = Fake::new(6, Duration::ZERO);
    let nat = drain(fake.run(9)).await;
    assert_eq!((nat.sampled, fake.pings()), (3, 9));
    assert!(fake.start.elapsed() < HEDGE_AFTER + PING_TIMEOUT + Duration::from_millis(100));
}

#[tokio::test(start_paused = true)]
async fn one_failed_first_node_is_replaced() {
    let mut fake = Fake::new(0, Duration::ZERO);
    fake.refused_below = 1;
    let nat = drain(fake.run(9)).await;
    assert_eq!((nat.sampled, fake.pings()), (4, 9));
    let took = fake.start.elapsed();
    assert!(
        took >= HEDGE_AFTER && took < HEDGE_AFTER + Duration::from_millis(100),
        "took {took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn silent_network_ends_at_the_limit() {
    let fake = Fake::new(u16::MAX, Duration::ZERO);
    let nat = drain(fake.run(9)).await;
    assert_eq!(nat.sampled, 0);
    let took = fake.start.elapsed();
    assert!(
        took >= Duration::from_secs(6) && took < Duration::from_millis(6100),
        "took {took:?}"
    );

    let fake = Fake::new(u16::MAX, Duration::ZERO);
    drain(fake.run(0)).await;
    assert_eq!(fake.start.elapsed(), Duration::ZERO, "no nodes");
}

#[tokio::test(start_paused = true)]
async fn a_node_gives_one_pong() {
    let mut fake = Fake::new(0, Duration::ZERO);
    // Slower than the retry pause: each node gets two pings and answers both.
    fake.delay = Duration::from_millis(1500);
    let mut rx = fake.run(3);
    let mut pongs = 0;
    while rx.recv().await.is_some() {
        pongs += 1;
    }
    assert_eq!((pongs, fake.pings()), (3, 6));
}

#[tokio::test(start_paused = true)]
async fn only_silent_nodes_are_asked_again() {
    let fake = Fake::new(1, Duration::ZERO);
    let nat = drain(fake.run(3)).await;
    // 3 first pings, then one for the silent node at 1, 2, 3, 4 and 5 s.
    assert_eq!((nat.sampled, fake.pings()), (2, 8));

    let fake = Fake::new(0, Duration::ZERO);
    drain(fake.run(2)).await;
    assert_eq!(fake.pings(), 2, "no silent node: nothing to ask");
    assert_eq!(fake.start.elapsed(), RETRY_PAUSE);
}

#[tokio::test(start_paused = true)]
async fn dropped_receiver_stops_the_retries() {
    let fake = Fake::new(u16::MAX, Duration::ZERO);
    let rx = fake.run(9);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(rx);
    tokio::time::sleep(SAMPLING_LIMIT).await;
    assert_eq!(fake.pings(), 4);
}
