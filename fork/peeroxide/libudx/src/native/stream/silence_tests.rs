//! The silence limit: pauses on a bare `StreamInner`, then a live processor with a raw peer and a paused clock.

use super::*;
use crate::native::async_stream::UdxAsyncStream;
use crate::native::stream::test_support::*;
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::task::{JoinHandle, yield_now};

const LIMIT: Option<Duration> = Some(Duration::from_secs(75));

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn sent_inner() -> StreamInner {
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 3);
    inner
}

/// Fires the timer `count` times, each at the moment the previous pause ends; returns the pauses in seconds.
async fn fire(inner: &mut StreamInner, count: usize) -> Vec<u64> {
    let mut pauses = Vec::new();
    for _ in 0..count {
        let pause = inner.on_rto_fire().expect("alive");
        pauses.push(pause.as_secs());
        tokio::time::advance(pause).await;
    }
    pauses
}

#[tokio::test(start_paused = true)]
async fn pauses_grow_and_the_last_one_ends_at_the_limit() {
    let mut inner = sent_inner();
    inner.set_silence_limit(LIMIT);
    // the first firing comes one `rto` (1 s) after the packet
    assert_eq!(fire(&mut inner, 6).await, [2, 4, 8, 16, 32, 12]);
    assert_eq!(inner.on_rto_fire(), None);
}

#[tokio::test(start_paused = true)]
async fn without_a_limit_the_pauses_do_not_grow() {
    let mut inner = sent_inner();
    assert_eq!(fire(&mut inner, 6).await, [2; 6]);
    assert_eq!(inner.on_rto_fire(), None);
}

#[tokio::test(start_paused = true)]
async fn the_same_limit_changes_nothing() {
    let mut inner = sent_inner();
    inner.set_silence_limit(LIMIT);
    fire(&mut inner, 3).await;
    assert!(inner.take_rto_restart().is_none(), "set before the series");
    inner.set_silence_limit(LIMIT);
    assert!(inner.take_rto_restart().is_none());
    assert_eq!(inner.rto_backoff, 3);
    assert_eq!(inner.on_rto_fire(), Some(secs(16)));
}

