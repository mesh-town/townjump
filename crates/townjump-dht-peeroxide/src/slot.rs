// JS: connection `c` from `dht.rawStreams` (hyperdht/index.js) — what `suspend()` tears down via `rawStreams.clear()`.
// See also: tunnels.rs (slot registry), stream.rs (`PeerStream` reads and writes through the slot).
use libudx::UdxAsyncStream;
use peeroxide_dht::hyperdht::PeerConnection;
use peeroxide_dht::secret_stream::SecretStream;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

/// hyperdht `connectionKeepAlive`: an empty message after 5 s without a write (client and server).
pub(crate) const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// The period when the keepalives go out on a beat of 20 s or less, ours or of the peer: it matters only when the beats stop.
/// Shorter than the 30 s after which many NATs close a mapping.
pub(crate) const BEAT_LIMIT: Duration = Duration::from_secs(25);

/// When a tunnel sends its keepalive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeepAlive {
    /// 5 s after the last write.
    Timer,
    /// On the beat of this node, at the latest 25 s after the last write.
    Beat,
    /// 25 s after the last packet in either direction: the peer sends on its beat.
    Quiet,
}

type Secret = SecretStream<UdxAsyncStream>;

/// Who waits on the slot: the reader and the writer are different tasks (`tokio::io::split`), each with its own Waker.
#[derive(Clone, Copy)]
pub(crate) enum Side {
    Read,
    Write,
}

#[derive(Default)]
struct Wakers {
    read: Option<Waker>,
    write: Option<Waker>,
}

/// A fork connection the adapter may abort on its own: `kill` drops it (DESTROY to the remote peer) and wakes the waiters.
pub(crate) struct Slot {
    conn: Mutex<Option<PeerConnection>>,
    wakers: Mutex<Wakers>,
    pub remote_public_key: [u8; 32],
    pub remote_addr: Option<SocketAddr>,
    /// Id of our UDX stream (the one in the transport's log lines).
    pub local_stream_id: u32,
}

impl Slot {
    /// Enables the 5 s keepalive explicitly, not relying on the fork default. Needs a tokio runtime.
    pub fn new(mut conn: PeerConnection) -> Slot {
        conn.stream.set_keep_alive(KEEP_ALIVE);
        let local_stream_id = conn.stream.get_ref().local_id();
        Slot {
            local_stream_id,
            remote_public_key: conn.remote_public_key,
            remote_addr: conn.remote_addr,
            conn: Mutex::new(Some(conn)),
            wakers: Mutex::new(Wakers::default()),
        }
    }

    pub fn is_killed(&self) -> bool {
        lock(&self.conn).is_none()
    }

    /// Smoothed round-trip time of the live connection; `None` before the first sample and after `kill`.
    pub fn rtt(&self) -> Option<Duration> {
        let guard = lock(&self.conn);
        let srtt_ms = guard.as_ref()?.stream.get_ref().stats().srtt_ms;
        (srtt_ms != 0).then(|| Duration::from_millis(u64::from(srtt_ms)))
    }

    /// How long the live stream repeats packets to a silent peer (`UdxAsyncStream::set_silence_limit`); nothing after `kill`.
    pub fn set_silence_limit(&self, limit: Option<Duration>) {
        if let Some(conn) = lock(&self.conn).as_ref() {
            conn.stream.get_ref().set_silence_limit(limit);
        }
    }

    /// Sets the keepalive of the live stream; nothing after `kill`. The reader wakes: the stream polls the new timer from its task.
    pub fn set_keep_alive(&self, mode: KeepAlive) {
        if let Some(conn) = lock(&self.conn).as_mut() {
            match mode {
                KeepAlive::Timer => conn.stream.set_keep_alive(KEEP_ALIVE),
                KeepAlive::Beat => conn.stream.set_keep_alive(BEAT_LIMIT),
                KeepAlive::Quiet => conn.stream.set_quiet_keep_alive(BEAT_LIMIT),
            }
        }
        if let Some(reader) = &lock(&self.wakers).read {
            reader.wake_by_ref();
        }
    }

    /// The next keepalive of the live stream goes out `wait` from now, unless something is written before.
    pub fn keep_alive_within(&self, wait: Duration) {
        if let Some(conn) = lock(&self.conn).as_mut() {
            conn.stream.keep_alive_within(wait);
        }
    }

    /// Time left to the next keepalive of the live stream, `None` inside — off; `None` after `kill`.
    #[cfg(test)]
    pub fn keep_alive_in(&self) -> Option<Option<Duration>> {
        let guard = lock(&self.conn);
        Some(guard.as_ref()?.stream.keep_alive_in())
    }

    /// The silence limit of the live stream; `None` after `kill`.
    #[cfg(test)]
    pub fn silence_limit(&self) -> Option<Option<Duration>> {
        let guard = lock(&self.conn);
        Some(guard.as_ref()?.stream.get_ref().silence_limit())
    }

    /// The receive window limit of the live stream; `None` after `kill`.
    #[cfg(test)]
    pub fn recv_window_max(&self) -> Option<u32> {
        let guard = lock(&self.conn);
        Some(guard.as_ref()?.stream.get_ref().recv_window_max())
    }

    /// Polls the stream under the slot lock; after an abort — `ConnectionAborted`. The lock is held until the Waker is recorded,
    /// so that a `kill` landing between the poll and the record does not miss the waiter.
    pub fn poll_with<T>(
        &self,
        side: Side,
        cx: &mut Context<'_>,
        poll: impl FnOnce(Pin<&mut Secret>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut guard = lock(&self.conn);
        let Some(conn) = guard.as_mut() else {
            return Poll::Ready(Err(aborted()));
        };
        let polled = poll(Pin::new(&mut conn.stream), cx);
        if polled.is_pending() {
            self.remember(side, cx);
        }
        polled
    }

    /// Drops the connection (dropping `UdxAsyncStream` before end of stream sends DESTROY) and wakes the reader and the writer.
    pub fn kill(&self) {
        let conn = lock(&self.conn).take();
        drop(conn);
        let wakers = std::mem::take(&mut *lock(&self.wakers));
        [wakers.read, wakers.write]
            .into_iter()
            .flatten()
            .for_each(Waker::wake);
    }

    fn remember(&self, side: Side, cx: &Context<'_>) {
        let mut wakers = lock(&self.wakers);
        let waker = Some(cx.waker().clone());
        match side {
            Side::Read => wakers.read = waker,
            Side::Write => wakers.write = waker,
        }
    }
}

/// Local analogue of JS `destroy()`: the consumer's stream is aborted, not finished (error ≠ EOF).
pub(crate) fn aborted() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "tunnel closed by suspend")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
#[path = "slot_tests.rs"]
mod tests;
