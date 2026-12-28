//! Tests for the maintenance of a node on the beat (`crate::pace`): ticks only mark what is due, the beat sends it.

use std::time::Duration;

use libudx::UdxRuntime;
use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::super::DhtHandle;
use super::super::consts::{CMD_PING, REFRESH_TICKS};
use super::super::node::{DhtNode, build_node};
use super::super::node_test_support::{b_id, node_b};
use super::super::types::DhtConfig;
use crate::messages::{Message, decode_message};
use crate::peer::peer_id;

/// Ticks between two rounds of table pings.
const PING_TICKS: u64 = 8;

/// A bootstrapped node with one node in its table; the loop does not run.
async fn node() -> (DhtNode, DhtHandle, UdxRuntime) {
    let rt = UdxRuntime::new().expect("runtime");
    let (mut node, handle) = build_node(&rt, DhtConfig::default()).await.expect("build");
    node.bootstrapped = true;
    node.table.lock().expect("table").add(node_b());
    (node, handle, rt)
}

fn ticks(node: &mut DhtNode, count: u64) {
    (0..count).for_each(|_| node.handle_tick());
}

fn pings(node: &DhtNode) -> usize {
    node.standalone_tids.len()
}

#[tokio::test]
async fn own_timers_ping_and_refresh_on_the_tick() {
    let (mut node, _handle, _rt) = node().await;
    ticks(&mut node, PING_TICKS);
    assert_eq!(pings(&node), 1);
    ticks(&mut node, REFRESH_TICKS - PING_TICKS);
    assert_eq!(node.active_queries.len(), 1);
}

#[tokio::test]
async fn on_the_beat_the_ticks_send_nothing_and_the_beat_sends_it_once() {
    let (mut node, handle, _rt) = node().await;
    handle.set_on_beat(true);
    ticks(&mut node, REFRESH_TICKS);
    assert_eq!((pings(&node), node.active_queries.len()), (0, 0));
    node.handle_beat();
    assert_eq!((pings(&node), node.active_queries.len()), (1, 1));
    node.active_queries.clear();
    // The next table pings are due at tick 64.
    ticks(&mut node, 3);
    node.handle_beat();
    assert_eq!((pings(&node), node.active_queries.len()), (1, 0));
}

#[tokio::test]
async fn what_was_due_goes_out_on_the_tick_after_the_beat_is_off() {
    let (mut node, handle, _rt) = node().await;
    handle.set_on_beat(true);
    ticks(&mut node, PING_TICKS);
    handle.set_on_beat(false);
    ticks(&mut node, 1);
    assert_eq!(pings(&node), 1);
}

#[tokio::test]
async fn a_beat_of_a_suspended_node_sends_nothing() {
    let (mut node, handle, _rt) = node().await;
    handle.set_on_beat(true);
    ticks(&mut node, PING_TICKS);
    node.suspended
        .store(true, std::sync::atomic::Ordering::SeqCst);
    node.handle_beat();
    assert_eq!(pings(&node), 0);
}

#[tokio::test]
async fn an_empty_table_is_refreshed_once() {
    let (mut node, _handle, _rt) = node().await;
    node.table.lock().expect("table").remove(&b_id());
    node.tick = PING_TICKS - 1;
    node.refresh_ticks = 1;
    node.handle_tick();
    assert_eq!((pings(&node), node.active_queries.len()), (0, 1));
}

#[tokio::test]
async fn an_empty_table_is_refreshed_when_its_pings_are_due() {
    let (mut node, _handle, _rt) = node().await;
    node.table.lock().expect("table").remove(&b_id());
    ticks(&mut node, PING_TICKS);
    assert_eq!((pings(&node), node.active_queries.len()), (0, 1));
}

/// The loop of the node reads the beat: the ping goes out without a tick that is due.
#[tokio::test]
async fn the_loop_of_the_node_answers_a_beat() {
    let (mut node, handle, _rt) = node().await;
    let peer = UdpSocket::bind("127.0.0.1:0").await.expect("socket");
    let mut entry = node_b();
    entry.port = peer.local_addr().expect("address").port();
    entry.id = peer_id(&entry.host, entry.port);
    {
        let mut table = node.table.lock().expect("table");
        table.remove(&b_id());
        table.add(entry);
    }
    handle.set_on_beat(true);
    ticks(&mut node, PING_TICKS);
    let _loop = tokio::spawn(node.run());
    let early = timeout(Duration::from_millis(400), next_ping(&peer)).await;
    assert!(early.is_err(), "a ping before the beat");
    handle.beat();
    let ping = timeout(Duration::from_secs(2), next_ping(&peer)).await;
    assert!(ping.is_ok(), "no ping after the beat");
}

/// Waits for a table ping; skips the search packets of the bootstrap.
async fn next_ping(peer: &UdpSocket) {
    let mut buf = [0u8; 1500];
    loop {
        let (len, _) = peer.recv_from(&mut buf).await.expect("packet");
        let request = match decode_message(&buf[..len]).expect("message") {
            Message::Request(request) => request,
            Message::Response(_) => continue,
        };
        if request.command == CMD_PING {
            return;
        }
    }
}
