//! Tests for `Paced` on a paused clock: a real secret stream over an in-memory pipe that records when it writes.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};

use super::Paced;
use crate::noise;
use crate::pace::Pace;
use crate::protomux::FramedStream;
use crate::secret_stream::SecretStream;

/// Not the 5 s of a new stream, so the tests see which period is set.
const OWN: Duration = Duration::from_secs(7);
/// Bytes of an empty keepalive frame: 3 of length, 17 of encryption.
const EMPTY_FRAME: usize = 20;

#[tokio::test(start_paused = true)]
async fn own_timer_sends_every_period() {
    let link = link(false, OWN).await;
    link.at(22_000).await;
    assert_eq!(link.keepalives(), [7000, 14_000, 21_000]);
}

#[tokio::test(start_paused = true)]
async fn on_the_beat_a_keepalive_goes_out_only_after_a_beat() {
    let link = link(true, OWN).await;
    link.beat_at(20_000).await;
    link.beat_at(40_000).await;
    link.at(59_000).await;
    assert_eq!(link.keepalives(), [20_250, 40_250]);
}

#[tokio::test(start_paused = true)]
async fn without_beats_the_keepalive_comes_after_the_limit() {
    let link = link(true, OWN).await;
    link.at(26_000).await;
    assert_eq!(link.keepalives(), [25_000]);
}

#[tokio::test(start_paused = true)]
async fn a_write_at_the_beat_replaces_the_keepalive() {
    let link = link(true, OWN).await;
    link.beat_at(20_000).await;
    link.at(20_100).await;
    link.write.send(b"data".to_vec()).expect("driver");
    link.at(46_000).await;
    assert_eq!(link.keepalives(), [45_100]);
}

#[tokio::test(start_paused = true)]
async fn the_mode_switch_reaches_a_waiting_reader() {
    let link = link(false, OWN).await;
    link.at(3000).await;
    link.pace.set_on_beat(true);
    link.at(30_000).await;
    link.pace.set_on_beat(false);
    link.at(38_000).await;
    assert_eq!(link.keepalives(), [28_000, 37_000]);
}

#[tokio::test(start_paused = true)]
async fn a_beat_during_a_dropped_read_is_not_lost() {
    let mut ends = ends(true, OWN).await;
    let dropped = timeout(Duration::from_secs(1), ends.paced.read_frame()).await;
    assert!(dropped.is_err(), "nothing to read");
    ends.pace.beat();
    let read = timeout(Duration::from_secs(1), ends.paced.read_frame()).await;
    assert!(read.is_err(), "nothing to read");
    assert_eq!(keepalives(&ends.sent, ends.start), [1250]);
}

#[tokio::test(start_paused = true)]
async fn zero_keep_alive_keeps_the_default_after_the_switch_back() {
    let link = link(false, Duration::ZERO).await;
    link.at(6000).await;
    link.pace.set_on_beat(true);
    link.at(10_000).await;
    link.pace.set_on_beat(false);
    link.at(16_000).await;
    assert_eq!(link.keepalives(), [5000, 15_000]);
}

#[tokio::test(start_paused = true)]
async fn incoming_frames_pass_through() {
    let mut ends = ends(false, OWN).await;
    ends.pace.set_on_beat(true);
    ends.pace.beat();
    ends.peer.write(b"hello").await.expect("write");
    let frame = ends.paced.read_frame().await.expect("read");
    assert_eq!(frame.as_deref(), Some(&b"hello"[..]));
}

// --- helpers ---

type Sent = Arc<Mutex<Vec<(Instant, usize)>>>;

/// A pipe end that records each write: its time and length.
struct Tap {
    pipe: DuplexStream,
    sent: Sent,
}

impl AsyncRead for Tap {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_read(cx, buf)
    }
}

impl AsyncWrite for Tap {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.pipe).poll_write(cx, data);
        if let Poll::Ready(Ok(len)) = written {
            self.sent
                .lock()
                .expect("sent lock")
                .push((Instant::now(), len));
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.pipe).poll_shutdown(cx)
    }
}

/// A paced stream, the other end of it, and what the paced stream writes after `start`.
struct Ends {
    paced: Paced<Tap>,
    peer: SecretStream<DuplexStream>,
    pace: Arc<Pace>,
    sent: Sent,
    start: Instant,
}

async fn ends(on_beat: bool, keep_alive: Duration) -> Ends {
    let (near, far) = tokio::io::duplex(1 << 16);
    let sent = Sent::default();
    let tap = Tap {
        pipe: near,
        sent: Arc::clone(&sent),
    };
    let (stream, peer) = tokio::join!(
        SecretStream::new(true, tap, noise::generate_keypair()),
        SecretStream::new(false, far, noise::generate_keypair()),
    );
    let pace = Arc::<Pace>::default();
    pace.set_on_beat(on_beat);
    sent.lock().expect("sent lock").clear();
    let start = Instant::now();
    Ends {
        paced: Paced::new(stream.expect("handshake"), pace.watch(), keep_alive),
        peer: peer.expect("handshake"),
        pace,
        sent,
        start,
    }
}

/// Times of the empty frames, in ms after `start`.
fn keepalives(sent: &Sent, start: Instant) -> Vec<u128> {
    let sent = sent.lock().expect("sent lock");
    sent.iter()
        .filter(|(_, len)| *len == EMPTY_FRAME)
        .map(|(at, _)| at.duration_since(start).as_millis())
        .collect()
}

/// A paced stream that a task drives as the mux does: it drops the read to write a frame.
struct Link {
    write: mpsc::UnboundedSender<Vec<u8>>,
    pace: Arc<Pace>,
    sent: Sent,
    start: Instant,
    _peer: SecretStream<DuplexStream>,
    /// Closes when the link drops; then the task ends.
    _alive: watch::Sender<()>,
}

async fn link(on_beat: bool, keep_alive: Duration) -> Link {
    let Ends {
        mut paced,
        peer,
        pace,
        sent,
        start,
    } = ends(on_beat, keep_alive).await;
    let (write, mut writes) = mpsc::unbounded_channel::<Vec<u8>>();
    let (alive, mut gone) = watch::channel(());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = gone.changed() => return,
                frame = paced.read_frame() => assert!(frame.is_ok(), "read failed"),
                Some(data) = writes.recv() => paced.write_frame(&data).await.expect("write"),
            }
        }
    });
    Link {
        write,
        pace,
        sent,
        start,
        _peer: peer,
        _alive: alive,
    }
}

impl Link {
    /// Sleeps until `ms` after the start.
    async fn at(&self, ms: u64) {
        sleep_until(self.start + Duration::from_millis(ms)).await;
    }

    async fn beat_at(&self, ms: u64) {
        self.at(ms).await;
        self.pace.beat();
    }

    fn keepalives(&self) -> Vec<u128> {
        keepalives(&self.sent, self.start)
    }
}
