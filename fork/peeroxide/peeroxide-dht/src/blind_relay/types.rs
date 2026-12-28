//! Pairing and session value types exchanged with the relay server.

use tokio::sync::mpsc;

/// One side of a matched pairing, handed to the caller so it can create the
/// data-plane raw stream for that side and reply on the wire.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MatchedSide {
    /// The session that registered this side of the pairing.
    pub session_id: u64,
    /// Whether this side identified itself as the initiator.
    pub is_initiator: bool,
    /// The `id` field from this side's `pair` message — the *client's own*
    /// local stream id, used by the caller as `remote_id` when connecting
    /// the relay's raw stream for this side (mirrors Node's
    /// `BlindRelayLink.remoteId`).
    pub client_stream_id: u64,
    /// Channel back to this side's session-driver task; send a
    /// [`SessionOutbound::PairMatched`] once the caller has created and
    /// bridged the raw streams, so the session can reply on the wire.
    pub outbound_tx: mpsc::UnboundedSender<SessionOutbound>,
}

/// Both sides of a pairing that just matched — the caller must create two
/// raw data-plane streams (one per side) and bridge them (e.g. via
/// `UdxStream::relay_to`, both directions), then notify each side via its
/// `outbound_tx`.
///
/// The server counts the pair as active from the match, not from the moment
/// the streams are ready: an `unpair` or a closed session in between ends it
/// too, and the signal waits in `teardown_rx`.
#[derive(Debug)]
#[non_exhaustive]
pub struct MatchedPairing {
    /// The relay token that was matched.
    pub token: [u8; 32],
    /// The side that registered first.
    pub first: MatchedSide,
    /// The side that registered second (completed the match).
    pub second: MatchedSide,
    /// Gets one message when the pair ends: an `unpair` from either side, or
    /// a session that closes. The caller then drops both streams.
    pub teardown_rx: mpsc::UnboundedReceiver<()>,
}

/// Instructions from the server engine to a session's driver task.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SessionOutbound {
    /// Send a `pair` reply on the wire with this relay-assigned local
    /// stream id (mirrors Node's `session._pair.send({ isInitiator, token,
    /// id: stream.id, seq: 0 })`).
    PairMatched {
        /// The token that matched.
        token: [u8; 32],
        /// This side's `is_initiator` flag, echoed back.
        is_initiator: bool,
        /// The relay's own newly-created local stream id for this side.
        local_stream_id: u64,
    },
    /// Close this session (e.g. it was swept for being idle past
    /// `idle_session_timeout` — a peeroxide-only addition with no Node
    /// precedent; see [`BlindRelayServerConfig::idle_session_timeout`]).
    /// [`BlindRelaySession::run`] treats this the same as a natural
    /// remote close.
    Close,
}

/// Outcome of registering a `pair` request with [`BlindRelayServer::try_pair`].
#[derive(Debug)]
#[non_exhaustive]
pub enum PairOutcome {
    /// Registered; waiting for the other side of the token.
    Pending,
    /// This side of the token is already taken (mirrors Node's silent no-op
    /// `if (pair.links[+isInitiator]) return`), or the token belongs to an
    /// active pair.
    AlreadyPairing,
    /// Both sides are now present — caller must wire the data plane.
    Matched(MatchedPairing),
    /// `max_pairings_per_session` or `max_sessions` limits were exceeded.
    LimitExceeded,
}

/// Outcome of [`BlindRelayServer::unpair`].
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnpairOutcome {
    /// A pending (unmatched) pairing was cancelled.
    Cancelled,
    /// An already-matched (active) pairing was destroyed. Mirrors Node's
    /// `_onunpair`, which — when the token isn't found in the pending
    /// table — looks it up in `this._streams` and calls
    /// `.destroy(errors.PAIRING_CANCELLED())` on it.
    Destroyed,
    /// No pairing (pending or active) was found for this token.
    NotFound,
}
