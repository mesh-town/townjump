//! Tests for the final holepunch round: reply codes, `punching`, `punch()` = false, early `Connected`.

use super::*;
use crate::hyperdht_messages::ERROR_TRY_LATER;

/// Runs the rounds against a scripted relay; the 30 s punch deadline must not be reached.
async fn finish(
    mut h: Harness,
    final_reply: FinalReply,
) -> (Result<ConnectResult, HyperDhtError>, Duration, u16) {
    let relay_task = run_scripted_relay_with(&mut h, final_reply);
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(5), start_rounds(&h))
        .await
        .expect("rounds end within 5 s")
        .expect("task");
    let elapsed = started.elapsed();
    relay_task.abort();
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);
    (result, elapsed, h.relay.port)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_try_later_gives_holepunch_aborted_at_once() {
    let reply = FinalReply {
        error: ERROR_TRY_LATER,
        ..FinalReply::default()
    };
    let (result, _, _) = finish(harness_with(false).await, reply).await;
    assert!(
        matches!(result, Err(HyperDhtError::HolepunchAborted)),
        "got {:?}",
        result.map(|_| ())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_reply_not_punching_fails_at_once() {
    let reply = FinalReply {
        punching: Some(false),
        ..FinalReply::default()
    };
    let (result, _, _) = finish(harness_with(false).await, reply).await;
    assert!(
        matches!(result, Err(HyperDhtError::HolepunchFailed)),
        "got {:?}",
        result.map(|_| ())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_punch_false_fails_at_once() {
    // No remote addresses: `punch()` returns false at once.
    let reply = FinalReply {
        punching: Some(true),
        addresses: Some(vec![]),
        ..FinalReply::default()
    };
    let (result, _, _) = finish(harness_with(false).await, reply).await;
    assert!(
        matches!(result, Err(HyperDhtError::HolepunchFailed)),
        "got {:?}",
        result.map(|_| ())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_before_the_final_reply_ends_the_rounds() {
    let reply = FinalReply {
        byte_instead: true,
        ..FinalReply::default()
    };
    let (result, elapsed, relay_port) = finish(harness_with(false).await, reply).await;
    let result = result.expect("punched");
    assert_eq!(result.server_address.port, relay_port);
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_during_analyze_ends_the_rounds() {
    // The black hole keeps `analyze` busy for 2 s; the byte arrives 300 ms after the probe reply.
    let mut h = harness().await;
    let mut rx = std::mem::replace(&mut h.relay_rx, tokio::sync::mpsc::unbounded_channel().1);
    let sock = h.relay_sock.clone();
    let relay_task = tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            if d.data.len() > 1
                && let Some(bytes) = relay_reply(&d, &FinalReply::default())
            {
                let _ = sock.send_to(&bytes, d.addr);
                tokio::time::sleep(Duration::from_millis(300)).await;
                let _ = sock.send_to(&[0], d.addr);
            }
        }
    });
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(5), start_rounds(&h))
        .await
        .expect("rounds end within 5 s")
        .expect("task");
    let elapsed = started.elapsed();
    relay_task.abort();
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);

    assert!(result.is_ok(), "got {:?}", result.map(|_| ()));
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
}
