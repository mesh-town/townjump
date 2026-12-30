//! What the notice of a client that gave up does to the slot of its handshake.

use super::*;
use crate::hyperdht_messages::FIREWALL_CONSISTENT;

/// The answer of the actor to the abort of the handshake `id`; `None`: silence.
async fn abort_round(st: &mut State, id: u64) -> Option<Vec<u8>> {
    let caller = Ipv4Peer {
        host: "127.0.0.1".into(),
        port: 6000,
    };
    let sp = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: crate::hyperdht_messages::ERROR_ABORTED,
        firewall: crate::hyperdht_messages::FIREWALL_UNKNOWN,
        round: 2,
        connected: false,
        punching: false,
        addresses: None,
        remote_address: None,
        token: None,
        remote_token: None,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id,
        payload: sp.encrypt(&asked).expect("encrypt"),
        peer_address: Some(caller.clone()),
    };
    on_holepunch(st, &msg, &caller, &caller).await
}

/// Packets that reach `listener` within `window`.
async fn packets(listener: &tokio::net::UdpSocket, window: Duration) -> usize {
    let end = tokio::time::Instant::now() + window;
    let mut buf = [0; 2048];
    let mut count = 0;
    while tokio::time::timeout_at(end, listener.recv_from(&mut buf))
        .await
        .is_ok()
    {
        count += 1;
    }
    count
}

/// A listener stands for the client: the punch of the server sends its packets there.
async fn client_listener() -> (tokio::net::UdpSocket, Ipv4Peer) {
    let listener = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let client = Ipv4Peer {
        host: "127.0.0.1".into(),
        port: listener.local_addr().expect("address").port(),
    };
    (listener, client)
}

/// A slot whose puzzle can punch `client` as soon as the punching round comes.
async fn open_slot(st: &mut State, pool: &SocketPool, client: &Ipv4Peer, name: &[u8]) -> u64 {
    let mut punch = client_punch(st, pool, FIREWALL_CONSISTENT).await;
    let puncher = punch.puncher.as_mut().expect("puncher");
    puncher.nat.firewall = FIREWALL_CONSISTENT;
    let addresses = std::slice::from_ref(client);
    puncher.update_remote(true, FIREWALL_CONSISTENT, addresses, Some("127.0.0.1"));
    let Begin::Fresh(id) = st.table.begin(name, Instant::now()) else {
        panic!("a new slot");
    };
    let slot = Pending {
        punch: Some(punch),
        punch_socket: true,
        ..pending(st).await
    };
    st.table
        .attach(id, slot, Instant::now() + Duration::from_secs(60));
    id
}

/// The answer to the punching round of the handshake `id`; it starts the punch.
async fn start_round(st: &mut State, id: u64, client: &Ipv4Peer) -> Option<Vec<u8>> {
    let sp = SecurePayload::new(SECRET);
    let asked = HolepunchPayload {
        error: 0,
        firewall: FIREWALL_CONSISTENT,
        round: 1,
        connected: false,
        punching: true,
        addresses: Some(vec![client.clone()]),
        remote_address: None,
        token: Some([9; 32]),
        remote_token: None,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id,
        payload: sp.encrypt(&asked).expect("encrypt"),
        peer_address: Some(client.clone()),
    };
    on_holepunch(st, &msg, client, client).await
}

async fn assert_punching(listener: &tokio::net::UdpSocket) {
    assert!(packets(listener, Duration::from_millis(2500)).await > 0);
}

async fn assert_quiet(listener: &tokio::net::UdpSocket) {
    // Packets sent before the stop may still wait in the socket.
    packets(listener, Duration::from_millis(300)).await;
    assert_eq!(packets(listener, Duration::from_millis(2500)).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_stops_the_running_puzzle() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (listener, client) = client_listener().await;
        let id = open_slot(&mut st, &pool, &client, b"punch").await;
        start_round(&mut st, id, &client).await.expect("an answer");
        assert_punching(&listener).await;

        abort_round(&mut st, id).await.expect("an answer");

        assert_quiet(&listener).await;
        assert!(st.table.get_mut(id).is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_keeps_the_relayed_connection() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (id, _) = call_with_a_relay(&mut st, &pool, b"relayed").await;

        abort_round(&mut st, id).await.expect("an answer");

        let slot = st.table.get_mut(id).expect("the slot stays");
        assert!(slot.relay.is_some());
        assert!(slot.punch.is_none());
    })
    .await;
}

#[path = "actor_abort_late_tests.rs"]
mod late;
