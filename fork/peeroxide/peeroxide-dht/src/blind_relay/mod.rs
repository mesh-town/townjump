//! blind-relay protocol messages and the shared pairing engine —
//! wire-compatible with Node.js `blind-relay@1.4.0`.
//!
//! The blind-relay protocol uses Protomux with protocol name `"blind-relay"`.
//! A [`crate::blind_relay::BlindRelayServer`] owns the shared pairing tables
//! and limits for a relay instance, while each accepted control connection gets
//! its own [`crate::blind_relay::BlindRelaySession`]. Sessions send `pair` and
//! `unpair` messages keyed by a 32-byte token; once opposite sides of the same
//! token arrive, the server yields a [`crate::blind_relay::MatchedPairing`] to
//! the caller. The caller then creates the two raw data-plane streams and
//! bridges them blindly. This module never decrypts or inspects the relayed
//! application payloads; it only matches tokens and coordinates lifecycle.
//!
//! Peeroxide adds one hardening behavior that Node's reference `blind-relay`
//! does not have: [`crate::blind_relay::BlindRelayServer::sweep_idle_sessions`]
//! closes sessions that have seen no `pair`/`unpair` activity for
//! [`crate::blind_relay::BlindRelayServerConfig::idle_session_timeout`]. This
//! is in addition to [`crate::blind_relay::BlindRelayServer::sweep_expired_pairings`],
//! which drops unmatched pending tokens after `pairing_timeout`.
//!
//! Stream teardown follows Node's lifecycle closely once a pairing is active:
//! unpairing an active token tears its bridged data-plane streams down, and
//! closing either session does the same for every active pairing owned by that
//! session. In peeroxide this happens via
//! [`crate::blind_relay::BlindRelayServer::unpair`] and
//! [`crate::blind_relay::BlindRelayServer::release_session`], which signal the
//! transport layer to drop the bridged streams.

#![allow(dead_code)]

mod client;
mod config;
mod messages;
mod server;
mod server_pairing;
mod session;
mod stats;
mod types;

pub use client::{BlindRelayClient, PairResponse, RelayError};
pub use config::BlindRelayServerConfig;
pub use messages::*;
pub use server::BlindRelayServer;
pub use session::BlindRelaySession;
pub use stats::{RelayStats, RelayStatsSnapshot};
pub use types::*;

#[cfg(test)]
mod golden_interop;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

#[cfg(test)]
use crate::protomux::ChannelEvent;
#[cfg(test)]
use std::time::Duration;
