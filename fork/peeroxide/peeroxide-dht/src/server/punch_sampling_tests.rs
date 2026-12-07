//! The server answers a handshake without waiting for the NAT sampler; a round takes the samples.

use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::*;
use crate::holepuncher::Holepuncher;
use crate::hyperdht_messages::{FIREWALL_UNKNOWN, HolepunchPayload, MODE_FROM_RELAY, RelayInfo};
use crate::messages::Ipv4Peer;
use crate::rpc::{DhtConfig, DhtHandle};
use crate::secure_payload::SecurePayload;
use crate::server::ServerOpts;
use crate::server::punch::{Round, round};
use crate::server::test_net::{Cluster, cluster, hello, key, node, raw_handshake, serve, within};
use crate::socket_pool::SocketPool;

const SECRET: [u8; 32] = [7; 32];

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

fn silent_node(port: u16) -> crate::routing_table::Node {
    crate::routing_table::Node {
        id: rand::random(),
        host: "127.0.0.1".to_string(),
        port,
        token: None,
        added_tick: 0,
        seen_tick: 0,
        pinged_tick: 0,
        down_hints: 0,
    }
}

/// Adds routing-table entries whose pings nobody answers, so the sampler runs for its full 2 s.
async fn add_black_holes(dht: &DhtHandle, n: usize) -> Vec<tokio::net::UdpSocket> {
    let mut holes = Vec::new();
    for _ in 0..n {
        let hole = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("hole");
        dht.insert_node_for_test(silent_node(hole.local_addr().unwrap().port()));
        holes.push(hole);
    }
    holes
}

async fn shake(cl: &Cluster, tag: u8) -> Duration {
    let client = node(cl, true).await;
    let server_pk = key(1).public_key;
    let (_nw, noise) = hello(&key(tag), server_pk, FIREWALL_UNKNOWN, Some(7));
    let start = Instant::now();
    let reply = raw_handshake(&client, server_pk, &noise, &cl.addrs[0]).await;
    assert!(reply.is_some(), "the server answers handshake {tag}");
    start.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handshake_reply_does_not_wait_for_the_nat_sampler() {
    within(async {
        let cl = cluster(3).await;
        let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
        let _holes = add_black_holes(server.handle.dht(), 10).await;
        let took = shake(&cl, 2).await;
        assert!(took < Duration::from_millis(1000), "reply took {took:?}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_handshake_is_answered_while_the_first_samples() {
    within(async {
        let cl = cluster(3).await;
        let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
        let _holes = add_black_holes(server.handle.dht(), 10).await;
        let first = shake(&cl, 2).await;
        let second = shake(&cl, 3).await;
        let limit = Duration::from_millis(1000);
        assert!(
            first < limit && second < limit,
            "took {first:?}, {second:?}"
        );
    })
    .await;
}

async fn loopback_dht(rt: &libudx::UdxRuntime, firewalled: bool) -> DhtHandle {
    let cfg = DhtConfig {
        bootstrap: vec![],
        host: "127.0.0.1".to_string(),
        ephemeral: Some(true),
        firewalled,
        ..DhtConfig::default()
    };
    crate::rpc::spawn(rt, cfg).await.expect("spawn dht").1
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_round_still_sees_the_sampled_addresses() {
    let rt = libudx::UdxRuntime::new().expect("runtime");
    let primary = loopback_dht(&rt, true).await;
    let mut targets = Vec::new();
    for _ in 0..4 {
        let target = loopback_dht(&rt, false).await;
        primary.insert_node_for_test(silent_node(target.local_port().await.expect("port")));
        targets.push(target);
    }
    let pool = SocketPool::new("127.0.0.1".to_string());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut puncher = Holepuncher::new(&pool, &rt, true, false, FIREWALL_UNKNOWN, tx)
        .await
        .expect("puncher");
    let mut progress = puncher.start_watched_sampling(&primary);
    let mut st = PunchState::new(puncher, Vec::new());
    st.sampling = Some(progress.clone());
    st.arm(SECRET);
    assert!(
        st.sampling_wait().is_some(),
        "a round arriving now would wait"
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        progress.wait_for(SampleProgress::settled),
    )
    .await
    .expect("sampler settles")
    .expect("progress");
    assert!(
        st.sampling_wait().is_none(),
        "a settled sampler is not waited for"
    );

    let client = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: 0,
        firewall: FIREWALL_UNKNOWN,
        round: 1,
        connected: false,
        punching: false,
        addresses: None,
        remote_address: None,
        token: Some([9; 32]),
        remote_token: None,
    };
    let msg = crate::hyperdht_messages::HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id: 0,
        payload: client.encrypt(&asked).expect("encrypt"),
        peer_address: Some(peer("203.0.113.5", 6000)),
    };
    let relays: Vec<RelayInfo> = Vec::new();
    let answer = round(
        &mut st,
        &msg,
        &peer("198.51.100.1", 49737),
        &peer("203.0.113.5", 6000),
        &relays,
        FIREWALL_UNKNOWN,
        None,
    );
    let Round::Reply { bytes, .. } = answer else {
        panic!("expected a reply");
    };
    let reply = client.decrypt(&bytes).expect("decrypt");
    let addresses = reply.addresses.unwrap_or_default();
    assert!(
        !addresses.is_empty(),
        "the round carries the sampled addresses"
    );
}
