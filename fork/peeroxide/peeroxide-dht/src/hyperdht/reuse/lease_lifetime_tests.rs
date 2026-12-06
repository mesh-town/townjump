// A punch socket lives as long as the stream built on it holds the lease, and is released one `LINGER` after the
// stream closes (the lease is dropped). Helpers are in `tests.rs`; time is paused.
// JS: hyperdht/lib/socket-pool.js

use super::*;

#[tokio::test(start_paused = true)]
async fn punch_socket_lives_until_the_stream_closes() {
    // given: a punch socket and its route, leased by a live stream
    let fx = setup();
    let (s, lease) = fx.hold_with_route(KEY).await;
    // when: the stream stays open far longer than LINGER
    sleep(LINGER * 5).await;
    // then: the socket and the route are still there
    assert!(fx.reuse.is_held(&s), "an open stream keeps its socket");
    assert!(fx.reuse.route(&KEY).is_some(), "and its route");
    // when: the stream closes
    drop(lease);
    sleep(LINGER + ONE_MS).await;
    // then: the socket is released
    assert!(!fx.reuse.is_held(&s), "a closed stream releases its socket");
    assert!(fx.reuse.route(&KEY).is_none(), "and its route");
}
