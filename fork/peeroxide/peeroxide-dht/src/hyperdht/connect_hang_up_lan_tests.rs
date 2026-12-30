//! The hang-up beside a dial over the local network, and on a node that goes away.

use super::*;
use crate::hyperdht::connect_relayed::PunchCtx;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_punch_beside_lan_candidates_sends_no_abort() {
    let mut h = harness_with(false).await;
    add_reflectors(&h).await;
    let (relay, mut seen) = recording_relay(&mut h, Relay::Answers, FinalReply::default());
    let rounds = start_rounds_with(&h, OnDrop::StaySilent);
    until(&mut seen, |p| p.punching).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!rounds.is_finished(), "the punch ended before the drop");
    rounds.abort();
    let dropped = aborts(&mut seen).await;
    stop(h, relay).await;
    assert_eq!(dropped, vec![]);

    let mut h = harness_with(false).await;
    add_reflectors(&h).await;
    let reply = FinalReply {
        punching: Some(true),
        addresses: Some(vec![]),
        ..FinalReply::default()
    };
    let (relay, mut seen) = recording_relay(&mut h, Relay::Answers, reply);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        start_rounds_with(&h, OnDrop::StaySilent),
    )
    .await
    .expect("rounds end within 5 s")
    .expect("task");
    let refused = aborts(&mut seen).await;
    stop(h, relay).await;
    assert!(matches!(result, Err(HyperDhtError::HolepunchFailed)));
    assert_eq!(refused, vec![]);
}

/// The aborts after a drop of `punch_or_lan` that sent its final request.
async fn aborts_of_a_dropped_dial(lan: Vec<Ipv4Peer>) -> usize {
    let mut h = harness_with(false).await;
    add_reflectors(&h).await;
    let (relay, mut seen) = recording_relay(&mut h, Relay::Answers, FinalReply::default());
    let ctx = PunchCtx {
        nw_result: nw_result(),
        remote_payload: remote_payload(),
        relay: h.relay.clone(),
        target: [9; 32],
        server_address: h.relay.clone(),
        local_stream_id: 1,
        lan,
        reusable: false,
        limits: h.handle.limits.clone(),
    };
    let (handle, runtime) = (h.handle.clone(), Arc::clone(&h.runtime));
    let dial = tokio::spawn(async move { handle.punch_or_lan(&ctx, &runtime, None).await });
    until(&mut seen, |p| p.punching).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!dial.is_finished(), "the dial ended before the drop");
    dial.abort();
    let sent = aborts(&mut seen).await;
    stop(h, relay).await;
    sent.len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_dial_without_lan_candidates_tells_the_peer() {
    // Nobody answers on this candidate.
    let silent = Ipv4Peer {
        host: "127.0.0.1".into(),
        port: 9,
    };
    assert_eq!(aborts_of_a_dropped_dial(vec![silent]).await, 0);
    assert_eq!(aborts_of_a_dropped_dial(vec![]).await, 1);
}

/// The hang-up task runs on a runtime of its own here, so that its end can be seen.
#[test]
fn a_destroyed_node_ends_the_hang_up() {
    let node = tokio::runtime::Runtime::new().expect("tokio");
    let own = tokio::runtime::Runtime::new().expect("tokio");
    // The relay of the harness never answers.
    let h = node.block_on(harness_with(false));
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    let tell = OnDrop::TellPeer;
    let guard = HangUp::new(&h.handle.dht, &h.relay, &[9; 32], &sp, ID, 2, tell);
    {
        let _entered = own.enter();
        drop(guard);
    }
    node.block_on(h.handle.dht.destroy()).expect("destroy");
    let ended = own.block_on(async {
        for _ in 0..100 {
            if own.metrics().num_alive_tasks() == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    });
    assert!(ended, "the hang-up task still runs");
}
