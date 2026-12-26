//! A RANDOM puzzle socket and a CONSISTENT caller, on loopback: the server opens its birthday
//! sockets and the caller probes random ports. No NAT is in between.

use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

use super::*;
use crate::hyperdht_messages::{FIREWALL_CONSISTENT, FIREWALL_RANDOM, MODE_FROM_RELAY};

const SECRET: [u8; 32] = [7; 32];

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

/// The two sides before the first round. `host` is the public host of the server.
struct Pair {
    server: PunchState,
    caller: Holepuncher,
    events: UnboundedReceiver<HolepunchEvent>,
    caller_address: Ipv4Peer,
    host: &'static str,
    pool: SocketPool,
    rt: UdxRuntime,
}

async fn pair(host: &'static str) -> Pair {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut puzzle = Holepuncher::new(&pool, &rt, true, false, FIREWALL_CONSISTENT, tx)
        .await
        .expect("puzzle");
    for (from, port) in (1u16..).zip([7000, 7001, 7002]) {
        let from = peer("198.51.100.1", from);
        puzzle.nat.add(&peer(host, port), &from);
    }
    let addresses = puzzle.punch_addresses();
    let mut server = PunchState::new(puzzle, addresses);
    server.arm(SECRET);

    let (tx, events) = mpsc::unbounded_channel();
    let mut caller = Holepuncher::new(&pool, &rt, true, true, FIREWALL_CONSISTENT, tx)
        .await
        .expect("caller");
    caller.nat.firewall = FIREWALL_CONSISTENT;
    let primary = caller.primary_socket().expect("primary").socket.clone();
    let port = primary.local_addr().await.expect("addr").port();
    Pair {
        server,
        caller,
        events,
        caller_address: peer("127.0.0.1", port),
        host,
        pool,
        rt,
    }
}

/// One round through the relay; the caller takes the reply in, as `connect` does.
fn exchange(
    p: &mut Pair,
    number: u64,
    punching: bool,
    token: Option<[u8; 32]>,
) -> HolepunchPayload {
    let client = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: ERROR_NONE,
        firewall: FIREWALL_CONSISTENT,
        round: number,
        connected: false,
        punching,
        addresses: Some(vec![p.caller_address.clone()]),
        remote_address: None,
        token: Some([9; 32]),
        remote_token: token,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id: 0,
        payload: client.encrypt(&asked).expect("encrypt"),
        peer_address: Some(p.caller_address.clone()),
    };
    let relay = peer("198.51.100.1", 49737);
    let relays = [RelayInfo {
        relay_address: relay.clone(),
        peer_address: p.caller_address.clone(),
    }];
    let answer = round(
        &mut p.server,
        &msg,
        &relay,
        &p.caller_address,
        &relays,
        None,
    );
    let Round::Reply { bytes, .. } = answer else {
        panic!("expected a reply");
    };
    let reply = client.decrypt(&bytes).expect("decrypt");
    let verified = (reply.remote_token == Some([9; 32])).then_some(p.host);
    let addresses = reply.addresses.clone().unwrap_or_default();
    p.caller
        .update_remote(reply.punching, reply.firewall, &addresses, verified);
    reply
}

pub(super) async fn birthday_scenario() {
    let mut p = pair("127.0.0.1").await;
    let puzzle = p.server.puncher.as_ref().and_then(|x| x.primary_socket());
    let puzzle = puzzle.expect("primary").socket.clone();
    let puzzle_port = puzzle.local_addr().await.expect("addr").port();

    let first = exchange(&mut p, 0, false, None);
    let last = exchange(&mut p, 1, true, first.token);
    assert_eq!((last.firewall, last.punching), (FIREWALL_RANDOM, true));

    // A probe from a port other than that of the puzzle socket: a birthday socket sent it.
    let event = tokio::time::timeout(Duration::from_secs(10), p.events.recv()).await;
    let Ok(Some(HolepunchEvent::Connected { addr, .. })) = event else {
        panic!("no probe from the server within 10 s");
    };
    assert_ne!(addr.port(), puzzle_port);
}

#[test]
fn random_server_opens_birthday_sockets() {
    super::rebind_tests::run_child("random");
}

#[tokio::test(start_paused = true)]
async fn consistent_caller_of_a_random_server_probes_random_ports() {
    // A documentation host: the probes go nowhere.
    let mut p = pair("192.0.2.7").await;
    let reply = exchange(&mut p, 0, false, None);
    assert_eq!(reply.firewall, FIREWALL_RANDOM);
    let start = Instant::now();
    assert!(p.caller.punch(&p.pool, &p.rt).await);
    // 1750 probes 20 ms apart; the consistent probe ends after 10 s, a refusal at once.
    assert_eq!(start.elapsed().as_secs(), 35);
    p.server.destroy();
}
