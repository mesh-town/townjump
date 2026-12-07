//! Owned read/write halves of a `SecretStream` and `SecretStream::into_split`.
// JS: @hyperswarm/secret-stream/index.js

use std::future::poll_fn;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::io::{AsyncRead, AsyncWrite};

use super::error::SecretStreamError;
use super::session::SecretStream;

/// What both halves hold: the whole stream, locked for the length of one `poll` only.
type Shared<T> = Arc<Mutex<SecretStream<T>>>;

/// Lock the stream; a half that panicked inside a `poll` leaves it mid-frame, so it is not reused.
fn lock<T>(
    shared: &Mutex<SecretStream<T>>,
) -> Result<MutexGuard<'_, SecretStream<T>>, SecretStreamError> {
    shared
        .lock()
        .map_err(|_| SecretStreamError::Io(io::Error::other("secret stream half panicked")))
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SecretStream<T> {
    /// Split the stream into owned read and write halves.
    ///
    /// Both halves share the whole stream (transport, ciphers, timers, frame buffers) behind
    /// a lock that is taken for one `poll` at a time and never held across an `.await`, so the
    /// halves can be driven from separate tasks. Wire framing and cipher behavior are identical
    /// to the unsplit [`SecretStream::read`]/[`SecretStream::write`].
    ///
    /// The halves carry the keepalive and the idle timeout set by
    /// [`SecretStream::set_keep_alive`]/[`SecretStream::set_timeout`] before the split (a new
    /// stream sends a keepalive every [`DEFAULT_KEEP_ALIVE`](super::DEFAULT_KEEP_ALIVE)). The
    /// timers run while the reading half waits in [`SecretStreamReadHalf::read`]: a keepalive goes
    /// out from there, and the idle timeout fails that `read` with `TimedOut`. A write-only
    /// half sends no keepalive, but it sees the timeout: once the timeout has passed, its
    /// `write` fails with `TimedOut` too, even if nobody reads.
    ///
    /// A frame half-read or half-written before the split carries on through the halves.
    pub fn into_split(self) -> (SecretStreamReadHalf<T>, SecretStreamWriteHalf<T>) {
        let shared = Arc::new(Mutex::new(self));
        (
            SecretStreamReadHalf {
                shared: Arc::clone(&shared),
            },
            SecretStreamWriteHalf { shared },
        )
    }
}

/// Owned read half of a [`SecretStream`], produced by [`SecretStream::into_split`].
///
/// Its [`read`](SecretStreamReadHalf::read) mirrors [`SecretStream::read`] exactly (same
/// length-prefixed framing, same empty-keepalive handling, same AEAD decryption, same timers).
pub struct SecretStreamReadHalf<T> {
    shared: Shared<T>,
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SecretStreamReadHalf<T> {
    /// Read and decrypt the next framed message.
    ///
    /// Returns `Ok(None)` on clean EOF, `Ok(Some(plaintext))` for data messages. Empty messages
    /// (keepalives) are silently consumed and the next message is read. Identical semantics to
    /// [`SecretStream::read`]: cancel-safe, and it serves the keepalive and the idle timeout
    /// (`TimedOut` arrives as [`SecretStreamError::Io`]) while it waits.
    ///
    /// After the other half panicked inside a `poll`, every call fails with an I/O error.
    pub async fn read(&mut self) -> Result<Option<Vec<u8>>, SecretStreamError> {
        poll_fn(|cx| lock(&self.shared)?.poll_message(cx)).await
    }
}

/// Owned write half of a [`SecretStream`], produced by [`SecretStream::into_split`].
///
/// Its [`write`](SecretStreamWriteHalf::write) mirrors [`SecretStream::write`] exactly.
pub struct SecretStreamWriteHalf<T> {
    shared: Shared<T>,
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SecretStreamWriteHalf<T> {
    /// Encrypt and send `data` as a single framed message.
    ///
    /// Same semantics as [`SecretStream::write`], including cancellation: dropping the future
    /// never tears a frame, but the caller cannot tell whether the data was sent. A `write`
    /// that returned has handed its frame to the transport and flushed it.
    ///
    /// After the other half panicked inside a `poll`, every call fails with an I/O error.
    pub async fn write(&mut self, data: &[u8]) -> Result<(), SecretStreamError> {
        poll_fn(|cx| lock(&self.shared)?.poll_queue(cx, data)).await?;
        poll_fn(|cx| lock(&self.shared)?.poll_send(cx)).await
    }

    /// Gracefully close the write half, sending a FIN to the remote peer.
    ///
    /// Identical to [`SecretStream::shutdown`]: it also stops the keepalive.
    pub async fn shutdown(&mut self) -> Result<(), SecretStreamError> {
        poll_fn(|cx| lock(&self.shared)?.poll_end(cx)).await
    }
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
