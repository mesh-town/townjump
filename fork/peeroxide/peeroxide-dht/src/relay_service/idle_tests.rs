//! The idle timeout of the relay service: it closes a session with no pair, never a session with one.

use std::time::Duration;

use crate::blind_relay::BlindRelayServerConfig;
use crate::relay_service::RelayServiceConfig;
use crate::relay_service::test_net::{Who, pair, relay_net};

/// Longer than two clients need to pair on a slow host: a client that waits for the other one has no pair yet.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const SWEEP_INTERVAL: Duration = Duration::from_millis(200);

#[tokio::test(flavor = "multi_thread")]
async fn a_pair_outlives_the_idle_timeout() {
    // given: two clients with a pair on a relay with a short idle timeout
    let net = relay_net(RelayServiceConfig {
        relay: BlindRelayServerConfig {
            idle_session_timeout: IDLE_TIMEOUT,
            ..BlindRelayServerConfig::default()
        },
        sweep_interval: SWEEP_INTERVAL,
        ..RelayServiceConfig::default()
    })
    .await;
    let token = rand::random::<[u8; 32]>();
    let (a, b) = tokio::join!(
        pair(&net, Who::A, token, true, 8201),
        pair(&net, Who::B, token, false, 8202),
    );
    let _pair = (a.expect("a pairs"), b.expect("b pairs"));

    // when: more than one timeout passes with no pair or unpair message
    tokio::time::sleep(IDLE_TIMEOUT * 3 / 2).await;

    // then: both sessions and the pair are there
    let stats = net.relay.stats();
    assert_eq!((stats.sessions_active, stats.pairings_active), (2, 1));
}
