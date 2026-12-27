//! The server answers a handshake without waiting for the NAT sampler; a round takes the samples.

use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};

use super::*;
use crate::holepuncher::Holepuncher;
use crate::hyperdht_messages::PEER_HOLEPUNCH;
use crate::hyperdht_messages::{
    FIREWALL_CONSISTENT, FIREWALL_UNKNOWN, HolepunchPayload, MODE_FROM_RELAY, RelayInfo,
};
use crate::messages::Ipv4Peer;
use crate::rpc::UserRequestParams;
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

    let reply = direct_round(&mut st, 1);
    assert_eq!(reply.firewall, FIREWALL_CONSISTENT);
    let addresses = reply.addresses.unwrap_or_default();
    assert!(
        !addresses.is_empty(),
        "the round carries the sampled addresses"
    );
}

/// Round `n` of a client, handed to the puzzle without the actor.
fn direct_round(st: &mut PunchState, n: u64) -> HolepunchPayload {
    let client = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: 0,
        firewall: FIREWALL_UNKNOWN,
        round: n,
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
        st,
        &msg,
        &peer("198.51.100.1", 49737),
        &peer("203.0.113.5", 6000),
        &relays,
        None,
    );
    let Round::Reply { bytes, .. } = answer else {
        panic!("expected a reply");
    };
    client.decrypt(&bytes).expect("decrypt")
}

/// A puzzle whose sampler runs against three nodes that never answer.
struct Unanswered {
    st: PunchState,
    progress: watch::Receiver<SampleProgress>,
    primary: DhtHandle,
    started: Instant,
    _holes: Vec<tokio::net::UdpSocket>,
    _rt: libudx::UdxRuntime,
}

async fn unanswered_puzzle() -> Unanswered {
    let rt = libudx::UdxRuntime::new().expect("runtime");
    let primary = loopback_dht(&rt, true).await;
    let holes = add_black_holes(&primary, 3).await;
    let pool = SocketPool::new("127.0.0.1".to_string());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut puncher = Holepuncher::new(&pool, &rt, true, false, FIREWALL_UNKNOWN, tx)
        .await
        .expect("puncher");
    let started = Instant::now();
    let progress = puncher.start_watched_sampling(&primary);
    let mut st = PunchState::new(puncher, Vec::new());
    st.sampling = Some(progress.clone());
    st.arm(SECRET);
    Unanswered {
        st,
        progress,
        primary,
        started,
        _holes: holes,
        _rt: rt,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_waits_no_longer_than_before() {
    let mut u = unanswered_puzzle().await;
    let done = within_secs(u.progress.wait_for(SampleProgress::settled)).await;
    let done = done.expect("progress").done;
    let waited = u.started.elapsed();
    assert!(!done, "the sampler still asks");
    assert!(
        waited >= Duration::from_millis(1900) && waited < Duration::from_millis(2600),
        "waited {waited:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), u.progress.changed())
            .await
            .is_err(),
        "overdue is reported once"
    );
    assert!(u.st.sampling_wait().is_none());
    assert_eq!(direct_round(&mut u.st, 0).firewall, FIREWALL_UNKNOWN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_round_carries_the_late_samples() {
    let mut u = unanswered_puzzle().await;
    within_secs(u.progress.wait_for(SampleProgress::settled))
        .await
        .expect("progress");
    assert_eq!(direct_round(&mut u.st, 0).firewall, FIREWALL_UNKNOWN);
    // Nodes that appear after the start: the retries take a fresh list. A retry can see only
    // three of the four, so three pongs are all the test can count on.
    let mut targets = Vec::new();
    for _ in 0..4 {
        let target = loopback_dht(&u._rt, false).await;
        u.primary
            .insert_node_for_test(silent_node(target.local_port().await.expect("port")));
        targets.push(target);
    }
    within_secs(u.progress.wait_for(|p| p.count >= 3))
        .await
        .expect("progress");
    let reply = direct_round(&mut u.st, 2);
    assert_eq!(reply.firewall, FIREWALL_CONSISTENT);
    assert!(!reply.addresses.unwrap_or_default().is_empty());
}

async fn within_secs<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("in time")
}

/// Round 1 of a client that shook hands through the cluster; the request goes to the server itself.
async fn round_over_the_network(
    cl: &Cluster,
    server_port: u16,
    tag: u8,
) -> (Instant, tokio::task::JoinHandle<(Instant, Option<Vec<u8>>)>) {
    let client = node(cl, true).await;
    let server_pk = key(1).public_key;
    let (mut nw, noise) = hello(&key(tag), server_pk, FIREWALL_UNKNOWN, Some(7));
    let reply = raw_handshake(&client, server_pk, &noise, &cl.addrs[0]).await;
    let payload = nw
        .recv(&reply.expect("handshake reply").noise)
        .expect("payload");
    let id = payload.holepunch.expect("a firewalled server punches").id;
    let secret = nw.finalize().expect("finalize").holepunch_secret;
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
    let sealed = SecurePayload::new(secret).encrypt(&asked).expect("encrypt");
    // The client plays the relay itself: FROM_RELAY to the server, the reply comes back to us.
    let me = client.handle.local_port().await.expect("client port");
    let msg = crate::hyperdht_messages::HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id,
        payload: sealed,
        peer_address: Some(peer("127.0.0.1", me)),
    };
    let value = crate::hyperdht_messages::encode_holepunch_msg_to_bytes(&msg).expect("encode");
    let params = UserRequestParams {
        command: PEER_HOLEPUNCH,
        target: Some(crate::crypto::hash(&server_pk)),
        value: Some(value),
        timeout_ms: Some(5000),
        retries: Some(0),
        ..UserRequestParams::default()
    };
    let sent = Instant::now();
    let task = tokio::spawn(async move {
        let got = client
            .handle
            .dht()
            .request(params, "127.0.0.1", server_port)
            .await;
        (Instant::now(), got.ok().and_then(|r| r.value))
    });
    (sent, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_round_before_the_samples_waits_outside_the_actor() {
    within(async {
        let cl = cluster(3).await;
        let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
        let _holes = add_black_holes(server.handle.dht(), 10).await;
        let port = server.handle.local_port().await.expect("server port");
        let (sent, round_task) = round_over_the_network(&cl, port, 2).await;
        // The round now waits for the sampler; a second client must not wait with it.
        let second = shake(&cl, 3).await;
        let b_done = Instant::now();
        assert!(second < Duration::from_millis(1000), "B waited {second:?}");
        let (a_done, value) = round_task.await.expect("round task");
        assert!(value.is_some(), "the round is answered");
        assert!(a_done > b_done, "the round answers after B");
        assert!(
            a_done - sent >= Duration::from_millis(800),
            "the round waited for the sampler: {:?}",
            a_done - sent
        );
    })
    .await;
}
