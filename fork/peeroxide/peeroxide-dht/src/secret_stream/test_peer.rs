// A raw test peer for SecretStream tests on a paused clock: it builds and reads frames byte by
// byte, with the keys of the JS probe (tests/node/secret-stream-keepalive.js):
// K1 = 0x11 x 32 (stream -> peer), K2 = 0x22 x 32.

use std::io::ErrorKind;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::time::Instant;

use super::error::SecretStreamError;
use super::frame::{IDHEADERBYTES, encode_frame, stream_id};
use super::session::SecretStream;
use crate::secretstream::{Pull, Push};

pub(super) const K1: [u8; 32] = [0x11; 32];
pub(super) const K2: [u8; 32] = [0x22; 32];
pub(super) const HASH: [u8; 64] = [0x33; 64];
pub(super) const PUBLIC_KEY: [u8; 32] = [0xCC; 32];
/// Virtual clock rounds deadlines up to a millisecond; a few periods add a few of them.
pub(super) const TOLERANCE: Duration = Duration::from_millis(50);

/// One frame the stream sent, decrypted, with the virtual time it was complete.
pub(super) struct Seen {
    pub(super) wire: Vec<u8>,
    pub(super) plain: Vec<u8>,
    pub(super) at: Duration,
}

pub(super) fn assert_secs(seen: &Seen, secs: u64) {
    assert_at(seen.at, secs);
}

pub(super) fn assert_at(at: Duration, secs: u64) {
    let want = Duration::from_secs(secs);
    assert!(
        at >= want && at < want + TOLERANCE,
        "at {at:?}, expected {secs} s"
    );
}

pub(super) fn assert_keepalive_frame(seen: &Seen) {
    assert_eq!(seen.wire.len(), 20);
    assert_eq!(seen.wire[..3], [0x11, 0, 0]);
    assert!(seen.plain.is_empty());
}

pub(super) fn assert_timed_out(err: SecretStreamError) {
    let SecretStreamError::Io(e) = err else {
        panic!("expected an I/O error, got {err:?}");
    };
    assert_eq!(e.kind(), ErrorKind::TimedOut);
    assert_eq!(e.to_string(), "Stream timed out");
}

/// The raw end of the connection: reads what the stream sends (key K1), writes with K2.
pub(super) struct Peer {
    pub(super) raw: DuplexStream,
    pub(super) rx: Pull,
    pub(super) tx: Push,
}

impl Peer {
    /// ID exchange as the responder: take the stream's header, send ours.
    pub(super) async fn meet(mut raw: DuplexStream) -> Self {
        let mut id_message = [0u8; 3 + IDHEADERBYTES];
        raw.read_exact(&mut id_message).await.unwrap();
        let (tx, header) = Push::new(&K2);
        let mut ours = stream_id(&HASH, false).to_vec();
        ours.extend_from_slice(&header);
        raw.write_all(&encode_frame(&ours).unwrap()).await.unwrap();
        let rx = Pull::new(&K1, &id_message[3 + 32..].try_into().unwrap());
        Self { raw, rx, tx }
    }

    /// The whole frame for `plain` (length prefix and ciphertext), not sent.
    pub(super) fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        encode_frame(&self.tx.next(plain)).unwrap()
    }

    pub(super) async fn send(&mut self, plain: &[u8]) {
        let frame = self.seal(plain);
        self.raw.write_all(&frame).await.unwrap();
    }

    pub(super) async fn next_frame(&mut self, t0: Instant) -> Seen {
        let mut wire = vec![0u8; 3];
        self.raw.read_exact(&mut wire).await.unwrap();
        let len = wire[0] as usize | (wire[1] as usize) << 8 | (wire[2] as usize) << 16;
        wire.resize(3 + len, 0);
        self.raw.read_exact(&mut wire[3..]).await.unwrap();
        let at = t0.elapsed();
        let (plain, _tag) = self.rx.next(&wire[3..]).unwrap();
        Seen { wire, plain, at }
    }
}

pub(super) async fn stream_and_peer(capacity: usize) -> (SecretStream<DuplexStream>, Peer) {
    let (stream_io, peer_io) = tokio::io::duplex(capacity);
    let (stream, peer) = tokio::join!(
        SecretStream::from_session(true, stream_io, K1, K2, HASH, PUBLIC_KEY),
        Peer::meet(peer_io),
    );
    (stream.unwrap(), peer)
}
