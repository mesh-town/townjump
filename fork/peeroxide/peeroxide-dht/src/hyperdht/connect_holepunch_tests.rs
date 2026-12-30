//! Tests for [`super`] (client holepunch rounds).

use std::sync::Arc;
use std::time::Duration;

use libudx::{Datagram, UdxRuntime, UdxSocket};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

use crate::hyperdht::config::HyperDhtConfig;
use crate::hyperdht::connect_fast_open::add_probe_sample;
use crate::hyperdht::connect_hang_up::OnDrop;
use crate::hyperdht::connection::ConnectResult;
use crate::hyperdht::handle::HyperDhtHandle;
use crate::hyperdht::types::HyperDhtError;
use crate::hyperdht_messages::{
    ERROR_ABORTED, ERROR_NONE, FIREWALL_CONSISTENT, HolepunchInfo, HolepunchMessage,
    HolepunchPayload, MODE_REPLY, NoisePayload,
};
use crate::messages::{Ipv4Peer, Message, Response};
use crate::noise_wrap::NoiseWrapResult;
use crate::rpc::DhtConfig;
use crate::rpc::ResponseData;
use crate::secure_payload::SecurePayload;

type Rounds = JoinHandle<Result<ConnectResult, HyperDhtError>>;

struct Harness {
    runtime: Arc<UdxRuntime>,
    handle: HyperDhtHandle,
    hole: tokio::net::UdpSocket,
    relay_sock: UdxSocket,
    relay_rx: UnboundedReceiver<Datagram>,
    relay: Ipv4Peer,
}

/// Node without bootstrap, a black hole in its table, and a bare socket standing in for the relay.
async fn harness() -> Harness {
    harness_with(true).await
}

/// As [`harness`]; `seed_hole = false` leaves the routing table empty: sampling ends at once.
async fn harness_with(seed_hole: bool) -> Harness {
    let runtime = Arc::new(UdxRuntime::new().expect("runtime"));
    let cfg = HyperDhtConfig {
        dht: DhtConfig {
            bootstrap: vec![],
            host: "127.0.0.1".to_string(),
            ephemeral: Some(true),
            firewalled: true,
            ..DhtConfig::default()
        },
        ..HyperDhtConfig::default()
    };
    let (_task, handle, _events) = crate::hyperdht::node::spawn(&runtime, cfg)
        .await
        .expect("spawn hyperdht");

    // Black hole in the routing table: the sampler's ping never gets an answer (2 s timeout).
    let hole = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("hole");
    if seed_hole {
        handle.dht.insert_node_for_test(crate::routing_table::Node {
            id: rand::random(),
            host: "127.0.0.1".to_string(),
            port: hole.local_addr().unwrap().port(),
            token: None,
            added_tick: 0,
            seen_tick: 0,
            pinged_tick: 0,
            down_hints: 0,
        });
    }

    // Bare socket stands in for the relay: a pool socket would drop requests.
    let relay_sock = runtime.create_socket().await.expect("socket");
    relay_sock
        .bind("127.0.0.1:0".parse().unwrap())
        .await
        .expect("bind");
    let relay_addr = relay_sock.local_addr().await.expect("relay addr");
    let relay_rx = relay_sock.recv_start().expect("recv_start");
    let relay = Ipv4Peer {
        host: "127.0.0.1".into(),
        port: relay_addr.port(),
    };
    Harness {
        runtime,
        handle,
        hole,
        relay_sock,
        relay_rx,
        relay,
    }
}

fn nw_result() -> NoiseWrapResult {
    NoiseWrapResult {
        is_initiator: true,
        remote_public_key: [1; 32],
        holepunch_secret: [7; 32],
        handshake_hash: [0; 64],
        tx: [0; 32],
        rx: [0; 32],
    }
}

fn remote_payload() -> NoisePayload {
    NoisePayload {
        version: 1,
        error: 0,
        firewall: FIREWALL_CONSISTENT,
        holepunch: Some(HolepunchInfo {
            id: 1,
            relays: vec![],
        }),
        addresses4: vec![],
        addresses6: vec![],
        udx: None,
        secret_stream: None,
        relay_through: None,
        relay_addresses: None,
    }
}

/// Starts the rounds; open_session goes to the server's puzzle address: the same bare socket.
fn start_rounds(h: &Harness) -> Rounds {
    start_rounds_with(h, OnDrop::TellPeer)
}

