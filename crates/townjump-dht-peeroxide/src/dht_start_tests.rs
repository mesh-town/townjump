// Start-up time of `mutable_put` and `mutable_get` with a dead bootstrap (`127.0.0.1:1`, no network needed).
// JS (hyperdht 6.34.0, dht-rpc 6.27.0): neither call waits for `ready()`; the query takes the bootstrap nodes itself.
use super::*;
use std::time::{Duration, Instant};
use townjump_testkit::conformance::wait::within;
use townjump_testkit::key_pair;

#[allow(clippy::duplicate_mod)]
#[path = "support_tests.rs"]
mod support;

const WAIT: Duration = Duration::from_secs(60);
const T_PUT: Duration = Duration::from_millis(6_500);
const T_GET: Duration = Duration::from_millis(6_500);
const T_BOTH: Duration = Duration::from_millis(10_500);

async fn timed_put(node: &PeeroxideDht) -> (Result<u64, DhtError>, Duration) {
    let start = Instant::now();
    let put = within(WAIT, "put", node.mutable_put(&key_pair(1), b"x", Some(1))).await;
    (put, start.elapsed())
}

async fn timed_get(node: &PeeroxideDht) -> (Result<Option<MutableRecord>, DhtError>, Duration) {
    let start = Instant::now();
    let got = within(WAIT, "get", node.mutable_get([7; 32], None)).await;
    (got, start.elapsed())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn put_with_a_dead_bootstrap_waits_for_one_query_only() {
    let node = support::isolated_node().await;
    let (put, took) = timed_put(&node).await;
    eprintln!("put took {took:?}");
    assert!(
        matches!(&put, Err(DhtError::Backend(m)) if m == "Too few nodes responded"),
        "got {put:?}"
    );
    assert!(took < T_PUT, "put took {took:?}");
    let _ = node.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_with_a_dead_bootstrap_waits_for_one_query_only() {
    let node = support::isolated_node().await;
    let (got, took) = timed_get(&node).await;
    eprintln!("get took {took:?}");
    assert!(matches!(got, Ok(None)), "got {got:?}");
    assert!(took < T_GET, "get took {took:?}");
    let _ = node.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_then_put_with_a_dead_bootstrap_take_two_queries() {
    let node = support::isolated_node().await;
    let start = Instant::now();
    let (got, _) = timed_get(&node).await;
    let (put, _) = timed_put(&node).await;
    let took = start.elapsed();
    eprintln!("get+put took {took:?}");
    assert!(matches!(got, Ok(None)), "got {got:?}");
    assert!(matches!(put, Err(DhtError::Backend(_))), "got {put:?}");
    assert!(took < T_BOTH, "get then put took {took:?}");
    let _ = node.destroy().await;
}
