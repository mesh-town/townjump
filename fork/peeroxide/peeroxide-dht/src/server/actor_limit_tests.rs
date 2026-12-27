//! A round of a handshake that already goes over its relay, while the node has no place.

use super::*;
use crate::holepuncher::Holepuncher;
use crate::hyperdht_messages::{
    ERROR_TRY_LATER, FIREWALL_RANDOM, HolepunchPayload, MODE_FROM_RELAY,
};
use crate::secure_payload::SecurePayload;
use crate::server::punch::PunchState;
use crate::server::test_net::{cluster, node, within};
use crate::socket_pool::SocketPool;

const SECRET: [u8; 32] = [7; 32];

/// A puzzle of a node with no free place: other punchers hold all three.
async fn refused_puzzle(st: &State, pool: &SocketPool) -> (PunchState, Vec<Holepuncher>) {
    let mut all = Vec::new();
    for _ in 0..4 {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut p = Holepuncher::new(pool, &st.rt, true, false, FIREWALL_RANDOM, tx)
            .await
            .expect("puncher");
        p.count_random_punches(&st.dht.random_punches);
        p.nat.firewall = FIREWALL_RANDOM;
        all.push(p);
    }
    let puzzle = all.remove(0);
    for other in &mut all {
        assert!(other.reserve_random_place());
    }
    let mut punch = PunchState::new(puzzle, Vec::new());
    punch.arm(SECRET);
    (punch, all)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_round_of_a_relayed_connection_keeps_its_record() {
    within(async {
        let cl = cluster(3).await;
        let server = node(&cl, true).await;
        let (incoming, _connections) = mpsc::channel(1);
        let rt = UdxRuntime::shared(server.rt.handle());
        let mut st = State::new(server.handle.clone(), rt, ServerOpts::default(), incoming);
        let pool = SocketPool::new("127.0.0.1".into());
        let (punch, _others) = refused_puzzle(&st, &pool).await;
        let deadline = Instant::now() + Duration::from_secs(60);
        st.relayed.insert(4, Relayed { punch, deadline });

        let caller = Ipv4Peer {
            host: "203.0.113.5".into(),
            port: 6000,
        };
        let sp = SecurePayload::new(SECRET);
        let asked = HolepunchPayload {
            error: 0,
            firewall: FIREWALL_RANDOM,
            round: 1,
            connected: false,
            punching: true,
            addresses: Some(vec![caller.clone()]),
            remote_address: None,
            token: Some([9; 32]),
            remote_token: None,
        };
        let msg = HolepunchMessage {
            mode: MODE_FROM_RELAY,
            id: 4,
            payload: sp.encrypt(&asked).expect("encrypt"),
            peer_address: Some(caller.clone()),
        };
        let bytes = on_holepunch(&mut st, &msg, &caller, &caller).await;
        let reply =
            crate::hyperdht_messages::decode_holepunch_msg_from_bytes(&bytes.expect("an answer"));
        let reply = sp.decrypt(&reply.expect("holepunch reply").payload);
        assert_eq!(reply.expect("decrypt").error, ERROR_TRY_LATER);
        assert!(st.relayed.contains_key(&4));
    })
    .await;
}
