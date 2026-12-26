//! A peer behind a random NAT can name one host and use another one.

use libudx::UdxRuntime;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::{Duration, timeout};

use super::*;
use crate::holepuncher::HolepunchEvent;
use crate::hyperdht_messages::FIREWALL_CONSISTENT;
use crate::socket_pool::SocketPool;

// Documentation hosts: no probe reaches them.
const VERIFIED: &str = "192.0.2.7";
const OTHER: &str = "198.51.100.9";

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

fn address(host: &str, verified: bool) -> RemoteAddress {
    RemoteAddress {
        host: host.into(),
        port: 0,
        verified,
    }
}

struct Caller {
    puncher: Holepuncher,
    pool: SocketPool,
    rt: UdxRuntime,
    events: UnboundedReceiver<HolepunchEvent>,
}

/// The calling side behind a CONSISTENT NAT.
async fn caller() -> Caller {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, events) = mpsc::unbounded_channel();
    let mut puncher = Holepuncher::new(&pool, &rt, true, true, FIREWALL_RANDOM, tx)
        .await
        .expect("puncher");
    puncher.nat.firewall = FIREWALL_CONSISTENT;
    Caller {
        puncher,
        pool,
        rt,
        events,
    }
}

fn listed(p: &Holepuncher) -> Vec<(&str, u16, bool)> {
    let addresses = p.remote_addresses.iter();
    addresses
        .map(|a| (a.host.as_str(), a.port, a.verified))
        .collect()
}

async fn loopback_socket() -> (UdpSocket, u16) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let port = socket.local_addr().expect("addr").port();
    (socket, port)
}

#[tokio::test(start_paused = true)]
async fn a_random_peer_that_names_another_host_is_still_punched() {
    let mut c = caller().await;
    let named = [peer(OTHER, 0)];
    c.puncher
        .update_remote(true, FIREWALL_RANDOM, &named, Some(VERIFIED));
    let targets = random_targets(&c.puncher.remote_addresses, |_| true);
    assert_eq!(targets, [VERIFIED, OTHER]);
    assert!(c.puncher.punch(&c.pool, &c.rt).await);
}

#[tokio::test]
async fn a_verified_host_stays_verified_in_the_next_round() {
    let mut c = caller().await;
    let p = &mut c.puncher;
    p.update_remote(true, FIREWALL_RANDOM, &[peer(OTHER, 0)], Some(VERIFIED));
    p.update_remote(true, FIREWALL_RANDOM, &[peer(OTHER, 0)], None);
    assert_eq!(listed(p), [(OTHER, 0, false), (VERIFIED, 0, true)]);
}

#[tokio::test]
async fn a_consistent_peer_gets_no_extra_address() {
    let mut c = caller().await;
    let named = [peer(OTHER, 4000)];
    c.puncher
        .update_remote(true, FIREWALL_CONSISTENT, &named, Some(VERIFIED));
    assert_eq!(listed(&c.puncher), [(OTHER, 4000, false)]);
}

#[test]
fn random_targets_take_two_unverified_hosts_at_most() {
    let hosts = ["9.9.9.1", "9.9.9.2", "9.9.9.3"];
    let mut list = vec![address("9.9.9.1", false)];
    list.extend(hosts.iter().map(|h| address(h, false)));
    list.push(address("8.8.8.8", true));
    let targets = random_targets(&list, is_public_host);
    assert_eq!(targets, ["8.8.8.8", "9.9.9.1", "9.9.9.2"]);
}

#[test]
fn random_targets_take_two_verified_hosts_at_most() {
    let mut list: Vec<_> = ["8.8.8.1", "8.8.8.2", "8.8.8.3"]
        .map(|h| address(h, true))
        .into();
    list.push(address("9.9.9.9", false));
    let targets = random_targets(&list, is_public_host);
    assert_eq!(targets, ["8.8.8.1", "8.8.8.2", "9.9.9.9"]);
}

#[tokio::test]
async fn the_host_verified_last_is_kept() {
    let mut c = caller().await;
    let p = &mut c.puncher;
    for verified in ["203.0.113.1", "203.0.113.2", "203.0.113.3"] {
        p.update_remote(true, FIREWALL_RANDOM, &[peer(OTHER, 0)], Some(verified));
    }
    let last = [("203.0.113.3", 0, true), ("203.0.113.2", 0, true)];
    assert_eq!(listed(p), [(OTHER, 0, false), last[0], last[1]]);
}

#[tokio::test]
async fn a_named_verified_host_is_listed_once() {
    let mut c = caller().await;
    let p = &mut c.puncher;
    for _ in 0..2 {
        p.update_remote(true, FIREWALL_RANDOM, &[peer(VERIFIED, 0)], Some(VERIFIED));
    }
    assert_eq!(listed(p), [(VERIFIED, 0, true)]);
}

#[tokio::test]
async fn random_targets_skip_private_hosts() {
    let mut c = caller().await;
    let hosts = [
        "192.168.1.5",
        "127.0.0.1",
        "169.254.1.1",
        "224.0.0.1",
        "255.255.255.255",
        "0.0.0.0",
    ];
    let named: Vec<Ipv4Peer> = hosts.iter().map(|h| peer(h, 0)).collect();
    c.puncher
        .update_remote(true, FIREWALL_RANDOM, &named, Some("8.8.8.8"));
    assert_eq!(c.puncher.probe_targets(), ["8.8.8.8"]);
}

#[tokio::test]
async fn no_verified_host_no_random_punch() {
    let mut c = caller().await;
    let (socket, port) = loopback_socket().await;
    c.puncher.loopback_peer = Some(port);
    let named = [peer("127.0.0.1", 0), peer(OTHER, 0)];
    c.puncher.update_remote(true, FIREWALL_RANDOM, &named, None);
    assert!(!c.puncher.punch(&c.pool, &c.rt).await);
    let mut buf = [0; 8];
    let probe = timeout(Duration::from_millis(200), socket.recv_from(&mut buf));
    assert!(probe.await.is_err(), "a probe was sent");
}

#[tokio::test]
async fn a_peer_that_answers_from_an_unverified_host_connects() {
    let mut c = caller().await;
    let (socket, port) = loopback_socket().await;
    c.puncher.loopback_peer = Some(port);
    let named = [peer("127.0.0.1", 0)];
    c.puncher
        .update_remote(true, FIREWALL_RANDOM, &named, Some(VERIFIED));
    // As behind a NAT, the peer answers only a probe that reached it.
    let answer = tokio::spawn(async move {
        let mut buf = [0; 8];
        let (_, from) = socket.recv_from(&mut buf).await.expect("probe");
        socket.send_to(&[0], from).await.expect("answer");
    });
    let punch = c.puncher.punch(&c.pool, &c.rt);
    let connected = timeout(Duration::from_secs(10), async {
        tokio::pin!(punch);
        tokio::select! {
            event = c.events.recv() => event,
            _ = &mut punch => c.events.try_recv().ok(),
        }
    });
    let Ok(Some(HolepunchEvent::Connected { addr, .. })) = connected.await else {
        panic!("no connection");
    };
    assert_eq!(addr.port(), port);
    answer.abort();
}
