//! Keepalive (empty frame) and idle-timeout timers of `SecretStream`.
//!
//! The timers are polled by `poll_read`/`read()` of the whole stream and by `read()` of the reading
//! half after `into_split`: a stream nobody reads from sends no keepalive. The write paths only
//! look at the idle-timeout deadline (they never poll its timer, so they cannot steal the reader's
//! wakeup): once it has passed, a write fails with `TimedOut`, even if nobody reads.
// JS: @hyperswarm/secret-stream/index.js

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{Instant, Sleep};

use super::fanout::Fanout;
use super::frame::encode_frame;
use super::session::SecretStream;

/// Keepalive period of a new stream: hyperdht's `connectionKeepAlive` (5000 ms) for every connection.
pub const DEFAULT_KEEP_ALIVE: Duration = Duration::from_secs(5);
/// The period when the keepalives go out on a beat of 20 s or less, ours or of the peer: it matters only when the beats stop.
/// Shorter than the 30 s after which many NATs close a mapping.
pub const BEAT_LIMIT: Duration = Duration::from_secs(25);
/// On the beat a stream waits this long for a write of its owner, which makes the keepalive needless.
pub const BEAT_GRACE: Duration = Duration::from_millis(250);

/// One timer that restarts its full period on `refresh` (JS `Timeout.refresh()`).
struct Ticker {
    period: Duration,
    sleep: Pin<Box<Sleep>>,
}

impl Ticker {
    /// Zero switches the timer off (JS `setKeepAlive(0)`, `setTimeout(0)`).
    fn start(period: Duration) -> Option<Self> {
        (!period.is_zero()).then(|| Self {
            period,
            sleep: Box::pin(tokio::time::sleep(period)),
        })
    }

    fn refresh(&mut self) {
        self.fire_in(self.period);
    }

    /// Moves the deadline and keeps the waker of the reader that waits.
    fn fire_in(&mut self, wait: Duration) {
        self.sleep.as_mut().reset(Instant::now() + wait);
    }

    fn is_expired(&mut self, cx: &mut Context<'_>) -> bool {
        self.sleep.as_mut().poll(cx).is_ready()
    }

    /// The deadline has passed. Reads the clock only: registers no waker.
    fn is_past(&self) -> bool {
        self.sleep.deadline() <= Instant::now()
    }

    /// Periodic timer (JS `Timeout.on`): an expiry starts the next period.
    fn poll_tick(&mut self, cx: &mut Context<'_>) -> bool {
        if !self.is_expired(cx) {
            return false;
        }
        self.refresh();
        // The fired timer has dropped our waker: register it for the new deadline.
        let _ = self.is_expired(cx);
        true
    }
}

/// The two timers of one stream; `None` is off.
pub(super) struct Timers {
    keep_alive: Option<Ticker>,
    /// When something left our side for the last time.
    last_tx: Option<Instant>,
    /// Incoming bytes move the keepalive too.
    rx_moves_keep_alive: bool,
    /// The END of our side went out: the keepalive stays off.
    tx_ended: bool,
    timeout: Option<Ticker>,
}

/// Whether an empty keepalive frame has to go out now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum KeepAliveDue {
    Yes,
    No,
}

impl From<bool> for KeepAliveDue {
    fn from(due: bool) -> Self {
        match due {
            true => Self::Yes,
            false => Self::No,
        }
    }
}

/// The idle timeout expired.
pub(super) struct TimedOut;

impl Timers {
    /// Keepalive [`DEFAULT_KEEP_ALIVE`], no timeout (JS: timeout 0).
    pub(super) fn new() -> Self {
        Self {
            keep_alive: Ticker::start(DEFAULT_KEEP_ALIVE),
            last_tx: None,
            rx_moves_keep_alive: false,
            tx_ended: false,
            timeout: None,
        }
    }

    pub(super) fn set_keep_alive(&mut self, period: Duration, rx_moves: bool) {
        self.rx_moves_keep_alive = rx_moves;
        if !self.tx_ended {
            self.keep_alive = Ticker::start(period);
        }
    }

    pub(super) fn keep_alive_within(&mut self, wait: Duration) {
        if self.last_tx.is_some_and(|at| at.elapsed() <= wait) {
            return;
        }
        if let Some(ticker) = &mut self.keep_alive {
            ticker.fire_in(wait);
        }
    }

    pub(super) fn set_timeout(&mut self, period: Duration) {
        self.timeout = Ticker::start(period);
    }

    /// Nothing may follow the END of our side: no more keepalives.
    pub(super) fn stop_keep_alive(&mut self) {
        self.tx_ended = true;
        self.keep_alive = None;
    }

    /// Something left our side (JS `_write`: `_keepAliveTimer.refresh()`).
    pub(super) fn tx_sent(&mut self) {
        self.last_tx = Some(Instant::now());
        if let Some(ticker) = &mut self.keep_alive {
            ticker.refresh();
        }
    }

