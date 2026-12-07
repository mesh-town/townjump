//! Iterative DHT query engine.
//!
//! Faithful Rust port of `dht-rpc/lib/query.js`.
//! A `Query` is a state machine driven by the DHT node event loop.

#![allow(missing_docs)]
#![allow(dead_code)]
#![deny(clippy::all)]

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::io::RequestParams;
use crate::messages::{Command, Ipv4Peer};
use crate::peer::{NodeId, peer_id};
use crate::routing_table::{K, RoutingTable};

mod values;

mod closest;
mod drive;
mod events;
mod helpers;
mod setup;

use helpers::make_down_hint;
pub(crate) use helpers::{Pinger, parse_bootstrap_str, resolve_bootstrap_nodes, silent_pinger};

// ── Constants ─────────────────────────────────────────────────────────────────

const DOWN_HINT_CMD: u64 = Command::DownHint as u64;

// ── Public types ──────────────────────────────────────────────────────────────

/// A node entry in the query's pending list.
#[derive(Debug, Clone)]
pub(crate) struct QueryNode {
    pub id: NodeId,
    pub host: String,
    pub port: u16,
}

/// A reply from a node that made it into the `closest_replies` set.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct QueryReply {
    /// The peer that replied.
    pub from: Ipv4Peer,
    /// Our address as seen by the responder (`msg.to`); `Some` only when the
    /// responder reported a usable address (non-empty host, non-zero port).
    pub to: Option<Ipv4Peer>,
    /// Validated node ID (non-`None` only if the peer proved its address).
    pub from_id: Option<NodeId>,
    /// Round-trip token the peer echoed back (for commit operations).
    pub token: Option<[u8; 32]>,
    /// Closer nodes suggested by the responder.
    pub closer_nodes: Vec<Ipv4Peer>,
    /// Error code (0 = success).
    pub error: u64,
    /// Response value payload.
    pub value: Option<Vec<u8>>,
    /// Measured round-trip time for this reply.
    pub rtt: Duration,
}

/// The final result of a completed query.
#[derive(Debug)]
#[non_exhaustive]
pub struct QueryResult {
    /// Up to K closest nodes found, sorted by XOR distance to target.
    pub closest_replies: Vec<QueryReply>,
    /// Number of successful replies received.
    pub successes: u32,
    /// Number of error / timeout replies.
    pub errors: u32,
}

/// Response data forwarded from the IO layer to the query engine.
#[derive(Debug)]
pub(crate) struct IoResponseData {
    pub from: Ipv4Peer,
    /// Address the request went to; may differ from `from` (reply from another address of the
    /// same node). `seen`/`slow_addrs` are keyed by it.
    pub(crate) sent_to: Ipv4Peer,
    pub(crate) to: Ipv4Peer,
    pub from_id: Option<NodeId>,
    pub token: Option<[u8; 32]>,
    pub closer_nodes: Vec<Ipv4Peer>,
    pub error: u64,
    pub value: Option<Vec<u8>>,
    pub rtt: Duration,
}

/// A request produced by the query engine for the [`crate::rpc::DhtNode`] to send.
#[derive(Debug)]
pub(crate) enum QueryRequest {
    /// Phase-1 iterative query request — the DhtNode must map the resulting TID
    /// back to this query so responses are routed here.
    Query(RequestParams),
    /// Phase-2 commit request — route response/timeout completion back via
    /// [`Query::on_commit_done`].
    Commit(RequestParams),
    /// DOWN_HINT fire-and-forget — do **not** map the TID to this query.
    DownHint(RequestParams),
}

// ── Private types ─────────────────────────────────────────────────────────────

#[derive(Debug)]
enum SeenState {
    /// Node is in the pending list; the `Vec` holds referrers.
    Pending(Vec<Ipv4Peer>),
    /// Node responded successfully (or with an application error).
    Done,
    /// Node timed out — considered unreachable.
    Down,
}

// ── Query ─────────────────────────────────────────────────────────────────────

/// Iterative Kademlia query state machine.
///
/// Driven externally by [`crate::rpc::DhtNode`]:
/// - Call [`Query::poll_requests`] after creation (and after adding nodes) to
///   get the initial set of requests to send.
/// - Call [`Query::on_response`] / [`Query::on_timeout`] as IO events arrive;
///   [`Query::on_cycle`] — when a request's first timer expired (js `_slow`).
/// - Call [`Query::on_commit_done`] when a commit-phase TID is resolved.
/// - Check [`Query::is_finished`] after each call; if true, the result has been
///   sent via the oneshot channel and the query may be dropped.
pub(crate) struct Query {
    /// Unique query ID — used by the DhtNode to route TIDs.
    #[allow(dead_code)]
    pub id: u64,
    /// Query target (32-byte hash).
    pub target: NodeId,
    internal: bool,
    command: u64,
    value: Option<Vec<u8>>,
    k: usize,
    /// Concurrency limit (mutable — callers may lower/raise it).
    pub concurrency: usize,
    commit: bool,

    inflight: usize,
    slowdown: bool,
    /// Successful replies received.
    pub successes: u32,
    /// Error / timeout replies received.
    pub errors: u32,
    from_table: bool,
    committing: bool,
    commit_inflight: usize,

    seen: HashMap<String, SeenState>,
    /// Addresses of search requests whose first timer expired; parity with js `_slow`.
    slow_addrs: HashSet<String>,
    pending: Vec<QueryNode>,
    /// Closest replies sorted by XOR distance; at most K entries.
    pub closest_replies: Vec<QueryReply>,

    finished: bool,
    result_tx: Option<oneshot::Sender<QueryResult>>,
    table: Arc<Mutex<RoutingTable>>,
    own_id: NodeId,
    /// Session (`DhtHandle::session`) that owns this query; its destroy removes the query.
    pub(crate) session: Option<u64>,
    /// Listener of every successful reply that carries a value (js `_onvisit` -> `push`).
    pub(crate) values_tx: Option<mpsc::UnboundedSender<QueryReply>>,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod slow_tests;

#[cfg(test)]
mod reply_addr_tests;
