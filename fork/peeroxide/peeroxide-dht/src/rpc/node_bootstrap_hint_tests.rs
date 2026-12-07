// JS: dht-rpc/index.js
//! Tests for `ip@host` bootstrap strings: the IP joins the list at start, the first round checks it.
//! The ping is a stub; `localhost` resolves to `127.0.0.1`, `example.invalid` does not resolve.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;

use super::super::command::DhtCommand;
use super::super::types::{DhtError, PingResponse};
use super::resolve_each;
use super::tests::rig;
use crate::messages::Ipv4Peer;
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

/// Waits for the next command the first round sends to the (test-owned) actor channel.
async fn next_ping(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<DhtCommand>,
) -> (String, u16, oneshot::Sender<Result<PingResponse, DhtError>>) {
    let cmd = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("a ping command in time")
        .expect("channel open");
    match cmd {
        DhtCommand::Ping {
            host,
            port,
            reply_tx,
        } => (host, port, reply_tx),
        _ => panic!("expected a ping command"),
    }
}

#[tokio::test]
async fn the_first_round_pings_the_hint_through_the_actor() {
    let mut r = rig(&["10.9.0.1@example.invalid:9100", "10.9.0.2@localhost:9100"]).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DhtCommand>();
    r.node.cmd_tx_weak = tx.downgrade();
    r.node.retry_unresolved_bootstrap();

    // the first hint answers; the second one times out
    let (host, port, reply) = next_ping(&mut rx).await;
    assert_eq!((host.as_str(), port), ("10.9.0.1", 9100));
    let answer = PingResponse {
        from: Ipv4Peer {
            host: host.clone(),
            port,
        },
        id: None,
        rtt: Duration::from_millis(1),
        to: None,
        closer_nodes: Vec::new(),
    };
    let _ = reply.send(Ok(answer));
    let (host, port, reply) = next_ping(&mut rx).await;
    assert_eq!((host.as_str(), port), ("10.9.0.2", 9100));
    let _ = reply.send(Err(DhtError::RequestFailed("timeout".into())));

    let done = tokio::time::timeout(Duration::from_secs(5), r.node.bootstrap_resolved_rx.recv())
        .await
        .expect("the round ends")
        .expect("channel open");
    r.node.handle_bootstrap_resolved(done);
    assert_eq!(r.node.config.bootstrap, ["10.9.0.1:9100", "127.0.0.1:9100"]);
    assert!(r.node.bootstrap_hinted.is_empty());

    // nothing is due, so the next call sends no ping
    r.node.retry_unresolved_bootstrap();
    assert!(!r.node.bootstrap_resolving);
    let quiet = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await;
    assert!(quiet.is_err(), "no new command expected");
}
