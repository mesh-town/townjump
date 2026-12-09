// JS: hyperdht/lib/server.js
//! Test network (`cfg(test)`): a local DHT cluster on 127.0.0.1, fixed keys, a raw
//! client handshake and an echo peer. No internet, no JS.
//!
//! - `cluster.rs` — nodes, the cluster, key pairs, LAN address.
//! - `serve.rs` — a `Server` on a node, two listening nodes.
//! - `handshake.rs` — the client's first Noise message and the raw handshake.
//! - `io.rs` — echo peer, round trip, hashing, ports, the 60 s limit.

mod cluster;
mod handshake;
mod io;
mod serve;

pub(super) use cluster::{
    Cluster, Node, cluster, key, lan_host, member_on, node, node_limited, node_on,
};
pub(super) use handshake::{
    hello, hello_relay, hello_with, raw_handshake, raw_handshake_outcome, raw_handshake_via,
    reply_payload,
};
pub(super) use io::{echo, primary_port, roundtrip, settled_remote_address, sha256, within};
pub(super) use serve::{Listening, Served, both_listen, serve, start};
