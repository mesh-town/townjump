//! When the relay sends keepalives on a control connection: only when the client is silent.

use std::time::Duration;

use tokio::time::{Instant, timeout};

use crate::hyperdht::PeerConnection;
use crate::relay_service::RelayServiceConfig;
use crate::relay_service::test_net::{RelayNet, relay_net};

/// The quiet period of the relay under test.
const QUIET: Duration = Duration::from_secs(1);
/// The client gives up after this long without a byte from the relay.
const IDLE_LIMIT: Duration = Duration::from_secs(3);
/// How long the test watches; shorter than the 10 s the relay waits for the client to open its channel.
const WATCH: Duration = Duration::from_secs(6);

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_is_silent_while_the_client_sends() {
    let (_net, mut conn) = connected().await;
    conn.stream.set_keep_alive(QUIET / 4);

    let silent = timed_out_after(&mut conn).await;

    let silent = silent.expect("the relay sent keepalives to a client that sends");
    assert!(silent < WATCH, "no silence: {silent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_sends_when_the_client_is_silent() {
    let (_net, mut conn) = connected().await;
    conn.stream.set_keep_alive(Duration::ZERO);

    let silent = timed_out_after(&mut conn).await;

    assert_eq!(silent, None, "the relay sent nothing to a silent client");
}

#[test]
fn the_relay_waits_for_25_s_by_default() {
    let quiet = RelayServiceConfig::default().quiet_keep_alive;
    assert_eq!(quiet, Duration::from_secs(25));
}

// --- helpers ---

/// A control connection to a relay with a quiet period of 1 s.
async fn connected() -> (RelayNet, PeerConnection) {
    let net = relay_net(RelayServiceConfig {
        quiet_keep_alive: QUIET,
        ..RelayServiceConfig::default()
    })
    .await;
    let conn = net
        .a
        .handle
        .connect_with_nodes(&net.a.key_pair, net.relay_pk, &[], &net.a.rt)
        .await
        .expect("connect to the relay");
    (net, conn)
}

/// Reads for [`WATCH`] under an idle limit; the time at which the limit ended the stream, if it did.
async fn timed_out_after(conn: &mut PeerConnection) -> Option<Duration> {
    conn.stream.set_timeout(IDLE_LIMIT);
    let start = Instant::now();
    let read = async { while let Ok(Some(_)) = conn.stream.read().await {} };
    timeout(WATCH, read).await.ok().map(|()| start.elapsed())
}
