//! How long the relay keeps the pairs of a client that stops answering (a client that sleeps).

use std::time::{Duration, Instant};

use crate::hyperdht::{RelayPaired, pair_via_relay};
use crate::relay_service::RelayServiceConfig;
use crate::relay_service::test_net::{RelayNet, Who, node, pair, relay_net};

/// The tests set the relay to send a keepalive after 5 s without a packet, so the silence is noticed up to 5 s after it starts.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// How long the default rule waits: six repeats at the shortest RTO of 1 s.
const SIX_REPEATS: Duration = Duration::from_secs(13);
/// Local stream ids of the two ends of the pair.
const AWAKE_STREAM: u32 = 8101;
const SLEEPER_STREAM: u32 = 8102;

mod control_connection_of_a_silent_client {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn ends_with_the_pair_after_the_set_limit() {
        // given: a relay with a limit shorter than six repeats, and a paired client that stops answering
        let limit = Duration::from_secs(3);
        let net = relay_net(with_limit(Some(limit))).await;
        let _pair = pair_with_a_sleeper(&net).await;

        // when: the relay waits for it
        let waited = time_until_one_session(&net).await;

        // then: the limit counts, not the six repeats (a packet that was unanswered before the sleep starts it sooner)
        assert!(waited >= limit / 2, "ended too early: {waited:?}");
        assert!(waited < SIX_REPEATS, "the limit is not used: {waited:?}");
        assert_eq!(net.relay.stats().pairings_active, 0, "the pair ended too");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stays_with_the_pair_past_six_repeats_under_a_long_limit() {
        // given: a limit much longer than six repeats
        let net = relay_net(with_limit(Some(Duration::from_secs(75)))).await;
        let _pair = pair_with_a_sleeper(&net).await;

        // when: six repeats and a keepalive period pass
        tokio::time::sleep(SIX_REPEATS + KEEP_ALIVE + Duration::from_secs(2)).await;

        // then: both sessions and the pair are there
        assert_eq!(net.relay.stats().sessions_active, 2);
        assert_eq!(net.relay.stats().pairings_active, 1);
    }
}

// --- helpers ---

fn with_limit(silence_limit: Option<Duration>) -> RelayServiceConfig {
    RelayServiceConfig {
        silence_limit,
        quiet_keep_alive: KEEP_ALIVE,
        ..RelayServiceConfig::default()
    }
}

/// A client whose process stops: its node runs on a thread that blocks after the pairing. Dropping it lets the thread end.
struct Sleeper {
    _wake: std::sync::mpsc::Sender<()>,
}

/// Peer `a` pairs with a client that falls asleep right after; returns what keeps both in place.
async fn pair_with_a_sleeper(net: &RelayNet) -> (RelayPaired, Sleeper) {
    let token = rand::random::<[u8; 32]>();
    let port = net.holders[0].handle.local_port().await.expect("port");
    let bootstrap = vec![format!("127.0.0.1:{port}")];
    let relay_pk = net.relay_pk;
    let (paired_tx, paired) = tokio::sync::oneshot::channel();
    let (_wake, sleep) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let _awake = runtime.enter();
        let kept = runtime.block_on(async {
            let peer = node(bootstrap, true).await;
            let session = pair_via_relay(
                &peer.handle,
                &peer.key_pair,
                &peer.rt,
                relay_pk,
                &[],
                token,
                false,
                SLEEPER_STREAM,
                KEEP_ALIVE,
            )
            .await
            .expect("the sleeper pairs");
            (peer, session)
        });
        let _ = paired_tx.send(());
        // Nothing runs on this runtime from here, as in a stopped process.
        let _ = sleep.recv();
        drop(kept);
    });
    let session = pair(net, Who::A, token, true, AWAKE_STREAM)
        .await
        .expect("the awake client pairs");
    paired.await.expect("the sleeper is paired");
    assert_eq!(net.relay.stats().pairings_active, 1, "the pair is up");
    (session, Sleeper { _wake })
}

/// How long the relay keeps both sessions; gives up after 30 s.
async fn time_until_one_session(net: &RelayNet) -> Duration {
    let start = Instant::now();
    while net.relay.stats().sessions_active > 1 {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the relay never dropped the silent client"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    start.elapsed()
}
