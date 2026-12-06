// `mutable_put` and `mutable_get` on nodes that never waited for `ready()`, against a live in-process network.
use super::*;
use crate::native_testnet_tests::native_testnet;
use std::time::Duration;
use townjump_testkit::conformance::wait::within;
use townjump_testkit::key_pair;

const WAIT: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn put_and_get_on_fresh_nodes_need_no_ready() {
    let net = native_testnet(3).await;
    let writer = net.firewalled_dht(Some(key_pair(0xb1))).await;
    let put = within(
        WAIT,
        "fresh put",
        writer.mutable_put(&key_pair(0xb1), b"fresh", Some(1)),
    )
    .await;
    assert!(matches!(put, Ok(1)), "got {put:?}");
    let reader = net.firewalled_dht(Some(key_pair(0xb2))).await;
    let got = within(
        WAIT,
        "fresh get",
        reader.mutable_get(key_pair(0xb1).public_key, None),
    )
    .await;
    let rec = got.expect("get").expect("record");
    assert_eq!(rec.seq, 1);
    assert_eq!(rec.value, b"fresh");
}
