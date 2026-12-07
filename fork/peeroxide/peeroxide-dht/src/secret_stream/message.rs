//! One-poll steps of framed `read`, `write` and `shutdown`: the whole stream and its split halves
//! run the same code, so they share framing, timers and cancellation behaviour.
// JS: @hyperswarm/secret-stream/index.js

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite};

use super::error::SecretStreamError;
use super::frame::{MAX_MESSAGE_LEN, encode_frame};
use super::session::SecretStream;
use crate::secretstream::{self, ABYTES};

/// EOF inside a frame keeps its handshake-style error; any other transport error stays `Io`.
pub(super) fn frame_error(e: std::io::Error) -> SecretStreamError {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        return SecretStreamError::UnexpectedEof;
    }
    SecretStreamError::Io(e)
}

impl<T: AsyncRead + AsyncWrite + Unpin> SecretStream<T> {
    /// Next data message: the peer's header first, then frames with the timers served;
    /// empty keepalive messages are skipped. `Ready(Ok(None))` is a clean EOF.
    /// Resumable: a frame half-read when the caller drops the future is finished by the next poll.
    pub(super) fn poll_message(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<Vec<u8>>, SecretStreamError>> {
        ready!(self.poll_peer_header(cx))?;
        loop {
            let frame = ready!(self.poll_frame_timed(cx)).map_err(frame_error)?;
            let Some(frame) = frame else {
                return Poll::Ready(Ok(None));
            };
            let plaintext = self.decrypt_frame(&frame)?;
            // Drop empty keepalive messages (match Node.js behavior).
            if !plaintext.is_empty() {
                return Poll::Ready(Ok(Some(plaintext)));
            }
        }
    }

    /// Phase 1 of a write: finish the frame a cancelled write left in `tx`, then encrypt `data`
    /// and put its frame there. Emptying `tx`, encrypting and queueing happen in one poll, so no
    /// other poll (a keepalive) can take `tx` in between. `Pending` leaves the cipher untouched,
    /// and so does a message too large for one frame: that fails before the cipher moves.
    pub(super) fn poll_queue(
        &mut self,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<Result<(), SecretStreamError>> {
        self.remember_writer(cx);
        // Check before `encrypt.next`: a failed write must not move the cipher past the peer's.
        let framed_len = data.len().saturating_add(ABYTES);
        if framed_len > MAX_MESSAGE_LEN {
            return Poll::Ready(Err(SecretStreamError::MessageTooLarge { len: framed_len }));
        }
        self.check_timeout()?;
        ready!(self.poll_drain_tx(cx))?;
        let encrypted = self.encrypt.next(data);
        // encrypted = [enc_tag(1)][ciphertext][mac(16)] = data.len() + ABYTES bytes
        debug_assert_eq!(encrypted.len(), data.len() + ABYTES);
        self.io.set_tx(encode_frame(&encrypted)?);
        self.timers.tx_sent();
        Poll::Ready(Ok(()))
    }

    /// Phase 2 of a write: hand the queued frame to the transport and flush it.
    pub(super) fn poll_send(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), SecretStreamError>> {
        Pin::new(self).poll_flush(cx).map_err(SecretStreamError::Io)
    }

    /// Stop the keepalive, send what is queued and close the write side.
    pub(super) fn poll_end(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), SecretStreamError>> {
        Pin::new(self)
            .poll_shutdown(cx)
            .map_err(SecretStreamError::Io)
    }

    fn decrypt_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, SecretStreamError> {
        if frame.len() < ABYTES {
            return Err(SecretStreamError::Decrypt(
                secretstream::SecretstreamError::CiphertextTooShort,
            ));
        }
        let decrypt = self
            .decrypt
            .as_mut()
            .ok_or(SecretStreamError::HandshakeIncomplete)?;
        let (plaintext, _tag) = decrypt.next(frame)?;
        Ok(plaintext)
    }
}
