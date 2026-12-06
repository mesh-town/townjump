//! The peer's ID header that `SecretStream::from_session` reads lazily, at the first read.
// JS: @hyperswarm/secret-stream/index.js

use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite};

use super::error::SecretStreamError;
use super::frame::IDHEADERBYTES;
use super::message::frame_error;
use super::session::SecretStream;
use crate::secretstream::{self, HEADERBYTES, KEYBYTES};

/// What `from_session` still owes the peer's ID header: identity to expect and the receive key.
#[derive(Clone)]
pub(super) struct PendingHeader {
    expected_id: [u8; 32],
    rx: [u8; KEYBYTES],
}

impl PendingHeader {
    pub(super) fn new(expected_id: [u8; 32], rx: [u8; KEYBYTES]) -> Self {
        Self { expected_id, rx }
    }

    /// Check the peer's ID message and start the decryptor from its secretstream header.
    pub(super) fn accept(&self, msg: &[u8]) -> Result<secretstream::Pull, SecretStreamError> {
        if msg.len() != IDHEADERBYTES {
            return Err(SecretStreamError::InvalidIdHeader {
                expected: IDHEADERBYTES,
                got: msg.len(),
            });
        }
        if msg[..32] != self.expected_id {
            return Err(SecretStreamError::StreamIdMismatch);
        }
        let header: [u8; HEADERBYTES] = msg[32..56]
            .try_into()
            // SAFETY: msg.len() == IDHEADERBYTES (56) verified above; [32..56] is 24 bytes == HEADERBYTES.
            .expect("slice length verified above");
        Ok(secretstream::Pull::new(&self.rx, &header))
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> SecretStream<T> {
    /// Read the peer's ID header if `from_session` has not yet; resumable and cancel-safe.
    /// A bad header fails here (first read) and stays pending.
    pub(super) fn poll_peer_header(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), SecretStreamError>> {
        let Some(pending) = self.pending_header.clone() else {
            return Poll::Ready(Ok(()));
        };
        let msg = ready!(self.poll_frame_timed(cx))
            .map_err(frame_error)?
            .ok_or(SecretStreamError::UnexpectedEof)?;
        self.decrypt = Some(pending.accept(&msg)?);
        self.pending_header = None;
        Poll::Ready(Ok(()))
    }
}
