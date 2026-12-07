// JS: dht-rpc/index.js
//! Tests for `ip@host` bootstrap strings: the IP joins the list at start, the first round checks it.
//! The ping is a stub; `localhost` resolves to `127.0.0.1`, `example.invalid` does not resolve.

use std::sync::Arc;

use super::resolve_each;
use super::tests::rig;
use crate::query::Pinger;

const HINT: &str = "10.9.0.1:9100";

fn pinger(up: bool) -> Pinger {
    Arc::new(move |_, _| Box::pin(async move { up }))
}

/// Runs the first background round by hand, with the given ping result.
async fn first_round(raw: &str, up: bool) -> Vec<String> {
    let mut r = rig(&[raw]).await;
    let hinted = r.node.bootstrap_hinted.clone();
    let done = resolve_each(&hinted, pinger(up)).await;
    r.node.handle_bootstrap_resolved(done);
    r.node.config.bootstrap.clone()
}

#[tokio::test]
async fn the_default_ip_at_host_list_is_used_at_once() {
    let r = rig(&["10.9.0.1@localhost:9100", "10.9.0.2@example.invalid:9100"]).await;
    assert_eq!(r.node.config.bootstrap, [HINT, "10.9.0.2:9100"]);
    assert!(r.node.bootstrap_unresolved.is_empty());
}

#[tokio::test]
async fn a_suggested_ip_that_answers_stays() {
    assert_eq!(
        first_round("10.9.0.1@example.invalid:9100", true).await,
        [HINT]
    );
}

#[tokio::test]
async fn a_silent_suggested_ip_is_replaced_by_the_host_address() {
    let list = first_round("10.9.0.1@localhost:9100", false).await;
    assert_eq!(list, ["127.0.0.1:9100"]);
}

#[tokio::test]
async fn a_silent_suggested_ip_and_an_unresolvable_host_keep_the_suggested_ip() {
    let list = first_round("10.9.0.1@example.invalid:9100", false).await;
    assert_eq!(list, [HINT]);
}
