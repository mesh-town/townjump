//! Tests for the bridge tail: stream counters and teardown of both bridged streams.

use std::sync::Arc;
use std::time::Duration;

use libudx::UdxRuntime;

use super::*;
use crate::blind_relay::{BlindRelayServerConfig, PairOutcome, UnpairOutcome};

const TOKEN: [u8; 32] = [0x5a; 32];

fn noop_outbound() -> mpsc::UnboundedSender<SessionOutbound> {
    mpsc::unbounded_channel().0
}

/// Server with `TOKEN` matched between sessions 1 (initiator) and 2, and the matched pair.
fn matched_server() -> (BlindRelayServer, MatchedPairing) {
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    server.try_pair(1, true, TOKEN, 100, 0, noop_outbound());
    let PairOutcome::Matched(matched) = server.try_pair(2, false, TOKEN, 200, 0, noop_outbound())
    else {
        panic!("expected Matched");
    };
    (server, matched)
}

async fn loopback() -> (UdxRuntime, UdxSocket) {
    let runtime = UdxRuntime::new().expect("runtime");
    let socket = runtime.create_socket().await.expect("socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    (runtime, socket)
}

/// Unpair `TOKEN`, then hold `pair` as the task of the service does. The signal is there before the hold starts.
async fn unpair_then_hold(
    relay: &BlindRelayServer,
    matched: &mut MatchedPairing,
    pair: (UdxStream, UdxStream),
) {
    assert_eq!(relay.unpair(1, TOKEN), UnpairOutcome::Destroyed);
    let hold = hold_pair(relay, &mut matched.teardown_rx, pair);
    tokio::time::timeout(Duration::from_secs(10), hold)
        .await
        .expect("a pair cancelled before the hold must end at once");
}

#[tokio::test]
async fn bridge_counts_streams() {
    let (runtime, socket) = loopback().await;
    let (relay, mut matched) = matched_server();

    let pair = open_pair(&runtime, [&socket, &socket], &relay, [11, 12], [100, 200])
        .await
        .expect("open pair");
    assert_eq!(relay.stats().streams_opened, 2);

    unpair_then_hold(&relay, &mut matched, pair).await;

    let stats = relay.stats();
    assert_eq!((stats.streams_closed, stats.pairings_active), (2, 0));
}

#[tokio::test]
async fn open_pair_with_bad_client_id_counts_an_error() {
    let (runtime, socket) = loopback().await;
    let (relay, _matched) = matched_server();
    let bad = u64::from(u32::MAX) + 1;

    let result = open_pair(&runtime, [&socket, &socket], &relay, [21, 22], [bad, 1]).await;
    assert!(result.is_err());
    assert_eq!(relay.stats().streams_errors, 1);
}

/// A failure in the middle of `wire_pair` (the second socket is not bound, so its stream cannot attach)
/// leaves no open stream behind: every stream counted as opened is counted as closed, and the error is counted once.
#[tokio::test]
async fn failure_in_the_middle_of_wiring_balances_the_stream_counters() {
    let (runtime, socket) = loopback().await;
    let unbound = runtime.create_socket().await.expect("socket");
    let (relay, _matched) = matched_server();

    let result = open_pair(&runtime, [&socket, &unbound], &relay, [41, 42], [100, 200]).await;

    assert!(result.is_err(), "second stream must fail to attach");
    let stats = relay.stats();
    assert_eq!(stats.streams_errors, 1);
    assert_eq!(
        stats.streams_opened, stats.streams_closed,
        "streams opened before the failure are dropped and must be counted as closed"
    );
}

#[tokio::test]
async fn unpair_from_one_side_tears_down_both_streams() {
    let (runtime, socket) = loopback().await;
    let (relay, mut matched) = matched_server();
    let alive = Arc::new(());

    let mut pair = Vec::new();
    for id in [31, 32] {
        let guard = Arc::clone(&alive);
        let stream = runtime.create_stream(id).await.expect("stream");
        stream
            .set_firewall_hook(&socket, 1, move |_, _, _| {
                let _keep = &guard;
                true
            })
            .expect("hook");
        pair.push(stream);
    }
    let second = pair.pop().expect("second");
    let pair = (pair.pop().expect("first"), second);
    assert_eq!(Arc::strong_count(&alive), 3);

    unpair_then_hold(&relay, &mut matched, pair).await;

    for _ in 0..200 {
        if Arc::strong_count(&alive) == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "both bridged streams must be dropped, live handles: {}",
        Arc::strong_count(&alive) - 1
    );
}

mod pair_on_two_sockets {
    use super::*;
    use crate::relay_service::session::SessionSockets;

    #[tokio::test]
    async fn bytes_cross_between_streams_on_different_sockets() {
        // given: a relay whose two bridged streams sit on two different sockets, one client per socket
        let runtime = UdxRuntime::new().expect("runtime");
        let (relay_a, relay_b) = (bound(&runtime).await, bound(&runtime).await);
        let (client_a, client_b) = (bound(&runtime).await, bound(&runtime).await);
        let (relay, _matched) = matched_server();
        let _bridged = open_pair(&runtime, [&relay_a, &relay_b], &relay, [11, 12], [101, 102])
            .await
            .expect("open pair");
        let mut a = runtime.create_stream(101).await.expect("stream a");
        let mut b = runtime.create_stream(102).await.expect("stream b");
        let addr_a = relay_a.local_addr().await.expect("relay a address");
        let addr_b = relay_b.local_addr().await.expect("relay b address");

        // when: each client connects to the relay socket its stream lives on and speaks first
        a.connect(&client_a, 11, addr_a).await.expect("connect a");
        b.connect(&client_b, 12, addr_b).await.expect("connect b");
        let (wa, wb) = tokio::join!(a.write(b"from a"), b.write(b"from b"));
        wa.expect("write a");
        wb.expect("write b");

        // then: each hears the other
        let heard = tokio::time::timeout(Duration::from_secs(10), async {
            (
                b.read().await.expect("read b"),
                a.read().await.expect("read a"),
            )
        })
        .await
        .expect("relayed bytes did not arrive");
        assert_eq!(heard.0.as_deref(), Some(&b"from a"[..]));
        assert_eq!(heard.1.as_deref(), Some(&b"from b"[..]));
    }

    #[tokio::test]
    async fn a_pair_that_fails_to_open_leaves_the_table() {
        // given: a matched pairing whose sessions have no registered socket
        let runtime = UdxRuntime::new().expect("runtime");
        let (relay, matched) = matched_server();
        assert_eq!(relay.stats().pairings_active, 1);

        // when: the service bridges it
        let sockets = SessionSockets::default();
        bridge_and_hold(runtime.handle(), sockets, relay.clone(), matched).await;

        // then: the error is counted and the token is free
        let stats = relay.stats();
        assert_eq!((stats.streams_errors, stats.pairings_active), (1, 0));
        assert_eq!(relay.unpair(1, TOKEN), UnpairOutcome::NotFound);
    }
}

async fn bound(runtime: &UdxRuntime) -> UdxSocket {
    let socket = runtime.create_socket().await.expect("socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    socket
}
