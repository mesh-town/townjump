//! The announced relay keeps its record and its NAT mappings: pings to the holders, early
//! announce, retry of the first announce, and the end of the pings with the service.
// JS: hyperdht/lib/announcer.js

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use libudx::UdxRuntime;
use tokio::sync::mpsc;

use crate::crypto::hash;
use crate::hyperdht::{KeyPair, ServerEvent};
use crate::relay_service::test_net::{NetShape, RelayNet, relay_net, relay_net_shaped};
use crate::relay_service::{RelayServiceConfig, RelayServiceHandle, run_relay_server};
use crate::server::{Server, ServerOpts};

use super::listen_until_announced;

/// Longer than two ping periods of the server.
const QUIET: Duration = Duration::from_secs(7);

#[tokio::test(flavor = "multi_thread")]
async fn announced_relay_pings_its_holders() {
    // given: an announced relay
    let n = relay_net(RelayServiceConfig::default()).await;
    let holders = holders_of(service(&n)).await;
    assert_eq!(holders.len(), 3, "the record is on three nodes");

    // when: two windows of 5 s pass
    let start = Instant::now();
    tokio::time::sleep(Duration::from_secs(10)).await;

    // then: each holder answered a ping in each window
    let middle = start + Duration::from_secs(5);
    let end = start + Duration::from_secs(10);
    for port in holders {
        let pings = Server::pings_to(port);
        for (from, to) in [(start, middle), (middle, end)] {
            assert!(
                pings.iter().any(|(at, ok)| *ok && *at > from && *at <= to),
                "node {port} got no ping for 5 s"
            );
        }
    }
    n.service.expect("service handle").close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lost_holders_bring_an_early_announce() {
    // given: an announced relay on a network with spare nodes
    let shape = NetShape {
        holders: Some(8),
        ..NetShape::default()
    };
    let n = relay_net_shaped(RelayServiceConfig::default(), shape).await;
    let lost = holders_of(service(&n)).await;

    // when: the nodes that hold the record stop answering
    for node in &n.holders {
        let port = node.handle.local_port().await.expect("port");
        if lost.contains(&port) {
            node.handle.suspend().await.expect("suspend");
        }
    }

    // then: other nodes get the record, long before the periodic announce
    let start = Instant::now();
    loop {
        let now = holders_of(service(&n)).await;
        if !now.is_empty() && now.is_disjoint(&lost) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "no early announce"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(found(&n).await, "the relay is found on the new nodes");
    n.service.expect("service handle").close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_first_announce_is_retried() {
    // given: a relay whose node cannot announce (suspended), with a short retry
    let config = RelayServiceConfig {
        announce_retry: Duration::from_millis(300),
        ..RelayServiceConfig::default()
    };
    let shape = NetShape {
        relay_suspended: true,
        ..NetShape::default()
    };
    let n = relay_net_shaped(config, shape).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!found(&n).await, "the first announce cannot succeed");

    // when: the node works again, the service is not restarted
    n.relay_node.handle.resume().await.expect("resume");

    // then: the relay is found
    let start = Instant::now();
    while !found(&n).await {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the announce was never retried"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    n.service.expect("service handle").close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unannounced_relay_sends_no_pings() {
    // given: a relay that does not announce itself
    let config = RelayServiceConfig {
        announce: false,
        ..RelayServiceConfig::default()
    };
    let start = Instant::now();
    let n = relay_net(config).await;

    // when: longer than two ping periods passes
    tokio::time::sleep(QUIET).await;

    // then: no record and no pings
    assert!(!found(&n).await, "there is no record");
    assert!(service(&n).server_relays().await.is_empty());
    for node in &n.holders {
        let port = node.handle.local_port().await.expect("port");
        let pinged = Server::pings_to(port).iter().any(|(at, _)| *at > start);
        assert!(!pinged, "node {port} got a ping");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_on_the_beat_pings_its_holders_only_on_a_beat() {
    // given: a relay that pings its holders, then its node goes on the beat
    let n = relay_net(RelayServiceConfig::default()).await;
    let holders = pinged_holders(service(&n)).await;
    let dht = n.relay_node.handle.dht();
    dht.set_on_beat(true);

    // then: no ping without a beat
    assert_no_more_pings(&holders).await;

    // when: one beat comes
    let beat = Instant::now();
    dht.beat();

    // then: each holder answers one ping
    tokio::time::sleep(Duration::from_secs(1)).await;
    for port in &holders {
        let pings = Server::pings_to(*port);
        let answered = pings.iter().filter(|(at, ok)| *ok && *at > beat).count();
        assert_eq!(answered, 1, "pings to node {port} after the beat");
    }
    n.service.expect("service handle").close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn close_ends_the_pings() {
    // given: a relay that pings its holders
    let mut n = relay_net(RelayServiceConfig::default()).await;
    let service = n.service.take().expect("service handle");
    let holders = pinged_holders(&service).await;

    // when: it is closed
    service.close().await;

    // then
    assert_no_more_pings(&holders).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drop_ends_the_pings() {
    // given: a relay that pings its holders
    let mut n = relay_net(RelayServiceConfig::default()).await;
    let service = n.service.take().expect("service handle");
    let holders = pinged_holders(&service).await;

    // when: the handle is dropped without close
    drop(service);

    // then
    assert_no_more_pings(&holders).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dead_node_ends_the_pings() {
    // given: a second relay service whose node events the test owns
    let n = relay_net(RelayServiceConfig::default()).await;
    let (events, feed) = mpsc::unbounded_channel::<ServerEvent>();
    let (_stats, service) = run_relay_server(
        n.a.rt.handle(),
        n.a.handle.clone(),
        KeyPair::generate(),
        feed,
        RelayServiceConfig::default(),
    );
    let holders = pinged_holders(&service).await;
    // The first relay shares the holders: stop its pings.
    drop(n.service);

    // when: the node's events end, the handle stays
    drop(events);

    // then
    assert_no_more_pings(&holders).await;
    assert!(service.is_finished());
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_or_listening_server_ends_the_retry() {
    // given: one server that listens already and one that is closed
    let config = RelayServiceConfig {
        announce: false,
        ..RelayServiceConfig::default()
    };
    let n = relay_net(config).await;
    let listening = bare_server(&n);
    listening
        .listen_unannounced(KeyPair::generate())
        .expect("listen");
    let closed = bare_server(&n);
    closed.close().await.expect("close");

    for server in [listening, closed] {
        // when: the relay tries to announce through it
        let tries = listen_until_announced(&server, KeyPair::generate(), Duration::ZERO);

        // then: it gives up
        let ended = tokio::time::timeout(Duration::from_secs(2), tries).await;
        assert!(ended.is_ok(), "the retry goes on");
    }
}

fn bare_server(n: &RelayNet) -> Arc<Server> {
    let (_events, feed) = mpsc::unbounded_channel::<ServerEvent>();
    let rt = UdxRuntime::shared(n.a.rt.handle());
    let (server, _incoming) = Server::new(n.a.handle.clone(), feed, rt, ServerOpts::default());
    Arc::new(server)
}

fn service(n: &RelayNet) -> &RelayServiceHandle {
    n.service.as_ref().expect("service handle")
}

async fn found(n: &RelayNet) -> bool {
    matches!(n.a.handle.find_peer(hash(&n.relay_pk)).await, Ok(Some(_)))
}

async fn holders_of(service: &RelayServiceHandle) -> HashSet<u16> {
    let relays = service.server_relays().await;
    relays.iter().map(|r| r.relay_address.port).collect()
}

/// The holders of the record, once each of them got a ping (20 s at most).
async fn pinged_holders(service: &RelayServiceHandle) -> HashSet<u16> {
    let start = Instant::now();
    loop {
        let holders = holders_of(service).await;
        if !holders.is_empty() && holders.iter().all(|p| !Server::pings_to(*p).is_empty()) {
            return holders;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no pings");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// No ping reaches `holders` for two periods (after 1 s for the pings already sent).
async fn assert_no_more_pings(holders: &HashSet<u16>) {
    tokio::time::sleep(Duration::from_secs(1)).await;
    let since = Instant::now();
    tokio::time::sleep(QUIET).await;
    for port in holders {
        assert!(
            Server::pings_to(*port).iter().all(|(at, _)| *at < since),
            "the pings to {port} did not end"
        );
    }
}
