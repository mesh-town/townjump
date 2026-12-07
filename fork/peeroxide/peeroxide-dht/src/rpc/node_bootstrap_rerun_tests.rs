// JS: dht-rpc/index.js
//! Tests for resolving bootstrap host names again on short queries (`bootstrap_names.rs`).
//! Helpers come from `node_bootstrap_tests.rs`; results of resolution are fed by hand (no real DNS).

use std::time::Duration;

use super::super::bootstrap_names::RERESOLVE_INTERVAL;
use super::tests::{Rig, UNRESOLVED, boot_addr, fill_table, rig, user_query};
use crate::routing_table::K;

const NEW_ADDR: &str = "127.0.0.1:9101";

/// A node whose name `UNRESOLVED` has just resolved to `boot_addr()`, with no query running.
async fn resolved_rig() -> Rig {
    let mut r = rig(&[UNRESOLVED]).await;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(boot_addr()))]);
    r
}

#[tokio::test(start_paused = true)]
async fn a_resolved_name_is_resolved_again_after_the_interval() {
    let mut r = resolved_rig().await;
    tokio::time::advance(RERESOLVE_INTERVAL).await;
    user_query(&mut r.node);
    assert!(r.node.bootstrap_resolving);
}

#[tokio::test(start_paused = true)]
async fn a_name_resolved_at_start_is_resolved_again_after_the_interval() {
    let mut r = rig(&["localhost:9100"]).await;
    assert_eq!(r.node.config.bootstrap, [boot_addr()]);
    tokio::time::advance(RERESOLVE_INTERVAL).await;
    user_query(&mut r.node);
    assert!(r.node.bootstrap_resolving);
}

#[tokio::test(start_paused = true)]
async fn a_resolved_name_is_not_resolved_again_inside_the_interval() {
    let mut r = resolved_rig().await;
    tokio::time::advance(RERESOLVE_INTERVAL - Duration::from_secs(1)).await;
    user_query(&mut r.node);
    assert!(!r.node.bootstrap_resolving);
}

#[tokio::test(start_paused = true)]
async fn a_changed_address_replaces_the_old_one() {
    let mut r = resolved_rig().await;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(NEW_ADDR.into()))]);
    assert_eq!(r.node.config.bootstrap, [NEW_ADDR]);
}

#[tokio::test(start_paused = true)]
async fn a_shared_old_address_stays_for_the_other_name() {
    let mut r = rig(&[UNRESOLVED, "other.invalid:9100"]).await;
    let both = vec![
        (UNRESOLVED.into(), Some(boot_addr())),
        ("other.invalid:9100".into(), Some(boot_addr())),
    ];
    r.node.handle_bootstrap_resolved(both);
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(NEW_ADDR.into()))]);
    assert_eq!(r.node.config.bootstrap, [boot_addr(), NEW_ADDR.to_string()]);
}

#[tokio::test(start_paused = true)]
async fn a_literal_next_to_a_name_keeps_its_address() {
    let mut r = rig(&[&boot_addr(), UNRESOLVED]).await;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(boot_addr()))]);
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(NEW_ADDR.into()))]);
    assert_eq!(r.node.config.bootstrap, [boot_addr(), NEW_ADDR.to_string()]);
}

#[tokio::test(start_paused = true)]
async fn a_failed_re_resolution_keeps_the_old_address() {
    let mut r = resolved_rig().await;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), None)]);
    assert_eq!(r.node.config.bootstrap, [boot_addr()]);
}

#[tokio::test(start_paused = true)]
async fn a_literal_ip_is_never_resolved_again() {
    let mut r = rig(&[&boot_addr()]).await;
    tokio::time::advance(RERESOLVE_INTERVAL * 2).await;
    user_query(&mut r.node);
    assert!(!r.node.bootstrap_resolving);
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_address_does_not_trigger_a_refresh() {
    let mut r = resolved_rig().await;
    r.node.bootstrapped = true;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(boot_addr()))]);
    assert!(r.node.tid_to_query.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_changed_address_triggers_a_refresh_with_an_empty_table() {
    let mut r = resolved_rig().await;
    r.node.bootstrapped = true;
    r.node
        .handle_bootstrap_resolved(vec![(UNRESOLVED.into(), Some(NEW_ADDR.into()))]);
    assert_eq!(r.node.tid_to_query.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_leaves_the_names_alone() {
    let mut r = resolved_rig().await;
    fill_table(&r.node, 9200..9200 + K as u16);
    tokio::time::advance(RERESOLVE_INTERVAL).await;
    user_query(&mut r.node);
    assert!(!r.node.bootstrap_resolving);
}
