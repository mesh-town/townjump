use super::cluster::Node;
use crate::crypto::hash;
use crate::hyperdht::KeyPair;
use crate::hyperdht_messages::{
    NoisePayload, PEER_HANDSHAKE, RelayThroughInfo, SecretStreamInfo, UdxInfo,
};
use crate::messages::Ipv4Peer;
use crate::noise_wrap::NoiseWrap;
use crate::router::{HandshakeResult, Router};
use crate::rpc::UserRequestParams;

/// The client's first Noise message (initiator side) and the state to read the reply.
pub(in crate::server) fn hello(
    client: &KeyPair,
    server_pk: [u8; 32],
    firewall: u64,
    udx_id: Option<u64>,
) -> (NoiseWrap, Vec<u8>) {
    hello_with(client, server_pk, firewall, udx_id, vec![])
}

/// As [`hello`], announcing `addresses4` (what a real client puts into its first message).
pub(in crate::server) fn hello_with(
    client: &KeyPair,
    server_pk: [u8; 32],
    firewall: u64,
    udx_id: Option<u64>,
    addresses4: Vec<Ipv4Peer>,
) -> (NoiseWrap, Vec<u8>) {
    hello_relay(client, server_pk, firewall, udx_id, addresses4, None)
}

/// As [`hello_with`], with the relay the client asks for in its payload.
pub(in crate::server) fn hello_relay(
    client: &KeyPair,
    server_pk: [u8; 32],
    firewall: u64,
    udx_id: Option<u64>,
    addresses4: Vec<Ipv4Peer>,
    relay_through: Option<RelayThroughInfo>,
) -> (NoiseWrap, Vec<u8>) {
    let mut nw = NoiseWrap::new_initiator(client.to_noise_keypair(), server_pk);
    let payload = NoisePayload {
        version: 1,
        error: 0,
        firewall,
        holepunch: None,
        addresses4,
        addresses6: vec![],
        udx: udx_id.map(|id| UdxInfo {
            version: 1,
            reusable_socket: false,
            id,
            seq: 0,
        }),
        secret_stream: Some(SecretStreamInfo { version: 1 }),
        relay_through,
        relay_addresses: None,
    };
    let noise = nw.send(&payload).expect("noise send");
    (nw, noise)
}

/// Sends PEER_HANDSHAKE for `hash(server_pk)` to `to` (a cluster node = via relay,
/// the server's own port = direct). `None` = error, timeout or an empty reply.
pub(in crate::server) async fn raw_handshake(
    client: &Node,
    server_pk: [u8; 32],
    noise: &[u8],
    to: &Ipv4Peer,
) -> Option<HandshakeResult> {
    raw_handshake_via(client, server_pk, noise, to, None).await
}

/// As [`raw_handshake`], with `relay_address` in the message: `to` forwards it to that
/// node (the second relay), which hands it to the server as FROM_SECOND_RELAY.
pub(in crate::server) async fn raw_handshake_via(
    client: &Node,
    server_pk: [u8; 32],
    noise: &[u8],
    to: &Ipv4Peer,
    relay_address: Option<Ipv4Peer>,
) -> Option<HandshakeResult> {
    let value = Router::encode_client_handshake(noise.to_vec(), None, relay_address).ok()?;
    let params = UserRequestParams {
        command: PEER_HANDSHAKE,
        target: Some(hash(&server_pk)),
        value: Some(value),
        timeout_ms: Some(2000),
        retries: Some(0),
        ..UserRequestParams::default()
    };
    let resp = client.handle.dht().request(params, &to.host, to.port).await;
    let resp = resp.ok()?;
    let router = client.handle.router().lock().ok()?;
    router
        .validate_handshake_reply(&resp.value?, to, &resp.from)
        .ok()
}

/// As [`raw_handshake`] but keeps the transport outcome: `Err` = no reply (timeout, error), `Ok` = a
/// REPLY, even an empty one. `raw_handshake` maps all of these to `None`.
pub(in crate::server) async fn raw_handshake_outcome(
    client: &Node,
    server_pk: [u8; 32],
    noise: &[u8],
    to: &Ipv4Peer,
    timeout_ms: u64,
) -> Result<crate::rpc::ResponseData, crate::rpc::DhtError> {
    let value =
        Router::encode_client_handshake(noise.to_vec(), None, None).expect("encode handshake");
    let params = UserRequestParams {
        command: PEER_HANDSHAKE,
        target: Some(hash(&server_pk)),
        value: Some(value),
        timeout_ms: Some(timeout_ms),
        retries: Some(0),
        ..UserRequestParams::default()
    };
    client.handle.dht().request(params, &to.host, to.port).await
}

/// The server's Noise payload from a REPLY of [`raw_handshake_outcome`]; `nw` is the client's state
/// from [`hello`].
pub(in crate::server) fn reply_payload(
    nw: &mut NoiseWrap,
    reply: &crate::rpc::ResponseData,
) -> NoisePayload {
    let value = reply.value.as_deref().expect("reply carries a value");
    let hs = crate::hyperdht_messages::decode_handshake_from_bytes(value).expect("handshake reply");
    nw.recv(&hs.noise).expect("server payload")
}
