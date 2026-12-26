//! A running server: its puzzles count against its node, and a handshake with a relay outlives a
//! refused round.

use super::*;
use crate::hyperdht_messages::{PEER_HOLEPUNCH, RelayThroughInfo};
use crate::rpc::UserRequestParams;
use crate::server::ServerOpts;
use crate::server::test_net::{
    Cluster, Node, cluster, hello_relay, key, node, raw_handshake, serve, within,
};

/// A punching round that the client sends as its own relay; `None` = no answer.
async fn round_to(
    client: &Node,
    server_port: u16,
    id: u64,
    secret: [u8; 32],
    firewall: u64,
) -> Option<HolepunchPayload> {
    let me = client.handle.local_port().await.expect("client port");
    let sp = SecurePayload::new(secret);
    let asked = HolepunchPayload {
        error: ERROR_NONE,
        firewall,
        round: 1,
        connected: false,
        punching: true,
        addresses: Some(vec![peer("127.0.0.1", me)]),
        remote_address: None,
        token: Some([9; 32]),
        remote_token: None,
    };
    let msg = HolepunchMessage {
        mode: MODE_FROM_RELAY,
        id,
        payload: sp.encrypt(&asked).expect("encrypt"),
        peer_address: Some(peer("127.0.0.1", me)),
    };
    let value = crate::hyperdht_messages::encode_holepunch_msg_to_bytes(&msg).expect("encode");
    let params = UserRequestParams {
        command: PEER_HOLEPUNCH,
        target: Some(crate::crypto::hash(&key(1).public_key)),
        value: Some(value),
        timeout_ms: Some(3000),
        retries: Some(0),
        ..UserRequestParams::default()
    };
    let dht = client.handle.dht();
    let reply = dht.request(params, "127.0.0.1", server_port).await.ok()?;
    let reply = crate::hyperdht_messages::decode_holepunch_msg_from_bytes(&reply.value?);
    sp.decrypt(&reply.expect("holepunch reply").payload).ok()
}

/// A handshake of the client `seed`: the slot id and the round secret.
async fn handshake(
    cl: &Cluster,
    client: &Node,
    seed: u8,
    relay: Option<RelayThroughInfo>,
) -> (u64, [u8; 32]) {
    let server_pk = key(1).public_key;
    let me = key(seed);
    let (mut nw, noise) = hello_relay(&me, server_pk, FIREWALL_UNKNOWN, Some(7), vec![], relay);
    let reply = raw_handshake(client, server_pk, &noise, &cl.addrs[0]).await;
    let payload = nw
        .recv(&reply.expect("handshake reply").noise)
        .expect("payload");
    let id = payload.holepunch.expect("a firewalled server punches").id;
    (id, nw.finalize().expect("finalize").holepunch_secret)
}

/// The answers to two punching rounds of one handshake, while the node has no place.
async fn two_rounds(relay: Option<RelayThroughInfo>) -> [Option<HolepunchPayload>; 2] {
    let cl = cluster(3).await;
    let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
    server.handle.random_punches.assume_random_nat();
    let _taken = taken_place(&server.handle.random_punches).await;
    let port = server.handle.local_port().await.expect("server port");

    let client = node(&cl, true).await;
    let (id, secret) = handshake(&cl, &client, 2, relay).await;
    [
        round_to(&client, port, id, secret, FIREWALL_RANDOM).await,
        round_to(&client, port, id, secret, FIREWALL_RANDOM).await,
    ]
}

/// The place of the node, taken by another puncher.
async fn taken_place(node: &RandomPunches) -> Holepuncher {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut p = Holepuncher::new(&pool, &rt, true, false, FIREWALL_RANDOM, tx)
        .await
        .expect("puncher");
    p.count_random_punches(node);
    p.nat.firewall = FIREWALL_RANDOM;
    assert!(p.reserve_random_place());
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_handshake_without_a_relay_is_over() {
    within(async {
        let [first, second] = two_rounds(None).await;
        let first = first.expect("an answer");
        assert_eq!(first.error, ERROR_TRY_LATER);
        assert_eq!(first.addresses, None);
        assert_eq!(second, None, "the slot is gone");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_handshake_with_a_relay_stays() {
    within(async {
        let relay = RelayThroughInfo {
            version: 1,
            public_key: key(3).public_key,
            token: [5; 32],
        };
        for answer in two_rounds(Some(relay)).await {
            let answer = answer.expect("an answer");
            assert_eq!(answer.error, ERROR_TRY_LATER);
            assert!(answer.addresses.is_some());
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_server_knows_the_client_of_each_handshake() {
    within(async {
        let cl = cluster(3).await;
        let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
        server.handle.random_punches.assume_random_nat();
        let port = server.handle.local_port().await.expect("server port");
        let client = node(&cl, true).await;

        // A CONSISTENT pair: its probes take some seconds and use one socket.
        let mut errors = Vec::new();
        for seed in [2, 4, 2] {
            let (id, secret) = handshake(&cl, &client, seed, None).await;
            let answer = round_to(&client, port, id, secret, FIREWALL_CONSISTENT).await;
            errors.push(answer.expect("an answer").error);
        }
        assert_eq!(errors, [ERROR_NONE, ERROR_TRY_LATER, ERROR_NONE]);
    })
    .await;
}
