//! The dials of a node and the limit on the random punches that it runs for its callers.

use super::*;
use crate::holepuncher::Holepuncher;
use crate::hyperdht::HolepunchFilter;
use crate::hyperdht_messages::FIREWALL_RANDOM;

/// All three places of the node, held by punchers as punches for callers hold them.
async fn taken_places(h: &Harness) -> Vec<Holepuncher> {
    let mut taken = Vec::new();
    for _ in 0..3 {
        taken.push(taken_place(h).await);
    }
    taken
}

/// One place of the node.
async fn taken_place(h: &Harness) -> Holepuncher {
    let pool = crate::socket_pool::SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut p = Holepuncher::new(&pool, &h.runtime, true, false, FIREWALL_RANDOM, tx)
        .await
        .expect("puncher");
    p.count_random_punches(&h.handle.random_punches);
    p.nat.firewall = FIREWALL_RANDOM;
    assert!(p.reserve_random_place(false), "a place is free");
    p
}

/// A relay whose peer is behind a random NAT and punches; reports each punching request.
fn random_peer_relay(h: &mut Harness) -> UnboundedReceiver<()> {
    let mut rx = std::mem::replace(&mut h.relay_rx, tokio::sync::mpsc::unbounded_channel().1);
    let sock = h.relay_sock.clone();
    let (punching, seen) = tokio::sync::mpsc::unbounded_channel();
    let reply = FinalReply {
        firewall: FIREWALL_RANDOM,
        ..FinalReply::default()
    };
    tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            if d.data.len() > 1 {
                if is_punching(&d) {
                    let _ = punching.send(());
                }
                if let Some(bytes) = relay_reply(&d, &reply) {
                    let _ = sock.send_to(&bytes, d.addr);
                }
            }
        }
    });
    seen
}

fn is_punching(request: &Datagram) -> bool {
    let Ok(Message::Request(req)) = crate::messages::decode_message(&request.data) else {
        return false;
    };
    let Some(value) = req.value.as_deref() else {
        return false;
    };
    let Ok(msg) = crate::hyperdht_messages::decode_holepunch_msg_from_bytes(value) else {
        return false;
    };
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    sp.decrypt(&msg.payload).is_ok_and(|asked| asked.punching)
}

/// Nodes that answer the pings of the sampler: the NAT of the dialer comes out CONSISTENT.
async fn samplers(h: &Harness) -> Vec<Harness> {
    let mut nodes = Vec::new();
    for _ in 0..3 {
        let node = harness_with(false).await;
        let port = node.handle.dht.local_port().await.expect("port");
        h.handle
            .dht
            .insert_node_for_test(crate::routing_table::Node {
                id: rand::random(),
                host: "127.0.0.1".to_string(),
                port,
                token: None,
                added_tick: 0,
                seen_tick: 0,
                pinged_tick: 0,
                down_hints: 0,
            });
        nodes.push(node);
    }
    nodes
}

/// A dial that reached its random punch and stays in it.
async fn punching_dial(h: &Harness, seen: &mut UnboundedReceiver<()>) -> Rounds {
    let dial = start_rounds(h);
    tokio::time::timeout(Duration::from_secs(5), seen.recv())
        .await
        .expect("a punching request within 5 s");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!dial.is_finished(), "the dial still punches");
    dial
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn own_dials_do_not_take_the_place() {
    let mut h = harness_with(false).await;
    let nodes = samplers(&h).await;
    let mut seen = random_peer_relay(&mut h);

    let first = punching_dial(&h, &mut seen).await;
    let second = punching_dial(&h, &mut seen).await;
    let incoming = taken_places(&h).await;
    let third = punching_dial(&h, &mut seen).await;

    drop(incoming);
    [first, second, third].iter().for_each(JoinHandle::abort);
    for node in nodes.iter().chain([&h]) {
        let _ = node.handle.dht.destroy().await;
    }
    drop(h.hole);
}

/// As [`random_peer_relay`], but the answer comes late, so the samples of the dialer are there first.
fn late_relay(h: &mut Harness) {
    let mut rx = std::mem::replace(&mut h.relay_rx, tokio::sync::mpsc::unbounded_channel().1);
    let sock = h.relay_sock.clone();
    tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            if d.data.len() > 1 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Some(bytes) = relay_reply(&d, &FinalReply::default()) {
                    let _ = sock.send_to(&bytes, d.addr);
                }
            }
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_filter_sees_the_nat_kind_from_the_samples() {
    let mut h = harness_with(false).await;
    let nodes = samplers(&h).await;
    late_relay(&mut h);
    let (seen, mut kind) = tokio::sync::mpsc::unbounded_channel();
    let filter = HolepunchFilter::new(move |input| {
        let _ = seen.send(input.local_firewall);
        false
    });
    let (nw, payload) = (nw_result(), remote_payload());
    let out = h.handle.run_holepunch_rounds(
        &nw,
        &payload,
        &h.relay,
        &[9; 32],
        &h.relay,
        &h.runtime,
        1,
        Some(&filter),
        crate::hyperdht::connect_hang_up::OnDrop::TellPeer,
    );
    let out = tokio::time::timeout(Duration::from_secs(10), out).await;
    assert!(matches!(
        out.expect("the rounds end"),
        Err(HyperDhtError::HolepunchAborted)
    ));
    assert_eq!(kind.recv().await, Some(FIREWALL_CONSISTENT));

    for node in nodes.iter().chain([&h]) {
        let _ = node.handle.dht.destroy().await;
    }
}
