// `from_session` sends its own ID header and returns; the peer's header is read at the first read.

use std::io::{self, ErrorKind};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, timeout};

use super::{SecretStream, SecretStreamError};
use crate::secret_stream::frame::write_frame;
use crate::secret_stream::test_peer::assert_at;
use crate::secret_stream::test_support::session_pair;

const TX: [u8; 32] = [0x11; 32];
const RX: [u8; 32] = [0x22; 32];
const HASH: [u8; 64] = [0xAB; 64];
const PK: [u8; 32] = [0xCC; 32];

/// (a) The peer is silent: `from_session` still returns, and the first read waits for the header.
#[tokio::test]
async fn from_session_returns_while_the_peer_is_silent() {
    let (client, _silent_peer) = tokio::io::duplex(8192);
    let mut ss = timeout(
        Duration::from_secs(2),
        SecretStream::from_session(true, client, TX, RX, HASH, PK),
    )
    .await
    .expect("from_session waited for the peer's header")
    .expect("from_session failed");
    assert!(
        timeout(Duration::from_millis(100), ss.read())
            .await
            .is_err(),
        "read must wait for the peer's header"
    );
}

/// (b) A bad peer header fails the first read, not `from_session`.
#[tokio::test]
async fn bad_peer_header_fails_the_first_read() {
    let (client, mut peer) = tokio::io::duplex(8192);
    write_frame(&mut peer, &[0u8; 10]).await.unwrap();
    peer.flush().await.unwrap();
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .expect("a bad peer header must not fail from_session");
    assert!(matches!(
        ss.read().await,
        Err(SecretStreamError::InvalidIdHeader {
            expected: 56,
            got: 10
        })
    ));
}

/// (b) A header with a foreign stream id is a mismatch on the first read.
#[tokio::test]
async fn foreign_stream_id_fails_the_first_read() {
    let (client, mut peer) = tokio::io::duplex(8192);
    write_frame(&mut peer, &[7u8; 56]).await.unwrap();
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    assert!(matches!(
        ss.read().await,
        Err(SecretStreamError::StreamIdMismatch)
    ));
}

/// (b) Peer closes without a header: the first read reports the EOF.
#[tokio::test]
async fn closed_peer_fails_the_first_read() {
    let (client, mut peer) = tokio::io::duplex(8192);
    peer.shutdown().await.unwrap(); // EOF for the client; its own header still goes out
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    assert!(ss.read().await.is_err());
}

/// The lazy header also works through `into_split` before any read.
#[tokio::test]
async fn split_before_first_read() {
    let (c, s) = tokio::io::duplex(8192);
    let (a, b) = tokio::join!(
        SecretStream::from_session(true, c, TX, RX, HASH, PK),
        SecretStream::from_session(false, s, RX, TX, HASH, PK),
    );
    let (mut ar, _aw) = a.unwrap().into_split();
    let (_br, mut bw) = b.unwrap().into_split();
    bw.write(b"late").await.unwrap();
    assert_eq!(ar.read().await.unwrap().unwrap(), b"late");
}

/// The `SecretStreamError` an `AsyncRead` failure carries inside its `io::Error`.
fn inner(e: &io::Error) -> &SecretStreamError {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<SecretStreamError>())
        .expect("a SecretStreamError inside the I/O error")
}

/// One `AsyncRead::read` into a scratch buffer (the inherent `read` takes no buffer).
async fn async_read<T>(ss: &mut SecretStream<T>) -> io::Result<usize>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    AsyncReadExt::read(ss, &mut [0u8; 16]).await
}

/// (b) `AsyncRead` path: a peer that closed before its header is `UnexpectedEof`, not `InvalidData`.
#[tokio::test]
async fn async_read_of_a_closed_peer_before_the_header_is_unexpected_eof() {
    let (client, mut peer) = tokio::io::duplex(8192);
    peer.shutdown().await.unwrap();
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    let err = async_read(&mut ss).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}

/// (b) `AsyncRead` path: a header of the wrong length is `InvalidData` carrying `InvalidIdHeader`.
#[tokio::test]
async fn async_read_of_a_bad_peer_header_is_invalid_data() {
    let (client, mut peer) = tokio::io::duplex(8192);
    write_frame(&mut peer, &[0u8; 10]).await.unwrap();
    peer.flush().await.unwrap();
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    let err = async_read(&mut ss).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(matches!(
        inner(&err),
        SecretStreamError::InvalidIdHeader {
            expected: 56,
            got: 10
        }
    ));
}

/// (b) `AsyncRead` path: a header with a foreign stream id is `InvalidData` carrying `StreamIdMismatch`.
#[tokio::test]
async fn async_read_of_a_foreign_stream_id_is_invalid_data() {
    let (client, mut peer) = tokio::io::duplex(8192);
    write_frame(&mut peer, &[7u8; 56]).await.unwrap();
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    let err = async_read(&mut ss).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(matches!(inner(&err), SecretStreamError::StreamIdMismatch));
}

/// (b) `AsyncRead` path: the idle timeout fires while the peer's header is still missing; the
/// transport error comes through as it is (`TimedOut`) and on time.
#[tokio::test(start_paused = true)]
async fn async_read_times_out_while_waiting_for_the_peer_header() {
    let (client, _silent_peer) = tokio::io::duplex(8192);
    let mut ss = SecretStream::from_session(true, client, TX, RX, HASH, PK)
        .await
        .unwrap();
    ss.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    let err = async_read(&mut ss).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert_eq!(err.to_string(), "Stream timed out");
    assert_at(t0.elapsed(), 2);
}

/// A stream with no header pending and no decryptor cannot open the first frame (the peer's
/// header, in this state): `read` reports an incomplete handshake.
#[tokio::test]
async fn read_without_a_decryptor_is_handshake_incomplete() {
    let ((mut a, _probe_a), (_b, _probe_b)) = session_pair(8192).await;
    a.pending_header = None;
    a.decrypt = None;
    assert!(matches!(
        a.read().await,
        Err(SecretStreamError::HandshakeIncomplete)
    ));
}

/// Same state on the `AsyncRead` path: `InvalidData` carrying `HandshakeIncomplete`.
#[tokio::test]
async fn async_read_without_a_decryptor_is_invalid_data() {
    let ((mut a, _probe_a), (_b, _probe_b)) = session_pair(8192).await;
    a.pending_header = None;
    a.decrypt = None;
    let err = async_read(&mut a).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(matches!(
        inner(&err),
        SecretStreamError::HandshakeIncomplete
    ));
}
