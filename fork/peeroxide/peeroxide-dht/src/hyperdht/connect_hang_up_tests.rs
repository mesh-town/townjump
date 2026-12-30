//! Tests for the hang-up of a punch: the relay records what the client tells the peer.

use super::*;
use crate::hyperdht::connect_hang_up::HangUp;
use crate::hyperdht_messages::ERROR_TRY_LATER;

/// The holepunch id in `remote_payload()`.
const ID: u64 = 1;

/// What the relay does beside the replies of [`FinalReply`].
#[derive(Clone, Copy, PartialEq)]
enum Relay {
    Answers,
    SilentOnFinal,
    SilentAlways,
    /// The 1-byte packet of the peer arrives 200 ms after the final reply.
    PacketAfterFinal,
}

type Seen = UnboundedReceiver<(u64, HolepunchPayload)>;

/// Three nodes that only echo our address back: the client learns that its NAT is consistent, so
/// `punch()` really runs.
async fn add_reflectors(h: &Harness) {
    for _ in 0..3 {
        let node = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("reflector");
        h.handle
            .dht
            .insert_node_for_test(crate::routing_table::Node {
                id: rand::random(),
                host: "127.0.0.1".to_string(),
                port: node.local_addr().expect("address").port(),
                token: None,
                added_tick: 0,
                seen_tick: 0,
                pinged_tick: 0,
                down_hints: 0,
            });
        tokio::spawn(reflect(node));
    }
}

async fn reflect(node: tokio::net::UdpSocket) {
    let mut buf = [0; 2048];
    while let Ok((len, from)) = node.recv_from(&mut buf).await {
        let Ok(Message::Request(req)) = crate::messages::decode_message(&buf[..len]) else {
            continue;
        };
        let reply = crate::messages::encode_response_to_bytes(&Response {
            tid: req.tid,
            to: Ipv4Peer {
                host: from.ip().to_string(),
                port: from.port(),
            },
            id: None,
            token: None,
            closer_nodes: vec![],
            error: 0,
            value: None,
        });
        if let Ok(bytes) = reply {
            let _ = node.send_to(&bytes, from).await;
        }
    }
}

fn asked(data: &[u8]) -> Option<(u64, HolepunchPayload)> {
    let Ok(Message::Request(req)) = crate::messages::decode_message(data) else {
        return None;
    };
    let value = req.value.as_deref()?;
    let msg = crate::hyperdht_messages::decode_holepunch_msg_from_bytes(value).ok()?;
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    Some((msg.id, sp.decrypt(&msg.payload).ok()?))
}

/// A relay that hands every decrypted request to the test; retries of a request count once.
fn recording_relay(h: &mut Harness, mode: Relay, reply: FinalReply) -> (JoinHandle<()>, Seen) {
    let mut rx = std::mem::replace(&mut h.relay_rx, tokio::sync::mpsc::unbounded_channel().1);
    let sock = h.relay_sock.clone();
    let (tell, seen) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut known = std::collections::HashSet::new();
        while let Some(d) = rx.recv().await {
            let Some((id, payload)) = asked(&d.data) else {
                continue;
            };
            let punching = payload.punching;
            let silent = mode == Relay::SilentAlways || (punching && mode == Relay::SilentOnFinal);
            if known.insert(d.data.clone()) {
                let _ = tell.send((id, payload));
            }
            if silent {
                continue;
            }
            if let Some(bytes) = relay_reply(&d, &reply) {
                let _ = sock.send_to(&bytes, d.addr);
            }
            if punching && mode == Relay::PacketAfterFinal {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let _ = sock.send_to(&[0], d.addr);
            }
        }
    });
    (task, seen)
}

async fn until(seen: &mut Seen, wanted: fn(&HolepunchPayload) -> bool) -> HolepunchPayload {
    let found = async {
        loop {
            let (_, payload) = seen.recv().await.expect("relay task");
            if wanted(&payload) {
                return payload;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), found)
        .await
        .expect("request at the relay")
}

/// The aborts that reach the relay within one second.
async fn aborts(seen: &mut Seen) -> Vec<(u64, u64)> {
    tokio::time::sleep(Duration::from_secs(1)).await;
    std::iter::from_fn(|| seen.try_recv().ok())
        .filter(|(_, p)| p.error == ERROR_ABORTED)
        .map(|(id, p)| (id, p.round))
        .collect()
}

async fn stop(h: Harness, relay: JoinHandle<()>) {
    relay.abort();
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);
}

