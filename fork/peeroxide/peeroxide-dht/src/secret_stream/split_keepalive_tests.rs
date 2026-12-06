// Tests for the keepalive and idle timeout of the split halves (split.rs) on a paused clock.
// The raw peer (test_peer.rs) reads what the halves send; `session_pair` gives a probe on the transport.

use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use tokio::time::{Instant, timeout};

use super::test_peer::{
    Peer, Seen, assert_at, assert_keepalive_frame, assert_secs, assert_timed_out, stream_and_peer,
};
use super::test_support::session_pair;

/// The peer's next frame; a stream that sends none fails the test instead of hanging it.
async fn frame_within_30s(peer: &mut Peer, t0: Instant) -> Seen {
    timeout(Duration::from_secs(30), peer.next_frame(t0))
        .await
        .expect("the stream sent no frame")
}

#[tokio::test(start_paused = true)]
async fn split_keep_alive_set_before_split_survives_it() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_keep_alive(Duration::from_secs(2));
    let t0 = Instant::now();
    let (mut rd, _wr) = a.into_split();
    let _reader = tokio::spawn(async move { rd.read().await });
    for n in 1..=2 {
        let seen = frame_within_30s(&mut peer, t0).await;
        assert_secs(&seen, 2 * n);
        assert_keepalive_frame(&seen);
    }
}

#[tokio::test(start_paused = true)]
async fn split_reader_sends_one_keepalive_per_period() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let t0 = Instant::now();
    let (mut rd, _wr) = a.into_split();
    let _reader = tokio::spawn(async move { rd.read().await });
    for n in 1..=3 {
        // Two frames at one tick would put the next one at 5 s, not 10 s.
        let seen = frame_within_30s(&mut peer, t0).await;
        assert_secs(&seen, 5 * n);
        assert_keepalive_frame(&seen);
    }
}

#[tokio::test(start_paused = true)]
async fn split_write_at_3s_moves_the_next_keepalive_to_8s() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let t0 = Instant::now();
    let (mut rd, mut wr) = a.into_split();
    let _reader = tokio::spawn(async move { rd.read().await });
    tokio::time::sleep(Duration::from_secs(3)).await;
    wr.write(b"x").await.unwrap();
    let data = frame_within_30s(&mut peer, t0).await;
    assert_secs(&data, 3);
    assert_eq!(
        (data.wire[..3].to_vec(), data.plain),
        (vec![0x12, 0, 0], b"x".to_vec())
    );
    let keepalive = frame_within_30s(&mut peer, t0).await;
    assert_secs(&keepalive, 8);
    assert_keepalive_frame(&keepalive);
}

#[tokio::test(start_paused = true)]
async fn split_reader_times_out_after_the_timeout() {
    let (mut a, _peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    let (mut rd, _wr) = a.into_split();
    let read = timeout(Duration::from_secs(30), rd.read())
        .await
        .expect("the idle timeout never fired");
    assert_timed_out(read.unwrap_err());
    assert_at(t0.elapsed(), 2);
}

#[tokio::test(start_paused = true)]
async fn split_writer_still_writes_after_the_reader_timed_out() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    let (mut rd, mut wr) = a.into_split();
    let read = timeout(Duration::from_secs(30), rd.read())
        .await
        .expect("the idle timeout never fired");
    assert_timed_out(read.unwrap_err());
    wr.write(b"late").await.unwrap();
    assert_eq!(frame_within_30s(&mut peer, t0).await.plain, b"late");
}

#[tokio::test(start_paused = true)]
async fn split_shutdown_stops_the_keepalive() {
    let ((a, probe), (_b, _)) = session_pair(8192).await;
    let (mut rd, mut wr) = a.into_split();
    wr.shutdown().await.unwrap();
    let writes = probe.writes.load(SeqCst);
    let reader = tokio::spawn(async move { rd.read().await });
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(probe.writes.load(SeqCst), writes);
    assert!(!reader.is_finished());
}

// A keepalive sent from the reading half must not strand a writer that waits in `flush`.
#[tokio::test(start_paused = true)]
async fn split_keepalive_does_not_strand_flushing_writer() {
    let ((a, probe), (_b, _)) = session_pair(8192).await;
    let (mut rd, mut wr) = a.into_split();
    probe.hold_flush();
    let writer = tokio::spawn(async move { wr.write(b"x").await });
    let _reader = tokio::spawn(async move { rd.read().await });
    // Past the 5 s keepalive period: the keepalive polls the transport from the reader's task.
    tokio::time::sleep(Duration::from_secs(6)).await;
    probe.release_flush();
    let flushed = timeout(Duration::from_secs(1), writer).await;
    assert!(flushed.is_ok(), "the writer's flush was not woken");
}

// Same, for a writer parked in `poll_queue` behind a keepalive that waits in `tx`.
#[tokio::test(start_paused = true)]
async fn split_keepalive_does_not_strand_parked_writer() {
    let ((a, probe), (mut b, _)) = session_pair(8192).await;
    let (mut rd, mut wr) = a.into_split();
    probe.hold_write();
    let _reader = tokio::spawn(async move { rd.read().await });
    // 5 s: the keepalive takes `tx` and parks on the transport.
    tokio::time::sleep(Duration::from_secs(6)).await;
    // 6 s: the writer parks in `poll_queue` behind it.
    let writer = tokio::spawn(async move { wr.write(b"x").await });
    // 10 s: the second keepalive polls the transport and must wake the writer too.
    tokio::time::sleep(Duration::from_secs(5)).await;
    probe.release_write();
    let written = timeout(Duration::from_secs(1), writer).await;
    assert!(written.is_ok(), "the parked writer was not woken");
    let read = timeout(Duration::from_secs(1), b.read()).await;
    assert_eq!(read.expect("B got no message").unwrap().unwrap(), b"x");
}
