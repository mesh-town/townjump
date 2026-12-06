//! Tests of `find_peer_stream` fed through `HolderFeed`: late repliers reach the routing table
//! only when the feed is detached; a dropped feed cancels the query.

use std::time::Duration;

use libudx::UdxRuntime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::super::connect_holders::HolderFeed;
use super::*;
use crate::hyperdht::{HyperDhtConfig, spawn};
use crate::rpc::DhtConfig;

/// A live node and what keeps it alive.
struct Live {
    _rt: UdxRuntime,
    handle: HyperDhtHandle,
    _events: mpsc::UnboundedReceiver<crate::hyperdht::ServerEvent>,
    _task: JoinHandle<Result<(), HyperDhtError>>,
}

async fn live(bootstrap: Vec<String>, ephemeral: bool) -> Live {
    let rt = UdxRuntime::new().expect("udx runtime");
    let cfg = HyperDhtConfig {
        dht: DhtConfig {
            bootstrap,
            host: "127.0.0.1".into(),
            port: 0,
            firewalled: false,
            ephemeral: Some(ephemeral),
            ..DhtConfig::default()
        },
        ..HyperDhtConfig::default()
    };
    let (task, handle, events) = spawn(&rt, cfg).await.expect("spawn node");
    handle.bootstrapped().await.expect("bootstrapped");
    Live {
        _rt: rt,
        handle,
        _events: events,
        _task: task,
    }
}

/// Node A (ephemeral, no bootstrap) knows only B; C and D joined B. Returns `[A, B, C, D]`.
async fn net() -> Vec<Live> {
    let b = live(vec![], false).await;
    let b_port = b.handle.local_port().await.expect("port");
    let boot = vec![format!("127.0.0.1:{b_port}")];
    let c = live(boot.clone(), false).await;
    let d = live(boot, false).await;
    let a = live(vec![], true).await;
    let b_id = b.handle.dht.table_id().await.expect("id").expect("b id");
    a.handle
        .dht
        .insert_node_for_test(crate::routing_table::Node {
            id: b_id,
            host: "127.0.0.1".into(),
            port: b_port,
            token: None,
            added_tick: 0,
            seen_tick: 0,
            pinged_tick: 0,
            down_hints: 0,
        });
    assert_eq!(a.handle.table_size().await.expect("size"), 1);
    vec![a, b, c, d]
}

async fn size(n: &Live) -> usize {
    n.handle.table_size().await.expect("table size")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_find_peer_feed_adds_late_repliers_to_the_table() {
    // given
    let nodes = net().await;
    let a = &nodes[0];
    let feed = HolderFeed::new(a.handle.find_peer_stream([7u8; 32]), &[]);
    // when
    feed.detach();
    // then: B answers with C and D, the detached query asks them, their replies join the table
    let grown = tokio::time::timeout(Duration::from_secs(5), async {
        while size(a).await < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(grown.is_ok(), "table size stayed {}", size(a).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_find_peer_feed_adds_nobody() {
    // given
    let nodes = net().await;
    let a = &nodes[0];
    let feed = HolderFeed::new(a.handle.find_peer_stream([7u8; 32]), &[]);
    // when
    drop(feed);
    tokio::time::sleep(Duration::from_secs(1)).await;
    // then
    assert_eq!(size(a).await, 1);
}
