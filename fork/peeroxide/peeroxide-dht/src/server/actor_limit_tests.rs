//! Rounds and notices of a handshake that already goes over its relay.

use super::*;
use std::net::SocketAddr;

use tokio::sync::oneshot;

use crate::holepuncher::Holepuncher;
use crate::hyperdht::{HyperDhtError, RelayPaired, RelaySession};
use crate::hyperdht_messages::{
    ERROR_TRY_LATER, FIREWALL_RANDOM, HolepunchPayload, MODE_FROM_RELAY, RelayThroughInfo,
};
use crate::noise_wrap::NoiseWrapResult;
use crate::secret_stream::SecretStream;
use crate::secure_payload::SecurePayload;
use crate::server::conn;
use crate::server::plan::Plan;
use crate::server::punch::PunchState;
use crate::server::relay::{self, Relayed};
use crate::server::table::Begin;
use crate::server::test_net::{Cluster, cluster, node, within};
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
        assert!(other.reserve_random_place(false));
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
        let moved = None;
        st.relayed.insert(
            4,
            Relayed {
                punch,
                deadline,
                moved,
            },
        );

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

const CLIENT: [u8; 32] = [1; 32];

/// The state of a server on a node of a cluster.
async fn idle_state(cl: &Cluster) -> State {
    let server = node(cl, true).await;
    let (incoming, _connections) = mpsc::channel(1);
    let rt = UdxRuntime::shared(server.rt.handle());
    let st = State::new(server.handle.clone(), rt, ServerOpts::default(), incoming);
    std::mem::forget(server);
    st
}

/// The puzzle of a handshake of `CLIENT`.
async fn client_punch(st: &State, pool: &SocketPool, remote_fw: u64) -> PunchState {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut puzzle = Holepuncher::new(pool, &st.rt, true, false, remote_fw, tx)
        .await
        .expect("puzzle");
    puzzle.count_random_punches(&st.dht.random_punches);
    let mut punch = PunchState::new(puzzle, Vec::new());
    punch.arm(SECRET);
    punch.punch_for(CLIENT);
    punch
}

/// Puts the puzzle of `CLIENT` into the record 4 of a relayed connection.
async fn relayed_record(st: &mut State, pool: &SocketPool, remote_fw: u64) {
    let punch = client_punch(st, pool, remote_fw).await;
    let deadline = Instant::now() + Duration::from_secs(60);
    let moved = None;
    st.relayed.insert(
        4,
        Relayed {
            punch,
            deadline,
            moved,
        },
    );
}

/// A handshake with no puzzle that waits for the client.
async fn pending(st: &State) -> Pending {
    let socket = st.rt.create_socket().await.expect("socket");
    let loopback: SocketAddr = "127.0.0.1:0".parse().expect("address");
    socket.bind(loopback).await.expect("bind");
    let id = crate::hyperdht::alloc_stream_id();
    Pending {
        stream: st.rt.create_stream(id).await.expect("stream"),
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
        punch: None,
        punch_socket: false,
        keep: None,
        relay: None,
        limits: st.dht.limits.clone(),
    }
}

/// The error in the answer to a punching round of the handshake `id`.
async fn punching_round(st: &mut State, id: u64, firewall: u64) -> u64 {
    let caller = Ipv4Peer {
        host: "203.0.113.5".into(),
        port: 6000,
    };
    let sp = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: 0,
        firewall,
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
        id,
        payload: sp.encrypt(&asked).expect("encrypt"),
        peer_address: Some(caller.clone()),
    };
    let bytes = on_holepunch(st, &msg, &caller, &caller).await;
    let reply =
        crate::hyperdht_messages::decode_holepunch_msg_from_bytes(&bytes.expect("an answer"));
    let reply = sp.decrypt(&reply.expect("holepunch reply").payload);
    reply.expect("decrypt").error
}

