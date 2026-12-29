//! Which punches of one client run side by side, how long a node remembers a relay and a direct
//! path, and a node on the beat.

use std::net::SocketAddr;

use super::*;
use crate::noise_wrap::NoiseWrapResult;
use crate::server::conn::{self, Pending};

const CLIENT: [u8; 32] = [1; 32];

/// A handshake of the client `key` with a relay, on a node whose NAT counts as random.
async fn random_relayed(node: &RandomPunches, key: u8) -> PunchState {
    let mut st = server_for(node, key).await;
    st.relayed = true;
    st
}

/// A handshake of the client `key` with a relay, on a node with a consistent NAT.
async fn consistent_relayed(node: &RandomPunches, key: u8) -> PunchState {
    let mut st = consistent_server(node).await;
    st.punch_for([key; 32]);
    st.relayed = true;
    st
}

/// The punching round of a client with a random NAT.
fn call(st: &mut PunchState) -> u64 {
    refusal(punch_from(st, FIREWALL_RANDOM))
}

/// A handshake that asked for its punch, with the answer.
async fn called(mut st: PunchState) -> (PunchState, u64) {
    let error = call(&mut st);
    run_puzzle().await;
    (st, error)
}

async fn sleep_secs(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// `consistent_relayed` for the client 1, with no relay in this handshake.
async fn consistent_direct(node: &RandomPunches) -> PunchState {
    let mut st = consistent_relayed(node, 1).await;
    st.relayed = false;
    st
}

#[tokio::test(start_paused = true)]
async fn a_consistent_node_serves_many_random_callers() {
    let node = RandomPunches::default();
    let mut running = Vec::new();
    for key in 1..=4 {
        let (st, error) = called(consistent_relayed(&node, key).await).await;
        assert_eq!(error, ERROR_NONE);
        running.push(st);
    }
    assert!(running.iter().all(|st| !stopped(st)));
}

#[tokio::test(start_paused = true)]
async fn a_new_call_of_a_client_with_a_relay_replaces_its_old_punch() {
    let node = RandomPunches::default();
    let (old, _) = called(consistent_relayed(&node, 1).await).await;
    let (new, error) = called(consistent_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(stopped(&old) && !stopped(&new));
}

#[tokio::test(start_paused = true)]
async fn a_call_without_a_relay_replaces_the_punch_of_a_client_that_has_one() {
    let node = RandomPunches::default();
    let first = consistent_direct(&node).await;
    first.relay_ended(true);
    let (old, _) = called(first).await;
    let (new, error) = called(consistent_direct(&node).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(stopped(&old) && !stopped(&new));
}

#[tokio::test(start_paused = true)]
async fn parallel_calls_without_a_relay_all_punch() {
    let node = RandomPunches::default();
    let (first, one) = called(consistent_direct(&node).await).await;
    let (second, two) = called(consistent_direct(&node).await).await;
    assert_eq!((one, two), (ERROR_NONE, ERROR_NONE));
    assert!(!stopped(&first) && !stopped(&second));
}

#[tokio::test(start_paused = true)]
async fn a_call_with_a_relay_stops_the_older_calls_without_one() {
    let node = RandomPunches::default();
    let (first, _) = called(consistent_direct(&node).await).await;
    let (second, _) = called(consistent_direct(&node).await).await;
    let (third, error) = called(consistent_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(stopped(&first) && stopped(&second) && !stopped(&third));
}

#[tokio::test(start_paused = true)]
async fn parallel_calls_on_a_proven_path_all_punch() {
    let node = RandomPunches::default();
    let (first, _) = called(consistent_relayed(&node, 1).await).await;
    first.path_is_direct();
    let (second, error) = called(consistent_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(!stopped(&first) && !stopped(&second));

    let node = RandomPunches::default();
    let (first, _) = called(random_relayed(&node, 1).await).await;
    first.path_is_direct();
    let (second, error) = called(random_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(stopped(&first) && !stopped(&second));
}

#[tokio::test(start_paused = true)]
async fn a_failed_relay_ends_the_mark() {
    let node = RandomPunches::default();
    let first = consistent_relayed(&node, 1).await;
    first.relay_ended(true);
    first.relay_ended(false);
    let (first, _) = called(first).await;
    // The handshake names a relay, but the last pair failed: the client has none.
    let (second, error) = called(consistent_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(!stopped(&first) && !stopped(&second));
    let mut idle = on_the_beat(consistent_relayed(&node, 1).await);
    assert_eq!(call(&mut idle), ERROR_NONE);
    let mut unnamed = on_the_beat(consistent_direct(&node).await);
    assert_eq!(call(&mut unnamed), ERROR_NONE);
}

#[tokio::test(start_paused = true)]
async fn the_relay_mark_ends_after_ten_minutes() {
    let node = RandomPunches::default();
    consistent_relayed(&node, 1).await.relay_ended(true);
    sleep_secs(599).await;
    let (old, _) = called(consistent_direct(&node).await).await;
    let (marked, _) = called(consistent_direct(&node).await).await;
    assert!(stopped(&old) && !stopped(&marked));
    sleep_secs(1).await;
    let (later, _) = called(consistent_direct(&node).await).await;
    assert!(!stopped(&marked) && !stopped(&later));

    consistent_relayed(&node, 1).await.relay_ended(false);
    sleep_secs(600).await;
    let mut named = on_the_beat(consistent_relayed(&node, 1).await);
    assert_eq!(call(&mut named), ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn a_node_on_the_beat_trusts_an_old_pair_for_a_minute() {
    let node = RandomPunches::default();
    consistent_relayed(&node, 1).await.relay_ended(true);
    sleep_secs(59).await;
    let mut soon = on_the_beat(consistent_direct(&node).await);
    assert_eq!(call(&mut soon), ERROR_TRY_LATER);
    sleep_secs(2).await;
    let mut late = on_the_beat(consistent_direct(&node).await);
    assert_eq!(call(&mut late), ERROR_NONE);
    let mut named = on_the_beat(consistent_relayed(&node, 1).await);
    assert_eq!(call(&mut named), ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn a_consistent_pair_is_not_replaced() {
    let node = RandomPunches::default();
    let mut first = consistent_relayed(&node, 1).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    run_puzzle().await;
    let mut second = consistent_relayed(&node, 1).await;
    assert_eq!(refusal(punch(&mut second)), ERROR_NONE);
    run_puzzle().await;
    assert!(!stopped(&first) && !stopped(&second));
}

#[tokio::test(start_paused = true)]
async fn another_client_is_not_replaced() {
    let node = RandomPunches::default();
    let (first, _) = called(random_relayed(&node, 1).await).await;
    let (_other, error) = called(random_relayed(&node, 2).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(!stopped(&first));
}

#[tokio::test(start_paused = true)]
async fn consistent_places_do_not_fill_the_limit() {
    let node = RandomPunches::default();
    let mut running = Vec::new();
    for key in 1..=3 {
        running.push(called(consistent_relayed(&node, key).await).await.0);
    }
    let own_random = taken_places(&node, 3).await;
    assert_eq!(own_random.len(), 3);
    // And the full limit does not stop one more punch from a consistent NAT.
    let fourth = called(consistent_relayed(&node, 4).await).await;
    assert_eq!(fourth.1, ERROR_NONE);
}

/// A node with a proof for `CLIENT`, one second old, and a punch that started after it.
async fn punch_after_a_proof(node: &RandomPunches) -> PunchState {
    let st = random_relayed(node, 1).await;
    st.path_is_direct();
    sleep_secs(1).await;
    let (st, error) = called(st).await;
    assert_eq!(error, ERROR_NONE);
    st
}

/// The time of a replaced connection runs out later. Its punch did not run out.
#[tokio::test(start_paused = true)]
async fn a_replaced_punch_keeps_the_proof() {
    let node = RandomPunches::default();
    let old = punch_after_a_proof(&node).await;
    let (new, error) = called(random_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    assert!(stopped(&old));
    old.expired();
    assert!(node.has_direct_path(&CLIENT));
    new.expired();
    assert!(!node.has_direct_path(&CLIENT));
}

#[tokio::test(start_paused = true)]
async fn the_proof_ends_after_ten_minutes() {
    let node = RandomPunches::default();
    let st = random_relayed(&node, 1).await;
    st.path_is_direct();
    sleep_secs(599).await;
    assert!(node.has_direct_path(&CLIENT));
    sleep_secs(1).await;
    assert!(!node.has_direct_path(&CLIENT));
}

/// A handshake with a punch already waiting for the direct path, as `conn::finish` gets it.
async fn pending(punch: PunchState, rt: &UdxRuntime) -> Pending {
    let socket = rt.create_socket().await.expect("socket");
    let loopback: SocketAddr = "127.0.0.1:0".parse().expect("address");
    socket.bind(loopback).await.expect("bind");
    let id = crate::hyperdht::alloc_stream_id();
    Pending {
        stream: rt.create_stream(id).await.expect("stream"),
        socket,
        noise: NoiseWrapResult {
            is_initiator: false,
            remote_public_key: CLIENT,
            holepunch_secret: SECRET,
            handshake_hash: [0; 64],
            tx: [0; 32],
            rx: [0; 32],
        },
        remote_udx_id: 1,
        punch: Some(punch),
        punch_socket: true,
        keep: None,
        relay: None,
        limits: Default::default(),
    }
}

#[tokio::test(start_paused = true)]
async fn an_arrival_marks_the_path_as_direct() {
    let node = RandomPunches::default();
    let rt = UdxRuntime::new().expect("runtime");
    let p = pending(consistent_relayed(&node, 1).await, &rt).await;
    let (tx, _rx) = mpsc::channel(1);
    conn::finish(p, "127.0.0.1:9".parse().expect("address"), tx).await;
    assert!(node.has_direct_path(&CLIENT));
}

fn on_the_beat(mut st: PunchState) -> PunchState {
    st.on_beat = true;
    st
}

#[tokio::test(start_paused = true)]
async fn a_node_on_the_beat_refuses_a_random_punch_with_a_relay() {
    let node = RandomPunches::default();
    // A consistent node with a random client.
    let mut st = on_the_beat(consistent_relayed(&node, 1).await);
    assert_eq!(call(&mut st), ERROR_TRY_LATER);
    assert!(st.puncher.is_some() && st.stop.is_none());
    st.path_is_direct();
    assert_eq!(call(&mut st), ERROR_TRY_LATER);
    // The relay paired the client before: this handshake needs no relay.
    st.relay_ended(true);
    st.relayed = false;
    assert_eq!(
        answer(punch_from(&mut st, FIREWALL_RANDOM)).error,
        ERROR_TRY_LATER
    );
    // A random node with a consistent client.
    let mut own = on_the_beat(random_relayed(&node, 2).await);
    assert_eq!(refusal(punch(&mut own)), ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn a_node_on_the_beat_serves_a_client_without_a_relay() {
    let node = RandomPunches::default();
    let mut st = on_the_beat(consistent_relayed(&node, 1).await);
    st.relayed = false;
    assert_eq!(call(&mut st), ERROR_NONE);
}

#[tokio::test(start_paused = true)]
async fn a_node_on_the_beat_serves_a_consistent_pair() {
    let node = RandomPunches::default();
    let mut st = on_the_beat(consistent_relayed(&node, 1).await);
    assert_eq!(refusal(punch(&mut st)), ERROR_NONE);
    assert!(st.stop.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_running_puzzle_on_the_beat_answers_as_before() {
    let node = RandomPunches::default();
    let (st, error) = called(consistent_relayed(&node, 1).await).await;
    assert_eq!(error, ERROR_NONE);
    let mut st = on_the_beat(st);
    assert_eq!(call(&mut st), ERROR_NONE);
}
