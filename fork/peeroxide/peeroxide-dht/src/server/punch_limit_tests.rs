//! The limit on random punches in the PEER_HOLEPUNCH round, with a caller at a documentation
//! address. A test that lets a punch run takes `punching_server`: its socket is CONSISTENT and
//! counts as random, so the punch uses one socket only. The other tests take `random_server`,
//! whose punch task never runs.

use std::time::Duration;

use super::*;
use crate::holepuncher::RandomPunches;
use crate::hyperdht_messages::{
    ERROR_TRY_LATER, FIREWALL_CONSISTENT, FIREWALL_RANDOM, MODE_FROM_RELAY,
};

const SECRET: [u8; 32] = [7; 32];

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

/// A puzzle of `node` with NAT samples at these ports of one host.
async fn server(node: &RandomPunches, ports: [u16; 3]) -> PunchState {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut puzzle = Holepuncher::new(&pool, &rt, true, false, FIREWALL_RANDOM, tx)
        .await
        .expect("puzzle");
    puzzle.count_random_punches(node);
    for (from, port) in (1u16..).zip(ports) {
        puzzle
            .nat
            .add(&peer("192.0.2.7", port), &peer("198.51.100.1", from));
    }
    let addresses = puzzle.punch_addresses();
    let mut st = PunchState::new(puzzle, addresses);
    st.arm(SECRET);
    st
}

async fn random_server(node: &RandomPunches) -> PunchState {
    server(node, [7000, 7001, 7002]).await
}

async fn consistent_server(node: &RandomPunches) -> PunchState {
    server(node, [7000; 3]).await
}

async fn punching_server(node: &RandomPunches) -> PunchState {
    node.assume_random_nat();
    consistent_server(node).await
}

/// A `punching_server` for the handshake of the client `key`.
async fn server_for(node: &RandomPunches, key: u8) -> PunchState {
    let mut st = punching_server(node).await;
    st.punch_for([key; 32]);
    st
}

/// `count` places of `node`, held by punchers that run no punch. A test that leaves one place to
/// its own calls takes two.
async fn taken_places(node: &RandomPunches, count: usize) -> Vec<Holepuncher> {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let mut taken = Vec::new();
    for _ in 0..count {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut p = Holepuncher::new(&pool, &rt, true, false, FIREWALL_RANDOM, tx)
            .await
            .expect("puncher");
        p.count_random_punches(node);
        p.nat.firewall = FIREWALL_RANDOM;
        assert!(p.reserve_random_place(false));
        taken.push(p);
    }
    taken
}

fn ask(
    st: &mut PunchState,
    firewall: u64,
    number: u64,
    punching: bool,
    token: Option<[u8; 32]>,
) -> Round {
    let client = SecurePayload::new(SECRET);
    let caller = peer("203.0.113.5", 6000);
    let asked = HolepunchPayload {
        error: ERROR_NONE,
        firewall,
        round: number,
        connected: false,
        punching,
        addresses: Some(vec![caller.clone()]),
        remote_address: None,
        token: Some([9; 32]),
        remote_token: token,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id: 0,
        payload: client.encrypt(&asked).expect("encrypt"),
        peer_address: Some(caller.clone()),
    };
    let relay = peer("198.51.100.1", 49737);
    let relays = [RelayInfo {
        relay_address: relay.clone(),
        peer_address: caller.clone(),
    }];
    round(st, &msg, &relay, &caller, &relays, None)
}

fn open(bytes: &[u8]) -> HolepunchPayload {
    SecurePayload::new(SECRET).decrypt(bytes).expect("decrypt")
}

/// A probe round, then the punching round with the echoed token.
fn punch_from(st: &mut PunchState, firewall: u64) -> Round {
    let Round::Reply { bytes, .. } = ask(st, firewall, 0, false, None) else {
        panic!("expected a probe reply");
    };
    ask(st, firewall, 1, true, open(&bytes).token)
}

fn punch(st: &mut PunchState) -> Round {
    punch_from(st, FIREWALL_CONSISTENT)
}

fn answer(round: Round) -> HolepunchPayload {
    match round {
        Round::Reply { bytes, .. } | Round::Abort(bytes) => open(&bytes),
        Round::Silent => panic!("expected an answer"),
    }
}

fn refusal(round: Round) -> u64 {
    answer(round).error
}

/// Lets the task of a started puzzle run.
async fn run_puzzle() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test(start_paused = true)]
async fn second_random_punch_is_told_to_try_later() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = random_server(&node).await;
    let mut second = random_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    assert_eq!(refusal(punch(&mut second)), ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn random_server_tells_a_consistent_caller_to_try_later() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = random_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);

    let mut second = random_server(&node).await;
    let reply = punch_from(&mut second, FIREWALL_CONSISTENT);
    assert_eq!(refusal(reply), ERROR_TRY_LATER);
    assert!(second.puncher.is_some() && second.stop.is_none());
}

