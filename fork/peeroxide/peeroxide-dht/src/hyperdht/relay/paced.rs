//! The stream of the control connection to a blind relay: its keepalives follow the pace of the node, as those of
//! the tunnels do. Not from the JS reference, where every connection has its own timer.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(test)]
use tokio::sync::watch;

use crate::pace::{Change, PaceWatch};
use crate::protomux::FramedStream;
use crate::secret_stream::{BEAT_GRACE, BEAT_LIMIT, DEFAULT_KEEP_ALIVE, SecretStream};

/// A secret stream that reads the pace while it waits for a frame.
pub(super) struct Paced<T> {
    stream: SecretStream<T>,
    pace: PaceWatch,
    /// The period with own timers.
    keep_alive: Duration,
    #[cfg(test)]
    seen: watch::Sender<Option<Duration>>,
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Paced<T> {
    /// Sets the keepalive for the present mode. A zero `keep_alive` means [`DEFAULT_KEEP_ALIVE`]. Call from within
    /// a Tokio runtime.
    pub(super) fn new(stream: SecretStream<T>, pace: PaceWatch, keep_alive: Duration) -> Self {
        let mode = match pace.mode() {
            true => Change::OnBeat,
            false => Change::OwnTimers,
        };
        let keep_alive = match keep_alive.is_zero() {
            true => DEFAULT_KEEP_ALIVE,
            false => keep_alive,
        };
        let mut paced = Self {
            stream,
            pace,
            keep_alive,
            #[cfg(test)]
            seen: watch::Sender::new(None),
        };
        paced.apply(mode);
        paced
    }

    /// The time to the next keepalive, as it was after the last change of the pace.
    #[cfg(test)]
    pub(super) fn keep_alive_seen(&self) -> watch::Receiver<Option<Duration>> {
        self.seen.subscribe()
    }

    fn apply(&mut self, change: Change) {
        match change {
            Change::OnBeat => self.stream.set_keep_alive(BEAT_LIMIT),
            Change::OwnTimers => self.stream.set_keep_alive(self.keep_alive),
            Change::Beat => self.stream.keep_alive_within(BEAT_GRACE),
        }
        #[cfg(test)]
        self.seen.send_replace(self.stream.keep_alive_in());
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> FramedStream for Paced<T> {
    /// Cancel safe, as both waits are. The poll of the stream after a change arms its new timer.
    async fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            tokio::select! {
                biased;
                change = self.pace.change() => self.apply(change),
                frame = self.stream.read_frame() => return frame,
            }
        }
    }

    async fn write_frame(&mut self, data: &[u8]) -> io::Result<()> {
        self.stream.write_frame(data).await
    }
}

#[cfg(test)]
#[path = "paced_tests.rs"]
mod tests;