fn start_rounds_with(h: &Harness, on_drop: OnDrop) -> Rounds {
    let handle = h.handle.clone();
    let relay = h.relay.clone();
    let runtime = Arc::clone(&h.runtime);
    let (nw, payload) = (nw_result(), remote_payload());
    tokio::spawn(async move {
        handle
            .run_holepunch_rounds(
                &nw, &payload, &relay, &[9; 32], &relay, &runtime, 1, None, on_drop,
            )
            .await
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_is_sent_before_sampling_ends() {
    let mut h = harness().await;
    let rounds = start_rounds(&h);

    // One shared deadline for both datagrams; below the ~1 s the black-hole ping takes to fail.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    let first = tokio::time::timeout_at(deadline, h.relay_rx.recv()).await;
    let second = tokio::time::timeout_at(deadline, h.relay_rx.recv()).await;
    rounds.abort();
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);

    let first = first
        .expect("open_session packet within 800 ms")
        .expect("lane open");
    let second = second
        .expect("probe request within 800 ms, before sampling ends")
        .expect("lane open");
    assert_eq!(first.data.len(), 1);
    assert!(second.data.len() > 1);
}

/// Silent relay; after the probe request the server's 1-byte packet reaches the client socket.
async fn silent_relay_then_packet(h: &mut Harness) -> Rounds {
    let rounds = start_rounds(h);
    let first = h.relay_rx.recv().await.expect("open_session packet");
    assert_eq!(first.data.len(), 1);
    let second = h.relay_rx.recv().await.expect("probe request");
    assert!(second.data.len() > 1);
    h.relay_sock
        .send_to(&[0], second.addr)
        .expect("server packet");
    rounds
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_while_the_relay_is_silent_ends_the_rounds() {
    let mut h = harness().await;
    let rounds = silent_relay_then_packet(&mut h).await;

    // A naive implementation waits for the relay's reply: `Err` after ~4 s of retries.
    let result = tokio::time::timeout(Duration::from_secs(2), rounds)
        .await
        .expect("rounds end within 2 s of the packet")
        .expect("task");
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);

    let result = result.expect("punched");
    assert_eq!(result.server_address.port, h.relay.port);
}

/// Slow (1.3 s, one real retry interval): pins the drop-cancels-the-request decision.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cancelled_probe_request_is_not_retried() {
    let mut h = harness().await;
    let rounds = silent_relay_then_packet(&mut h).await;
    let result = tokio::time::timeout(Duration::from_secs(2), rounds)
        .await
        .expect("rounds end within 2 s of the packet")
        .expect("task");
    assert!(result.is_ok());

    tokio::time::sleep(Duration::from_millis(1300)).await;
    let mut retried = false;
    while let Ok(d) = h.relay_rx.try_recv() {
        retried |= d.data.len() > 1;
    }
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);
    assert!(!retried, "request was repeated after Connected");
}

/// Fields of the relay's reply to the final request (`punching = None`: echo the request's flag).
#[derive(Clone)]
struct FinalReply {
    error: u64,
    /// NAT type of the peer in every reply.
    firewall: u64,
    punching: Option<bool>,
    addresses: Option<Vec<Ipv4Peer>>,
    /// Answer the final request with a bare 1-byte packet (no reply): the peer's probe arrives instead.
    byte_instead: bool,
}

impl Default for FinalReply {
    fn default() -> Self {
        Self {
            error: ERROR_NONE,
            firewall: FIREWALL_CONSISTENT,
            punching: None,
            byte_instead: false,
            addresses: Some(vec![Ipv4Peer {
                host: "127.0.0.1".into(),
                port: 9,
            }]),
        }
    }
}