#[tokio::test(start_paused = true)]
async fn an_ack_with_progress_starts_a_new_series() {
    let mut inner = sent_inner();
    inner.set_silence_limit(LIMIT);
    fire(&mut inner, 3).await;
    let outcome = inner.on_ack_packet(1, DEFAULT_RWND, &[]);
    assert_eq!(outcome.rto_timer, Some(secs(1)));
    assert!(inner.unanswered_since.is_none());
    assert_eq!((inner.rto_backoff, inner.rto_timeouts), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn the_early_repeat_does_not_pass_the_limit() {
    let mut inner = sent_inner();
    inner.set_silence_limit(LIMIT);
    fire(&mut inner, 5).await; // at 63 s, the last pause is 12 s
    inner.on_rto_fire();
    tokio::time::advance(Duration::from_millis(11_600)).await;
    let outcome = inner.on_ack_packet(0, DEFAULT_RWND, &[]);
    assert_eq!(outcome.rto_timer, Some(Duration::from_millis(400)));
}

#[tokio::test(start_paused = true)]
async fn a_large_rto_does_not_overflow() {
    let mut inner = sent_inner();
    inner.rto = u32::MAX;
    inner.set_silence_limit(Some(Duration::MAX));
    for _ in 0..100 {
        assert_eq!(inner.on_rto_fire(), Some(FAR_FUTURE));
    }
}

/// A stream that writes one packet to a silent raw peer.
struct Silent {
    stream: Arc<Mutex<StreamInner>>,
    writer: JoinHandle<Result<()>>,
    adapter: Option<UdxAsyncStream>,
    /// Keeps the processor alive after the writer is done.
    _handle: Option<Arc<UdxStream>>,
    rig: Rig,
}

/// One datagram of the raw peer; polls without a timer, so a paused clock does not run ahead of the socket.
async fn poll_raw(raw: &UdpSocket) -> Vec<u8> {
    let mut buf = vec![0u8; 2048];
    for _ in 0..5000 {
        if let Ok((n, _)) = raw.try_recv_from(&mut buf) {
            return buf[..n].to_vec();
        }
        yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("no datagram on the wire");
}

/// Lets the socket tasks and the processor handle what has arrived.
async fn settle() {
    for _ in 0..5 {
        // the IO driver looks at the sockets only every few dozen task turns
        for _ in 0..70 {
            yield_now().await;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Moves the clock by `time` in steps of 100 ms.
async fn pass(time: Duration) {
    for _ in 0..time.as_millis() / 100 {
        tokio::time::advance(Duration::from_millis(100)).await;
        for _ in 0..5 {
            yield_now().await;
        }
    }
}

/// How many datagrams the raw peer has got since the last call.
async fn drain(raw: &UdpSocket) -> usize {
    settle().await;
    let mut buf = [0u8; 2048];
    std::iter::from_fn(|| raw.try_recv_from(&mut buf).ok()).count()
}

impl Silent {
    /// The writer is `UdxStream::write`, which reports the kind of the failure.
    async fn with_limit(limit: Option<Duration>) -> Silent {
        let mut rig = connected_pair_two_sockets().await;
        let next = rig.runtime.create_stream(2).await.unwrap();
        let stream = Arc::new(std::mem::replace(&mut rig.stream, next));
        stream.inner.lock().unwrap().set_silence_limit(limit);
        let w = stream.clone();
        let writer = tokio::spawn(async move { w.write(b"d").await });
        poll_raw(&rig.r1).await;
        Silent {
            stream: stream.inner.clone(),
            writer,
            adapter: None,
            _handle: Some(stream),
            rig,
        }
    }

    /// The writer is the adapter, whose public method sets the limit.
    async fn adapter() -> Silent {
        let mut rig = connected_pair_two_sockets().await;
        let next = rig.runtime.create_stream(2).await.unwrap();
        let mut adapter = std::mem::replace(&mut rig.stream, next).into_async_stream();
        adapter.write_all(b"d").await.unwrap();
        poll_raw(&rig.r1).await;
        Silent {
            stream: adapter.inner_for_test(),
            writer: tokio::spawn(async { Ok(()) }),
            adapter: Some(adapter),
            _handle: None,
            rig,
        }
    }

    fn set_limit(&self, limit: Option<Duration>) {
        self.adapter.as_ref().unwrap().set_silence_limit(limit);
    }

    /// The processor terminates the stream when it ends.
    fn ended(&self) -> bool {
        !self.stream.lock().unwrap().connected
    }

    async fn peer_sends(&self, ack: u32) {
        let packet = peer_packet(0, 0, ack, b"");
        self.rig.r1.send_to(&packet, self.rig.addr1).await.unwrap();
        settle().await;
    }

    /// Alive just before `end` seconds of this call, ended 2 s later.
    async fn ends_between(&self, alive: u64, ended: u64) {
        pass(secs(alive)).await;
        settle().await;
        assert!(!self.ended(), "ended before {alive} s");
        pass(secs(ended - alive)).await;
        settle().await;
        assert!(self.ended(), "alive after {ended} s");
    }
}

#[tokio::test(start_paused = true)]
async fn without_a_limit_a_silent_stream_ends_after_six_repeats() {
    let s = Silent::with_limit(None).await;
    s.ends_between(12, 14).await;
}

#[tokio::test(start_paused = true)]
async fn with_a_limit_a_silent_stream_lives_until_the_limit() {
    let s = Silent::with_limit(LIMIT).await;
    s.ends_between(74, 76).await;
    let error = s.writer.await.unwrap().expect_err("write fails");
    let UdxError::Io(error) = error else {
        panic!("{error}")
    };
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

#[tokio::test(start_paused = true)]
async fn an_answer_after_a_long_pause_continues_the_transfer() {
    let s = Silent::with_limit(LIMIT).await;
    pass(secs(60)).await;
    s.peer_sends(1).await;
    assert!(s.writer.is_finished(), "the write is acked");
    assert!(s.stream.lock().unwrap().unanswered_since.is_none());
    drain(&s.rig.r1).await;
    let prep = s.stream.lock().unwrap().prepare_write(1).unwrap();
    let data = send_data_packets(
        &s.stream,
        &prep.udp,
        prep.remote_addr,
        prep.remote_id,
        prep.first_seq,
        prep.current_ack,
        b"e",
    );
    data.await.unwrap();
    pass(Duration::from_millis(100)).await;
    assert!(drain(&s.rig.r1).await >= 1, "new data goes out");
    pass(secs(60)).await;
    settle().await;
    assert!(!s.ended());
}

#[tokio::test(start_paused = true)]
async fn a_packet_without_progress_brings_the_repeat_forward() {
    let s = Silent::with_limit(LIMIT).await;
    pass(secs(40)).await; // repeats at 1, 3, 7, 15, 31 s; the next one at 63 s
    drain(&s.rig.r1).await;
    s.peer_sends(0).await;
    pass(Duration::from_millis(800)).await;
    assert_eq!(drain(&s.rig.r1).await, 0, "no repeat before one rto");
    pass(Duration::from_millis(400)).await;
    assert_eq!(drain(&s.rig.r1).await, 1, "one repeat after one rto");
}

#[tokio::test(start_paused = true)]
async fn frequent_packets_without_progress_do_not_stop_the_repeats() {
    let s = Silent::with_limit(LIMIT).await;
    let mut repeats = 0;
    for _ in 0..148 {
        s.peer_sends(0).await;
        pass(Duration::from_millis(500)).await;
        repeats += drain(&s.rig.r1).await;
    }
    assert!(!s.ended(), "ended before 74 s");
    assert!(repeats > 6, "{repeats} repeats");
    pass(secs(2)).await;
    settle().await;
    assert!(s.ended(), "alive after 76 s");
}

#[tokio::test(start_paused = true)]
async fn a_removed_limit_gives_a_new_series_of_six() {
    let s = Silent::adapter().await;
    s.set_limit(LIMIT);
    pass(secs(60)).await;
    drain(&s.rig.r1).await;
    s.set_limit(None);
    settle().await;
    pass(Duration::from_millis(1_200)).await;
    assert_eq!(drain(&s.rig.r1).await, 1, "a repeat after one rto");
    s.ends_between(11, 13).await;
}

#[tokio::test(start_paused = true)]
async fn a_limit_set_again_counts_from_the_new_series() {
    let s = Silent::adapter().await;
    s.set_limit(LIMIT);
    pass(secs(60)).await;
    s.set_limit(None);
    settle().await;
    pass(secs(5)).await;
    s.set_limit(LIMIT);
    settle().await;
    s.ends_between(68, 72).await;
}

#[tokio::test(start_paused = true)]
async fn a_limit_set_during_a_series_keeps_its_start() {
    let s = Silent::adapter().await;
    pass(Duration::from_millis(5_500)).await; // repeats at 1, 3, 5 s
    s.set_limit(LIMIT);
    settle().await;
    pass(Duration::from_millis(500)).await;
    s.ends_between(68, 70).await;
}

#[tokio::test(start_paused = true)]
async fn a_shorter_limit_does_not_wait_for_the_long_pause() {
    let s = Silent::adapter().await;
    s.set_limit(LIMIT);
    pass(secs(40)).await; // the next repeat at 63 s
    s.set_limit(Some(secs(45)));
    settle().await;
    s.ends_between(4, 6).await;
}