    /// Time left to the next keepalive; `None` — off.
    pub(super) fn keep_alive_in(&self) -> Option<Duration> {
        let ticker = self.keep_alive.as_ref()?;
        Some(ticker.sleep.deadline() - Instant::now())
    }

    /// Raw bytes arrived (JS `_onrawdata`: `_timeoutTimer.refresh()`).
    pub(super) fn rx_seen(&mut self) {
        if let Some(ticker) = &mut self.timeout {
            ticker.refresh();
        }
        if let (true, Some(ticker)) = (self.rx_moves_keep_alive, &mut self.keep_alive) {
            ticker.refresh();
        }
    }

    /// The idle timeout is set and its deadline has passed (no waker registered).
    pub(super) fn timeout_passed(&self) -> bool {
        self.timeout.as_ref().is_some_and(Ticker::is_past)
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Result<KeepAliveDue, TimedOut> {
        let timed_out = self.timeout.as_mut().is_some_and(|t| t.is_expired(cx));
        if timed_out {
            return Err(TimedOut);
        }
        let due = self.keep_alive.as_mut().is_some_and(|t| t.poll_tick(cx));
        Ok(due.into())
    }
}

fn timed_out_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Stream timed out")
}

impl<T: AsyncRead + AsyncWrite + Unpin> SecretStream<T> {
    /// Send an empty message after `period` without outgoing traffic; zero switches keepalive off.
    ///
    /// New streams start with [`DEFAULT_KEEP_ALIVE`]. Call from within a Tokio runtime. The period starts
    /// again; a task that already waits in a read sees the change at its next poll, so wake it. After
    /// `shutdown` of our side nothing changes: the keepalive stays off.
    pub fn set_keep_alive(&mut self, period: Duration) {
        self.timers.set_keep_alive(period, false);
    }

    /// As [`Self::set_keep_alive`], but incoming bytes start the period again too: for a peer that sends on its own
    /// beat. While its packets come this side sends no keepalive; when they stop, the keepalives of this side hold
    /// the NAT mapping open.
    pub fn set_quiet_keep_alive(&mut self, period: Duration) {
        self.timers.set_keep_alive(period, true);
    }

    /// Send the next keepalive `wait` from now, unless something is written before or was written during the last
    /// `wait`; the later ones follow the period again. A task that waits in a read needs no wake. Nothing while the keepalive is off.
    pub fn keep_alive_within(&mut self, wait: Duration) {
        self.timers.keep_alive_within(wait);
    }

    /// Time left to the next keepalive if nothing is written; `None` — the keepalive is off.
    pub fn keep_alive_in(&self) -> Option<Duration> {
        self.timers.keep_alive_in()
    }

    /// Fail reads and writes with `TimedOut` after `period` without incoming bytes; zero (the
    /// default) switches the timeout off. Call from within a Tokio runtime.
    pub fn set_timeout(&mut self, period: Duration) {
        self.timers.set_timeout(period);
    }

    /// Next frame, timers first: expired timeout → `TimedOut`, keepalive due → sent.
    pub(super) fn poll_frame_timed(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Vec<u8>>>> {
        self.poll_timers(cx)?;
        self.poll_frame(cx)
    }

    /// Write paths: fail with `TimedOut` once the idle timeout has passed. Sends no keepalive.
    pub(super) fn check_timeout(&self) -> io::Result<()> {
        if self.timers.timeout_passed() {
            return Err(timed_out_error());
        }
        Ok(())
    }

    fn poll_timers(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let due = self.timers.poll(cx).map_err(|TimedOut| timed_out_error())?;
        match due {
            KeepAliveDue::Yes => self.send_keepalive(cx),
            KeepAliveDue::No => Ok(()),
        }
    }

    /// Best effort, like a write nobody waits for: what the transport does not take stays in `tx`,
    /// and no flush is requested (the empty frame only has to queue, as in the JS secret-stream).
    ///
    /// The transport holds one waker per direction and its write path may park on the ACK or the
    /// window, so the poll runs with a waker that wakes both this (reading) task and the one last
    /// seen polling the write side.
    fn send_keepalive(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let Some(writer) = self.writer_waker.clone() else {
            return self.send_keepalive_with(cx);
        };
        let waker = Fanout::waker(cx.waker(), &writer);
        self.send_keepalive_with(&mut Context::from_waker(&waker))
    }

    fn send_keepalive_with(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        // A frame `poll_write` has not finished is traffic already, and no second one fits in `tx`.
        let Poll::Ready(Ok(())) = self.poll_drain_tx(cx) else {
            return Ok(());
        };
        let frame = encode_frame(&self.encrypt.next(&[])).map_err(io::Error::other)?;
        self.io.set_tx(frame);
        let _ = self.poll_drain_tx(cx);
        Ok(())
    }
}
