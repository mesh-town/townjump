// Tests of the beat at the level of the node: `set_on_beat` and `beat` reach both the tunnels and the DHT node of the fork.
use std::time::Duration;
use support::isolated_node;

#[allow(clippy::duplicate_mod)]
#[path = "support_tests.rs"]
mod support;

#[allow(clippy::duplicate_mod)]
#[path = "pair_support_tests.rs"]
mod pair;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mode_and_the_beat_reach_the_tunnels_and_the_dht_node() {
    let dht = isolated_node().await;
    let beats = || dht.node.handle.dht().beats();
    assert_eq!((dht.on_beat(), beats()), (false, None));
    dht.beat();
    assert_eq!(beats(), None, "a beat with own timers does nothing");
    dht.set_on_beat(true);
    dht.beat();
    dht.beat();
    assert_eq!((dht.on_beat(), beats()), (true, Some(2)));
    dht.set_on_beat(false);
    assert_eq!((dht.on_beat(), beats()), (false, None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_quiet_mark_is_kept_per_peer() {
    let dht = isolated_node().await;
    dht.set_quiet([1; 32], true);
    assert!(dht.is_quiet([1; 32]) && !dht.is_quiet([2; 32]));
    dht.set_quiet([1; 32], false);
    assert!(!dht.is_quiet([1; 32]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_beat_reaches_the_tunnels() {
    let dht = isolated_node().await;
    let (a, _b, _rt) = pair::pair_within().await;
    let _conn = dht.node.tunnels.register(a);
    let left = || dht.node.tunnels.live()[0].keep_alive_in().flatten();
    dht.set_on_beat(true);
    assert!(left() > Some(Duration::from_secs(20)), "{:?}", left());
    dht.beat();
    assert!(left() < Some(Duration::from_secs(1)), "{:?}", left());
}