/// One scripted reply of the relay: the holepunch payload is encrypted as the server would do it.
fn relay_reply(request: &Datagram, final_reply: &FinalReply) -> Option<Vec<u8>> {
    let Ok(Message::Request(req)) = crate::messages::decode_message(&request.data) else {
        return None;
    };
    let msg =
        crate::hyperdht_messages::decode_holepunch_msg_from_bytes(req.value.as_deref()?).ok()?;
    let sp = SecurePayload::new(nw_result().holepunch_secret);
    let asked = sp.decrypt(&msg.payload).ok()?;
    if asked.punching && final_reply.byte_instead {
        return Some(vec![0]);
    }
    let reply = HolepunchPayload {
        error: if asked.punching {
            final_reply.error
        } else {
            ERROR_NONE
        },
        firewall: final_reply.firewall,
        round: asked.round,
        connected: false,
        punching: final_reply.punching.unwrap_or(asked.punching),
        addresses: if asked.punching {
            final_reply.addresses.clone()
        } else {
            FinalReply::default().addresses
        },
        remote_address: None,
        token: Some([3; 32]),
        remote_token: asked.token,
    };
    let value = crate::hyperdht_messages::encode_holepunch_msg_to_bytes(&HolepunchMessage {
        mode: MODE_REPLY,
        id: msg.id,
        payload: sp.encrypt(&reply).ok()?,
        peer_address: None,
    })
    .ok()?;
    crate::messages::encode_response_to_bytes(&Response {
        tid: req.tid,
        to: Ipv4Peer {
            host: request.addr.ip().to_string(),
            port: request.addr.port(),
        },
        id: None,
        token: None,
        closer_nodes: vec![],
        error: 0,
        value: Some(value),
    })
    .ok()
}

/// The relay answers every probe with a verified, consistent reply and the final request with `final_error`.
fn run_scripted_relay(h: &mut Harness, final_error: u64) -> JoinHandle<()> {
    let reply = FinalReply {
        error: final_error,
        ..FinalReply::default()
    };
    run_scripted_relay_with(h, reply)
}

fn run_scripted_relay_with(h: &mut Harness, final_reply: FinalReply) -> JoinHandle<()> {
    let mut rx = std::mem::replace(&mut h.relay_rx, tokio::sync::mpsc::unbounded_channel().1);
    let sock = h.relay_sock.clone();
    tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            if d.data.len() > 1
                && let Some(bytes) = relay_reply(&d, &final_reply)
            {
                let _ = sock.send_to(&bytes, d.addr);
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn holepunch_final_aborted_reply_gives_holepunch_aborted() {
    let mut h = harness_with(false).await;
    let relay_task = run_scripted_relay(&mut h, ERROR_ABORTED);
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(5), start_rounds(&h))
        .await
        .expect("rounds end within 5 s")
        .expect("task");
    let elapsed = started.elapsed();
    relay_task.abort();
    let _ = h.handle.dht.destroy().await;
    drop(h.hole);

    assert!(
        matches!(result, Err(HyperDhtError::HolepunchAborted)),
        "got {:?}",
        result.map(|_| ())
    );
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
}

/// The probe reply feeds NAT with `to` (our address as the relay saw it), not with the server's `peer_address`.
#[test]
fn holepunch_records_to_in_samples_full_when_it_differs_from_peer_address() {
    let relay = Ipv4Peer {
        host: "10.0.0.1".into(),
        port: 1,
    };
    let server_addr = Ipv4Peer {
        host: "203.0.113.9".into(),
        port: 7000,
    };
    let seen_as = Ipv4Peer {
        host: "198.51.100.5".into(),
        port: 4000,
    };
    let reply = crate::hyperdht_messages::encode_holepunch_msg_to_bytes(&HolepunchMessage {
        mode: MODE_REPLY,
        id: 1,
        payload: vec![0],
        peer_address: Some(server_addr.clone()),
    })
    .unwrap();
    let verified = crate::router::Router::new()
        .validate_holepunch_reply(&reply, &relay, &relay, &relay)
        .unwrap();
    assert_eq!(verified.peer_address, server_addr);

    let resp = ResponseData {
        from: relay.clone(),
        id: None,
        token: None,
        closer_nodes: vec![],
        error: 0,
        value: None,
        rtt: Duration::from_millis(1),
        to: Some(seen_as.clone()),
    };
    let mut nat = crate::nat::Nat::new(true);
    add_probe_sample(&mut nat, &resp);
    // two more relays report the same `to`: three equal full samples make the NAT consistent
    for port in [2, 3] {
        nat.add(
            &seen_as,
            &Ipv4Peer {
                host: "10.0.0.1".into(),
                port,
            },
        );
    }
    assert_eq!(nat.firewall, FIREWALL_CONSISTENT);
    assert_eq!(nat.addresses, Some(vec![seen_as]));
}

#[path = "connect_holepunch_final_tests.rs"]
mod final_reply;

#[path = "connect_holepunch_limit_tests.rs"]
mod limit;

#[path = "connect_hang_up_tests.rs"]
mod hang_up;