#[tokio::test(start_paused = true)]
async fn consistent_server_does_not_limit_random_callers() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = random_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);

    let mut second = consistent_server(&node).await;
    let round = punch_from(&mut second, FIREWALL_RANDOM);
    assert!(matches!(round, Round::Reply { punching: true, .. }));
    assert_eq!(refusal(round), ERROR_NONE);
}

#[tokio::test(start_paused = true)]
async fn next_random_punch_is_allowed_at_once_after_the_first_ends() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    // The punch ends by itself after 35 s.
    tokio::time::sleep(Duration::from_secs(36)).await;
    let mut next = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut next)), ERROR_NONE);
}

#[tokio::test(start_paused = true)]
async fn place_is_free_after_a_stop() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    run_puzzle().await;
    let mut early = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut early)), ERROR_TRY_LATER);
    first.destroy();
    run_puzzle().await;
    let mut next = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut next)), ERROR_NONE);
}

/// `true`: the task of the started puzzle is over.
fn stopped(st: &PunchState) -> bool {
    st.stop.as_ref().expect("a started puzzle").is_closed()
}

#[tokio::test(start_paused = true)]
async fn a_new_call_of_the_same_client_takes_the_place() {
    let node = RandomPunches::default();
    let mut old = server_for(&node, 1).await;
    assert_eq!(refusal(punch(&mut old)), ERROR_NONE);
    run_puzzle().await;
    assert!(!stopped(&old), "the old punch runs");

    let mut new = server_for(&node, 1).await;
    assert_eq!(refusal(punch(&mut new)), ERROR_NONE);
    run_puzzle().await;
    assert!(stopped(&old) && !stopped(&new));
}

#[tokio::test(start_paused = true)]
async fn a_punch_replaced_before_it_starts_ends_at_once() {
    let node = RandomPunches::default();
    let mut old = server_for(&node, 1).await;
    let mut new = server_for(&node, 1).await;
    // No await between the rounds: the task of the old punch did not run yet.
    assert_eq!(refusal(punch(&mut old)), ERROR_NONE);
    assert_eq!(refusal(punch(&mut new)), ERROR_NONE);
    run_puzzle().await;
    assert!(stopped(&old) && !stopped(&new));
}

#[tokio::test(start_paused = true)]
async fn another_client_is_told_to_try_later() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = server_for(&node, 1).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    run_puzzle().await;

    let mut other = server_for(&node, 2).await;
    assert_eq!(refusal(punch(&mut other)), ERROR_TRY_LATER);
    run_puzzle().await;
    assert!(!stopped(&first), "the first punch runs");
}

#[tokio::test(start_paused = true)]
async fn the_replaced_punch_does_not_free_the_new_place() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut old = server_for(&node, 1).await;
    assert_eq!(refusal(punch(&mut old)), ERROR_NONE);
    run_puzzle().await;
    let mut new = server_for(&node, 1).await;
    assert_eq!(refusal(punch(&mut new)), ERROR_NONE);
    run_puzzle().await;
    assert!(stopped(&old));

    // Its last round again: the old handshake does not take the place back.
    assert_eq!(refusal(punch(&mut old)), ERROR_NONE);
    let mut other = server_for(&node, 2).await;
    assert_eq!(refusal(punch(&mut other)), ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn consistent_pair_ignores_the_limit() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = random_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);
    let mut second = consistent_server(&node).await;
    let reply = punch_from(&mut second, FIREWALL_CONSISTENT);
    assert!(matches!(reply, Round::Reply { punching: true, .. }));
}

#[tokio::test(start_paused = true)]
async fn refused_round_opens_no_sockets() {
    let node = RandomPunches::default();
    let _others = taken_places(&node, 2).await;
    let mut first = random_server(&node).await;
    assert_eq!(refusal(punch(&mut first)), ERROR_NONE);

    let mut alone = random_server(&node).await;
    let round = punch(&mut alone);
    assert!(matches!(round, Round::Abort(_)));
    let reply = answer(round);
    assert_eq!((reply.punching, reply.addresses), (false, None));

    let mut relayed = random_server(&node).await;
    relayed.relayed = true;
    let round = punch(&mut relayed);
    assert!(matches!(
        round,
        Round::Reply {
            punching: false,
            ..
        }
    ));
    let reply = answer(round);
    assert_eq!((reply.error, reply.punching), (ERROR_TRY_LATER, false));
    assert!(reply.addresses.is_some());

    // The puzzle did not start: it is still here, and it can punch later.
    for refused in [alone, relayed] {
        assert!(refused.puncher.is_some() && refused.stop.is_none());
    }
}

#[path = "punch_limit_places_tests.rs"]
mod places;

#[path = "punch_limit_repeat_tests.rs"]
mod repeat;

#[cfg(unix)]
#[path = "punch_limit_server_tests.rs"]
mod running_server;
