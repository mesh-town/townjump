//! The NAT type in the reply of a punch round is that of the puzzle socket (JS `p.nat.firewall`).

use super::*;
use crate::hyperdht_messages::{
    FIREWALL_CONSISTENT, FIREWALL_RANDOM, FIREWALL_UNKNOWN, MODE_FROM_RELAY,
};

const SECRET: [u8; 32] = [7; 32];

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

/// A puzzle whose NAT saw one reflexive sample per port in `ports`, each from another node.
async fn puzzle(ports: &[u16]) -> PunchState {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = mpsc::unbounded_channel::<HolepunchEvent>();
    let mut p = Holepuncher::new(&pool, &rt, true, false, FIREWALL_CONSISTENT, tx)
        .await
        .expect("puzzle");
    for (from, port) in (1u16..).zip(ports) {
        p.nat
            .add(&peer("203.0.113.7", *port), &peer("198.51.100.1", from));
    }
    let addresses = p.punch_addresses();
    let mut st = PunchState::new(p, addresses);
    st.arm(SECRET);
    st
}

/// The reply to one round of a CONSISTENT client.
fn ask(st: &mut PunchState, number: u64, punching: bool) -> HolepunchPayload {
    let client = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: ERROR_NONE,
        firewall: FIREWALL_CONSISTENT,
        round: number,
        connected: false,
        punching,
        addresses: Some(vec![peer("192.0.2.9", 5000)]),
        remote_address: None,
        token: Some([9; 32]),
        remote_token: None,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id: 0,
        payload: client.encrypt(&asked).expect("client encrypts"),
        peer_address: Some(peer("192.0.2.5", 6000)),
    };
    let answer = round(
        st,
        &msg,
        &peer("198.51.100.1", 49737),
        &peer("192.0.2.5", 6000),
        &[],
        None,
    );
    let Round::Reply { bytes, .. } = answer else {
        panic!("expected a reply");
    };
    client.decrypt(&bytes).expect("client decrypts")
}

fn nat_of(reply: HolepunchPayload) -> (u64, Vec<Ipv4Peer>) {
    (reply.firewall, reply.addresses.unwrap_or_default())
}

#[tokio::test]
async fn reply_carries_the_nat_of_the_puzzle_socket() {
    let mut st = puzzle(&[7000, 7000, 7000]).await;
    let expected = (FIREWALL_CONSISTENT, vec![peer("203.0.113.7", 7000)]);
    assert_eq!(nat_of(ask(&mut st, 1, false)), expected);
    st.destroy();
}

#[tokio::test]
async fn reply_of_a_random_puzzle_socket_is_random() {
    let mut st = puzzle(&[7000, 7001, 7002]).await;
    let (firewall, addresses) = nat_of(ask(&mut st, 1, false));
    assert_eq!((firewall, addresses.len()), (FIREWALL_RANDOM, 1));
    st.destroy();
}

#[tokio::test]
async fn unknown_puzzle_nat_stays_unknown() {
    let mut st = puzzle(&[]).await;
    assert_eq!(
        nat_of(ask(&mut st, 1, false)),
        (FIREWALL_UNKNOWN, Vec::new())
    );
    st.destroy();
}

#[tokio::test]
async fn reply_after_the_punch_started_keeps_the_nat() {
    let mut st = puzzle(&[7000, 7000, 7000]).await;
    let started = ask(&mut st, 1, true);
    assert!(st.puncher.is_none(), "the puzzle runs in its own task");
    let later = ask(&mut st, 2, false);
    assert_eq!(
        (started.firewall, later.firewall),
        (FIREWALL_CONSISTENT, FIREWALL_CONSISTENT)
    );
    st.destroy();
}