/// Hands the notice of the end of the relayed connection 4 to the actor.
async fn relay_done(st: &mut State, direct: bool) {
    let (internal, _notices) = mpsc::unbounded_channel();
    on_internal(st, Internal::RelayDone { id: 4, direct }, &internal).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switch_from_the_relay_marks_the_path_as_direct() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        relayed_record(&mut st, &pool, FIREWALL_RANDOM).await;
        relay_done(&mut st, true).await;
        assert!(st.relayed.is_empty());
        assert!(st.dht.random_punches.has_direct_path(&CLIENT));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_relayed_stream_marks_nothing() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        relayed_record(&mut st, &pool, FIREWALL_RANDOM).await;
        relay_done(&mut st, false).await;
        assert!(st.relayed.is_empty());
        assert!(!st.dht.random_punches.has_direct_path(&CLIENT));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_of_a_node_on_the_beat_is_refused() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        relayed_record(&mut st, &pool, FIREWALL_RANDOM).await;
        st.dht.dht().set_on_beat(true);
        assert_eq!(
            punching_round(&mut st, 4, FIREWALL_RANDOM).await,
            ERROR_TRY_LATER
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_came_before_the_relay_stops_its_puzzle() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        relayed_record(&mut st, &pool, FIREWALL_RANDOM).await;
        let arrived = pending(&st).await;
        let (internal, mut notices) = mpsc::unbounded_channel();
        let (tx, _connections) = mpsc::channel(1);
        let from = "127.0.0.1:9".parse().expect("address");
        let sender = internal.clone();
        tokio::spawn(async move { relay::serve_direct(arrived, from, 4, &sender, tx).await });
        let notice = notices.recv().await.expect("a notice");
        on_internal(&mut st, notice, &internal).await;
        assert!(st.relayed.is_empty());
        assert!(st.dht.random_punches.has_direct_path(&CLIENT));
    })
    .await;
}

/// The error of the answer to the punching round of a new handshake of `CLIENT` in `slot`.
/// The handshake waits for its relay.
async fn call_with_a_relay(st: &mut State, pool: &SocketPool, slot: &[u8]) -> (u64, u64) {
    let Begin::Fresh(id) = st.table.begin(slot, Instant::now()) else {
        panic!("a new slot");
    };
    let punch = client_punch(st, pool, FIREWALL_RANDOM).await;
    let relay = relay::attempt(Plan::Holepunch, None, Some(&named_relay()));
    let pending = Pending {
        punch: Some(punch),
        punch_socket: true,
        relay,
        ..pending(st).await
    };
    st.table
        .attach(id, pending, Instant::now() + Duration::from_secs(60));
    (id, punching_round(st, id, FIREWALL_RANDOM).await)
}

fn named_relay() -> RelayThroughInfo {
    RelayThroughInfo {
        version: 1,
        public_key: [7; 32],
        token: [8; 32],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_on_the_beat_serves_a_client_whose_relay_failed() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        st.dht.dht().set_on_beat(true);
        let (first, error) = call_with_a_relay(&mut st, &pool, b"first").await;
        assert_eq!(error, ERROR_TRY_LATER);
        let (internal, _notices) = mpsc::unbounded_channel();
        let paired = Err(HyperDhtError::HolepunchFailed);
        let notice = Internal::RelayPaired { id: first, paired };
        on_internal(&mut st, notice, &internal).await;
        assert_eq!(call_with_a_relay(&mut st, &pool, b"second").await.1, 0);
    })
    .await;
}

