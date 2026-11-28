//! Server-side session driving one accepted connection.

use super::*;
use crate::protomux::{Channel, ChannelEvent};
use tokio::sync::mpsc;
use tracing::trace;

/// Drives one accepted connection's `pair`/`unpair` traffic against a shared
/// [`BlindRelayServer`]. Reactive counterpart to [`BlindRelayClient`]:
/// instead of sending requests and awaiting replies, it listens for
/// inbound `pair`/`unpair` messages and registers them with the server.
///
/// The caller is responsible for opening the underlying [`Channel`] (same
/// `protocol: "blind-relay"`, `id: <connecting peer's public key>`
/// convention the client uses — Protomux pairs the two ends by matching
/// `(protocol, id)`), driving [`Self::run`] to completion, and consuming the
/// `matched_tx` channel to wire up the actual data-plane streams.
pub struct BlindRelaySession {
    session_id: u64,
    server: BlindRelayServer,
    channel: Channel,
    pairing_count: usize,
    outbound_rx: mpsc::UnboundedReceiver<SessionOutbound>,
    outbound_tx: mpsc::UnboundedSender<SessionOutbound>,
}

impl BlindRelaySession {
    /// Wrap an already-open (or opening) `"blind-relay"` channel for a
    /// newly-accepted connection. Returns `None` if the server is at
    /// `max_sessions` capacity.
    pub fn new(server: BlindRelayServer, channel: Channel) -> Option<Self> {
        let session_id = server.try_accept_session()?;
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        server.register_session(session_id, outbound_tx.clone());
        Some(Self {
            session_id,
            server,
            channel,
            pairing_count: 0,
            outbound_rx,
            outbound_tx,
        })
    }

    /// This session's id, for logging/correlation.
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Give the slot back for a session that never reached [`Self::run`] (which releases it itself).
    pub fn release(&self) {
        self.server.release_session(self.session_id);
    }

    /// Wait for the remote side to open the channel.
    pub async fn wait_opened(&mut self) -> Result<(), RelayError> {
        self.channel.wait_opened().await?;
        Ok(())
    }

    /// Drive this session until the channel closes, forwarding matched
    /// pairings to `matched_tx` for the caller to wire up the data plane.
    ///
    /// Returns when the underlying channel closes (remote close, error, or
    /// server shutdown). Always releases the session slot on return.
    pub async fn run(&mut self, matched_tx: &mpsc::UnboundedSender<MatchedPairing>) {
        loop {
            tokio::select! {
                biased;

                outbound = self.outbound_rx.recv() => {
                    match outbound {
                        Some(SessionOutbound::PairMatched { token, is_initiator, local_stream_id }) => {
                            let msg = PairMessage {
                                is_initiator,
                                token,
                                id: local_stream_id,
                                seq: 0,
                            };
                            if self.channel.send(MSG_TYPE_PAIR, &encode_pair_to_vec(&msg)).is_err() {
                                break;
                            }
                        }
                        Some(SessionOutbound::Close) => break,
                        None => break,
                    }
                }

                event = self.channel.recv() => {
                    match event {
                        Some(ChannelEvent::Message { message_type, data }) => {
                            self.on_message(message_type, &data, matched_tx);
                        }
                        Some(ChannelEvent::Opened { .. }) => {}
                        Some(ChannelEvent::Closed { .. }) | None => break,
                    }
                }
            }
        }

        self.server.release_session(self.session_id);
    }

    fn on_message(
        &mut self,
        message_type: u32,
        data: &[u8],
        matched_tx: &mpsc::UnboundedSender<MatchedPairing>,
    ) {
        match message_type {
            MSG_TYPE_PAIR => {
                let Ok(msg) = decode_pair_from_slice(data) else {
                    trace!("blind-relay: dropping malformed pair message");
                    return;
                };
                let outcome = self.server.try_pair(
                    self.session_id,
                    msg.is_initiator,
                    msg.token,
                    msg.id,
                    self.pairing_count,
                    self.outbound_tx.clone(),
                );
                match outcome {
                    PairOutcome::Pending => self.pairing_count += 1,
                    PairOutcome::Matched(matched) => {
                        let _ = matched_tx.send(matched);
                    }
                    PairOutcome::AlreadyPairing | PairOutcome::LimitExceeded => {}
                }
            }
            MSG_TYPE_UNPAIR => {
                let Ok(msg) = decode_unpair_from_slice(data) else {
                    trace!("blind-relay: dropping malformed unpair message");
                    return;
                };
                if self.server.unpair(self.session_id, msg.token) == UnpairOutcome::Cancelled {
                    self.pairing_count = self.pairing_count.saturating_sub(1);
                }
            }
            _ => {}
        }
    }
}