/// Drops the dial after the final request; exactly one abort with a higher round must follow.
async fn dropped_after_final(mode: Relay) {
    let mut h = harness_with(false).await;
    add_reflectors(&h).await;
    let (relay, mut seen) = recording_relay(&mut h, mode, FinalReply::default());
    let rounds = start_rounds(&h);
    let last = until(&mut seen, |p| p.punching).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rounds.is_finished(), "the punch ended before the drop");
    rounds.abort();
    let sent = aborts(&mut seen).await;
    stop(h, relay).await;
    assert_eq!(sent.len(), 1, "aborts: {sent:?}");
    assert_eq!(sent[0].0, ID);
    assert!(
        sent[0].1 > last.round,
        "round {} of {}",
        sent[0].1,
        last.round
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_punch_tells_the_peer() {
    dropped_after_final(Relay::Answers).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_dropped_before_the_final_reply_tells_the_peer() {
    dropped_after_final(Relay::SilentOnFinal).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dial_dropped_during_the_probe_rounds_sends_no_abort() {
    let mut h = harness_with(false).await;
    let (relay, mut seen) = recording_relay(&mut h, Relay::SilentAlways, FinalReply::default());
    let rounds = start_rounds(&h);
    until(&mut seen, |p| !p.punching).await;
    rounds.abort();
    let sent = aborts(&mut seen).await;
    stop(h, relay).await;
    assert_eq!(sent, vec![]);
}

/// Runs the rounds to their end; gives the result and the aborts that followed.
async fn ended(
    mode: Relay,
    reply: FinalReply,
) -> (Result<ConnectResult, HyperDhtError>, Vec<(u64, u64)>) {
    let mut h = harness_with(false).await;
    add_reflectors(&h).await;
    let (relay, mut seen) = recording_relay(&mut h, mode, reply);
    let result = tokio::time::timeout(Duration::from_secs(5), start_rounds(&h))
        .await
        .expect("rounds end within 5 s")
        .expect("task");
    let sent = aborts(&mut seen).await;
    stop(h, relay).await;
    (result, sent)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connected_punch_sends_no_abort() {
    let early = FinalReply {
        byte_instead: true,
        ..FinalReply::default()
    };
    let cases = [
        (Relay::Answers, early),
        (Relay::PacketAfterFinal, FinalReply::default()),
    ];
    for (mode, reply) in cases {
        let (result, sent) = ended(mode, reply).await;
        assert!(result.is_ok(), "got {:?}", result.map(|_| ()));
        assert_eq!(sent, vec![]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_punch_sends_no_abort() {
    let refusals = [
        (ERROR_ABORTED, None),
        (ERROR_TRY_LATER, None),
        (ERROR_NONE, Some(false)),
    ];
    for (error, punching) in refusals {
        let reply = FinalReply {
            error,
            punching,
            ..FinalReply::default()
        };
        // The relay records only requests of the client: an abort here is one of ours.
        let (result, sent) = ended(Relay::Answers, reply).await;
        assert!(result.is_err(), "refusal {error} {punching:?}");
        assert_eq!(sent, vec![], "refusal {error} {punching:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_that_cannot_start_tells_the_peer() {
    let reply = FinalReply {
        punching: Some(true),
        addresses: Some(vec![]),
        ..FinalReply::default()
    };
    let (result, sent) = ended(Relay::Answers, reply).await;
    assert!(matches!(result, Err(HyperDhtError::HolepunchFailed)));
    assert_eq!(sent.len(), 1, "aborts: {sent:?}");
}

#[test]
fn a_drop_outside_the_runtime_does_not_panic() {
    let runtime = tokio::runtime::Runtime::new().expect("tokio");
    let h = runtime.block_on(harness_with(false));
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    let tell = OnDrop::TellPeer;
    let guard = HangUp::new(&h.handle.dht, &h.relay, &[9; 32], &sp, ID, 2, tell);
    drop(guard);
}

/// The dial runs in a session that ends with it; a lost abort must still be repeated.
#[tokio::test]
async fn the_end_of_the_dial_session_keeps_the_repeats() {
    let mut h = harness_with(false).await;
    let session = h.handle.dht.session();
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    let tell = OnDrop::TellPeer;
    let guard = HangUp::new(session.dht(), &h.relay, &[9; 32], &sp, ID, 2, tell);
    drop(guard);
    tokio::task::yield_now().await;
    session.destroy();

    let two = async {
        h.relay_rx.recv().await.expect("the abort");
        h.relay_rx.recv().await.expect("its repeat");
    };
    let repeated = tokio::time::timeout(Duration::from_secs(4), two).await;
    let _ = h.handle.dht.destroy().await;
    assert!(repeated.is_ok(), "the abort was not repeated");
}

#[path = "connect_hang_up_lan_tests.rs"]
mod lan;
