//! A `Holepunch` handshake gets no reply while the server's relay list is empty, and the client's
//! repeat (same Noise bytes) is answered as a new handshake once the relays are set. Other plans
//! are answered at any list.

use std::time::Duration;

use crate::hyperdht_messages::{FIREWALL_OPEN, FIREWALL_UNKNOWN, RelayInfo};
use crate::messages::Ipv4Peer;
use crate::server::ServerOpts;
use crate::server::test_net::{
    Cluster, Node, Served, cluster, hello, key, node, raw_handshake_outcome, reply_payload, serve,
    within,
};

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

fn one_relay() -> Vec<RelayInfo> {
    vec![RelayInfo {
        relay_address: peer("127.0.0.1", 4001),
        peer_address: peer("127.0.0.1", 4002),
    }]
}

/// A server and a client on firewalled nodes of one cluster, the server's relay list empty.
async fn held_server() -> (Cluster, Served, Node) {
    let cl = cluster(3).await;
    let server = serve(node(&cl, true).await, &key(1), ServerOpts::default()).await;
    let client = node(&cl, true).await;
    set_relays(&server, Vec::new()).await;
    (cl, server, client)
}

async fn set_relays(server: &Served, relays: Vec<RelayInfo>) {
    server.server.set_relays(relays);
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::test]
async fn held_handshake_is_not_remembered() {
    within(async {
        let (cl, server, client) = held_server().await;
        let pk = key(1).public_key;
        let (mut nw, noise) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let held = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1000).await;
        assert!(
            held.is_err(),
            "no reply while relays are empty, got {held:?}"
        );
        set_relays(&server, one_relay()).await;
        let again = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        let reply = again.expect("the repeat is answered");
        let holepunch = reply_payload(&mut nw, &reply).holepunch;
        assert!(holepunch.is_some(), "a fresh reply, not a remembered one");
    })
    .await;
}

#[tokio::test]
async fn relayed_handshake_reply_carries_relays() {
    within(async {
        let (cl, server, client) = held_server().await;
        set_relays(&server, one_relay()).await;
        let pk = key(1).public_key;
        let (mut nw, noise) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let reply = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        let payload = reply_payload(&mut nw, &reply.expect("reply"));
        let holepunch = payload.holepunch.expect("holepunch info");
        assert_eq!(holepunch.relays, one_relay());
    })
    .await;
}

#[tokio::test]
async fn direct_handshake_is_answered_without_relays() {
    within(async {
        let (_cl, server, client) = held_server().await;
        let pk = key(1).public_key;
        let listen = server.handle.local_port().await.expect("local_port");
        let (_nw, noise) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let to = peer("127.0.0.1", listen);
        let reply = raw_handshake_outcome(&client, pk, &noise, &to, 1500).await;
        assert!(reply.is_ok(), "direct handshake answered, got {reply:?}");
    })
    .await;
}

#[tokio::test]
async fn open_client_is_answered_without_relays() {
    within(async {
        let (cl, _server, client) = held_server().await;
        let pk = key(1).public_key;
        let (_nw, noise) = hello(&key(2), pk, FIREWALL_OPEN, Some(7));
        let reply = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        assert!(reply.is_ok(), "open client answered, got {reply:?}");
    })
    .await;
}

#[tokio::test]
async fn open_server_is_answered_without_relays() {
    within(async {
        let cl = cluster(3).await;
        let server = serve(node(&cl, false).await, &key(1), ServerOpts::default()).await;
        let client = node(&cl, true).await;
        set_relays(&server, Vec::new()).await;
        let pk = key(1).public_key;
        let (mut nw, noise) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let reply = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        let payload = reply_payload(&mut nw, &reply.expect("open server replies"));
        assert!(payload.holepunch.is_none(), "no holepunch info");
    })
    .await;
}

#[tokio::test]
async fn handshake_is_held_again_after_relays_cleared() {
    within(async {
        let (cl, server, client) = held_server().await;
        let pk = key(1).public_key;
        set_relays(&server, one_relay()).await;
        let (_nw, noise) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let first = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        assert!(first.is_ok(), "answered with relays, got {first:?}");
        set_relays(&server, Vec::new()).await;
        let (_nw, noise) = hello(&key(3), pk, FIREWALL_UNKNOWN, Some(8));
        let held = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1000).await;
        assert!(held.is_err(), "held again, got {held:?}");
        set_relays(&server, one_relay()).await;
        let last = raw_handshake_outcome(&client, pk, &noise, &cl.addrs[0], 1500).await;
        assert!(last.is_ok(), "answered again, got {last:?}");
    })
    .await;
}

#[tokio::test]
async fn other_client_is_answered_after_a_held_one() {
    within(async {
        let (cl, server, client) = held_server().await;
        let pk = key(1).public_key;
        let (_a, noise_a) = hello(&key(2), pk, FIREWALL_UNKNOWN, Some(7));
        let held = raw_handshake_outcome(&client, pk, &noise_a, &cl.addrs[0], 1000).await;
        assert!(held.is_err(), "client A held, got {held:?}");
        set_relays(&server, one_relay()).await;
        let (_b, noise_b) = hello(&key(3), pk, FIREWALL_UNKNOWN, Some(8));
        let reply = raw_handshake_outcome(&client, pk, &noise_b, &cl.addrs[0], 1500).await;
        assert!(reply.is_ok(), "client B answered, got {reply:?}");
    })
    .await;
}
