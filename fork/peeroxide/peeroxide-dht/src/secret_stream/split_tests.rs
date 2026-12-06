// Tests for the split halves (split.rs): cancellation, errors and the lock, on a paused clock.

use std::io::ErrorKind;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::time::{Instant, timeout};

use crate::secret_stream::SecretStreamError;
use crate::secret_stream::test_peer::stream_and_peer;
use crate::secret_stream::test_support::session_pair;

fn assert_io_kind(err: SecretStreamError, kind: ErrorKind) {
    let SecretStreamError::Io(e) = err else {
        panic!("expected an I/O error, got {err:?}");
    };
    assert_eq!(e.kind(), kind);
}

fn assert_send<T: Send>(_: T) {}

#[tokio::test(start_paused = true)]
async fn split_read_cancelled_mid_frame_loses_no_bytes() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let (mut rd, _wr) = a.into_split();
    let hello = peer.seal(b"hello world");
    let next = peer.seal(b"next");
    peer.raw.write_all(&hello[..10]).await.unwrap();
    let cut = timeout(Duration::from_secs(1), rd.read()).await;
    assert!(cut.is_err(), "read ended on a half frame: {cut:?}");
    peer.raw.write_all(&hello[10..]).await.unwrap();
    peer.raw.write_all(&next).await.unwrap();
    let want: [&[u8]; 2] = [b"hello world", b"next"];
    for plain in want {
        let read = timeout(Duration::from_secs(2), rd.read()).await;
        assert_eq!(read.expect("read hung").unwrap().unwrap(), plain);
    }
}

#[tokio::test(start_paused = true)]
async fn split_write_cancelled_before_its_frame_is_queued_sends_nothing() {
    let ((a, probe), (mut b, _)) = session_pair(8192).await;
    let (_rd, mut wr) = a.into_split();
    probe.hold_write();
    // The first frame is queued in `tx`; the second write parks behind it and queues nothing.
    let first = timeout(Duration::from_secs(1), wr.write(b"first")).await;
    assert!(first.is_err(), "write finished on a held transport");
    let second = timeout(Duration::from_secs(1), wr.write(b"second")).await;
    assert!(second.is_err(), "write queued behind an unsent frame");
    probe.release_write();
    wr.write(b"third").await.unwrap();
    let want: [&[u8]; 2] = [b"first", b"third"];
    for plain in want {
        let read = timeout(Duration::from_secs(2), b.read()).await;
        assert_eq!(read.expect("B got no message").unwrap().unwrap(), plain);
    }
    let extra = timeout(Duration::from_secs(1), b.read()).await;
    assert!(extra.is_err(), "a cancelled write was sent: {extra:?}");
}

#[tokio::test(start_paused = true)]
async fn split_write_cancelled_mid_frame_finishes_the_frame() {
    let (a, mut peer) = stream_and_peer(64).await;
    let t0 = Instant::now();
    // The reading half stays unpolled: a keepalive from it would finish the frame too.
    let (_rd, mut wr) = a.into_split();
    let big = vec![7u8; 1000];
    // The transport takes 64 bytes; the rest of the frame stays in `tx`.
    let cut = timeout(Duration::from_secs(1), wr.write(&big)).await;
    assert!(cut.is_err(), "write finished on a full transport");
    // The peer reads while the next write finishes the old frame: sequential steps would hang.
    let both = async {
        let write = wr.write(b"next");
        let frames = async { (peer.next_frame(t0).await, peer.next_frame(t0).await) };
        tokio::join!(write, frames)
    };
    let (written, (first, second)) = timeout(Duration::from_secs(2), both)
        .await
        .expect("the cancelled frame was not finished");
    written.unwrap();
    assert_eq!(first.plain, big);
    assert_eq!(second.plain, b"next");
}

#[tokio::test(start_paused = true)]
async fn split_read_reports_a_clean_eof() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let (mut rd, _wr) = a.into_split();
    peer.send(b"a").await;
    drop(peer);
    assert_eq!(rd.read().await.unwrap().unwrap(), b"a");
    assert!(rd.read().await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn split_eof_inside_a_frame_is_unexpected_eof() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let (mut rd, _wr) = a.into_split();
    let frame = peer.seal(b"hello world");
    peer.raw.write_all(&frame[..5]).await.unwrap();
    drop(peer);
    let err = rd.read().await.unwrap_err();
    assert!(matches!(err, SecretStreamError::UnexpectedEof), "{err:?}");
}

#[tokio::test(start_paused = true)]
async fn split_read_passes_a_raw_error_through() {
    let ((a, probe), (_b, _)) = session_pair(8192).await;
    let (mut rd, _wr) = a.into_split();
    probe.fail_reads.store(true, SeqCst);
    assert_io_kind(rd.read().await.unwrap_err(), ErrorKind::ConnectionReset);
}

#[tokio::test(start_paused = true)]
async fn split_write_reports_a_closed_transport() {
    let ((a, _), (b, _)) = session_pair(8192).await;
    let (_rd, mut wr) = a.into_split();
    drop(b);
    assert_io_kind(wr.write(b"x").await.unwrap_err(), ErrorKind::BrokenPipe);
}

#[tokio::test(start_paused = true)]
async fn split_write_after_a_cancelled_write_reports_a_closed_transport() {
    let ((a, probe), (b, _)) = session_pair(8192).await;
    let (_rd, mut wr) = a.into_split();
    probe.hold_write();
    let first = timeout(Duration::from_secs(1), wr.write(b"first")).await;
    assert!(first.is_err(), "write finished on a held transport");
    drop(b);
    probe.release_write();
    // The frame the cancelled write left in `tx` fails to go out, and the new frame is not queued.
    assert_io_kind(
        wr.write(b"second").await.unwrap_err(),
        ErrorKind::BrokenPipe,
    );
}

#[tokio::test(start_paused = true)]
async fn split_half_fails_after_the_other_half_panicked() {
    let ((a, probe), (_b, _)) = session_pair(8192).await;
    let (mut rd, mut wr) = a.into_split();
    probe.panic_writes.store(true, SeqCst);
    let writer = tokio::spawn(async move { wr.write(b"x").await });
    assert!(writer.await.unwrap_err().is_panic());
    let read = timeout(Duration::from_secs(30), rd.read()).await;
    let SecretStreamError::Io(e) = read.expect("read hung").unwrap_err() else {
        panic!("expected an I/O error");
    };
    assert_eq!(e.to_string(), "secret stream half panicked");
}

#[tokio::test(start_paused = true)]
async fn split_halves_and_their_futures_are_send() {
    let ((a, _), (_b, _)) = session_pair(8192).await;
    let (mut rd, mut wr) = a.into_split();
    assert_send(rd.read());
    assert_send(wr.write(b""));
    assert_send(wr.shutdown());
    assert_send(rd);
    assert_send(wr);
}