/// The client's first packet fixes its direct address before the pair arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pair_after_the_client_arrived_reports_a_direct_path() {
    within(async {
        let cl = cluster(3).await;
        let st = idle_state(&cl).await;
        let p = pending(&st).await;
        let (arrived, mut arrivals) = mpsc::unbounded_channel();
        conn::arm_hook(&p.stream, &p.socket, 1, 4, &arrived).expect("hook");
        let client = pending(&st).await;
        let server_addr = p.socket.local_addr().await.expect("address");
        let server_id = p.stream.local_id();
        (client
            .stream
            .connect(&client.socket, server_id, server_addr))
        .await
        .expect("connect");
        let hello = tokio::spawn(async move {
            client.stream.write(b"hello").await.ok();
        });
        arrivals.recv().await.expect("arrived");
        // The hook runs before the stream takes the address.
        while p.stream.control().remote().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let relay = pending(&st).await;
        let paired = RelayPaired {
            relay_addr: relay.socket.local_addr().await.expect("address"),
            socket: relay.socket,
            remote_id: 1,
            session: RelaySession::probe().0,
        };
        let (internal, mut notices) = mpsc::unbounded_channel();
        let (tx, _connections) = mpsc::channel(1);
        tokio::spawn(relay::finish_relayed(
            p,
            paired,
            oneshot::channel().1,
            4,
            internal,
            tx,
            st.dht.dht().clone(),
        ));
        let notice = notices.recv().await.expect("a notice");
        assert!(matches!(
            notice,
            Internal::RelayDone {
                id: 4,
                direct: true
            }
        ));
        hello.abort();
    })
    .await;
}

/// The socket of the pair is not bound: the stream cannot connect on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pair_that_cannot_connect_reports_no_direct_path() {
    within(async {
        let cl = cluster(3).await;
        let st = idle_state(&cl).await;
        let paired = RelayPaired {
            relay_addr: "127.0.0.1:9".parse().expect("address"),
            socket: st.rt.create_socket().await.expect("socket"),
            remote_id: 1,
            session: RelaySession::probe().0,
        };
        let (internal, mut notices) = mpsc::unbounded_channel();
        let (tx, _connections) = mpsc::channel(1);
        relay::finish_relayed(
            pending(&st).await,
            paired,
            oneshot::channel().1,
            4,
            internal,
            tx,
            st.dht.dht().clone(),
        )
        .await;
        let notice = notices.recv().await.expect("a notice");
        assert!(matches!(
            notice,
            Internal::RelayDone {
                id: 4,
                direct: false
            }
        ));
    })
    .await;
}

/// A relayed connection whose client destroys its stream; the notice the actor gets.
async fn closed_by_the_client(st: &State) -> Internal {
    let p = pending(st).await;
    let (relay, client) = (pending(st).await, pending(st).await);
    let relay_side = relay.socket.local_addr().await.expect("address");
    (client.stream)
        .connect(&client.socket, p.stream.local_id(), relay_side)
        .await
        .expect("connect");
    let paired = RelayPaired {
        relay_addr: client.socket.local_addr().await.expect("address"),
        socket: relay.socket,
        remote_id: client.stream.local_id(),
        session: RelaySession::probe().0,
    };
    let control = client.stream.control();
    let (internal, mut notices) = mpsc::unbounded_channel();
    let (tx, mut connections) = mpsc::channel(1);
    tokio::spawn(relay::finish_relayed(
        p,
        paired,
        oneshot::channel().1,
        4,
        internal,
        tx,
        st.dht.dht().clone(),
    ));
    // The keys of `pending` are the same in both directions.
    let raw = client.stream.into_async_stream();
    let (noise, key) = (client.noise, CLIENT);
    let opened =
        SecretStream::from_session(true, raw, noise.tx, noise.rx, noise.handshake_hash, key);
    let session = opened.await.expect("secret stream");
    // The connection stays alive: only the stream closes.
    let _served = connections.recv().await.expect("a connection");
    control.abort();
    let notice = notices.recv().await.expect("a notice");
    drop(session);
    notice
}

/// The client destroys its stream before the path becomes direct. Two events end the wait then,
/// and their order is random: one round is not enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relayed_stream_that_closes_reports_no_direct_path() {
    within(async {
        let cl = cluster(3).await;
        let st = idle_state(&cl).await;
        for _ in 0..16 {
            let notice = closed_by_the_client(&st).await;
            assert!(matches!(
                notice,
                Internal::RelayDone {
                    id: 4,
                    direct: false
                }
            ));
        }
    })
    .await;
}

#[path = "actor_pair_tests.rs"]
mod pair;

#[path = "actor_proof_tests.rs"]
mod proof;

#[path = "actor_abort_tests.rs"]
mod abort;
