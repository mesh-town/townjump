//! The `UdxAsyncStream` struct, its constructor and stats snapshot; read, write and close logic is in the sibling files.
// JS: udx-native/lib/stream.js

use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::read::ReadState;
use super::write::InFlight;
use crate::native::stream::{StreamEvent, StreamInner, WRITE_HIGH_WATERMARK};

/// Adapter that implements [`tokio::io::AsyncRead`] and [`tokio::io::AsyncWrite`]
/// over a [`crate::UdxStream`].
///
/// Created via [`crate::UdxStream::into_async_stream`]. Higher layers
/// (e.g. SecretStream) wrap this for encrypted I/O.
///
/// Writes are accepted without waiting for ACK while the unacknowledged payload is
/// within the write budget (see [`Self::WRITE_HIGH_WATER`]); `flush` waits for the
/// ACK of everything accepted.
/// Dropping the adapter before the stream has ended cleanly sends DESTROY, so the
/// peer's reader fails with `ConnectionReset` (as `stream.destroy()` does in JS).
pub struct UdxAsyncStream {
    pub(super) inner: Arc<Mutex<StreamInner>>,
    pub(super) local_id: u32,
    pub(super) read_rx: mpsc::UnboundedReceiver<StreamEvent>,
    pub(super) read_buf: Vec<u8>,
    pub(super) read_pos: usize,
    pub(super) read_state: ReadState,
    pub(super) in_flight: InFlight,
    pub(super) processor: Option<JoinHandle<()>>,
    pub(super) fin_queued: bool,
    pub(super) write_done: bool,
    pub(super) read_stats: super::read::ReadPath,
    pub(super) write_stats: super::write::WritePath,
}

impl UdxAsyncStream {
    /// Sender state snapshot (RTT, window, pacing, counters) for diagnostics.
    pub fn stats(&self) -> crate::UdxStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stats()
    }

    /// Sets the largest receive window this stream advertises (default 4 MiB, floor 64 KiB); see
    /// [`crate::UdxStream::set_recv_window_max`].
    pub fn set_recv_window_max(&self, bytes: u32) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.set_recv_window_max(bytes) {
            inner.send_window_update();
        }
    }

    /// Sets how long the stream repeats packets without an answer before it fails, for a peer that sleeps.
    /// `None` (the default) means six repeats, as in C libudx. It applies to a live stream at once: an answer from
    /// the peer starts a new period, and the pause between repeats doubles until the limit ends.
    pub fn set_silence_limit(&self, limit: Option<std::time::Duration>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_silence_limit(limit);
    }

    /// The limit set by [`Self::set_silence_limit`].
    pub fn silence_limit(&self) -> Option<std::time::Duration> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.silence_limit()
    }

    #[cfg(test)]
    pub(crate) fn inner_for_test(&self) -> Arc<Mutex<StreamInner>> {
        Arc::clone(&self.inner)
    }

    /// See [`crate::UdxStream::set_recv_budget`].
    pub fn set_recv_budget(&self, budget: std::sync::Arc<crate::RecvBudget>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_recv_budget(budget);
    }

    /// See [`crate::UdxStream::set_recv_window_auto`].
    pub fn set_recv_window_auto(&self, on: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_recv_window_auto(on);
    }

    /// Stream identifier in the socket table, the same value as [`crate::UdxStream::local_id`].
    pub fn local_id(&self) -> u32 {
        self.local_id
    }

    /// The largest receive window this stream advertises, as set by [`Self::set_recv_window_max`].
    pub fn recv_window_max(&self) -> u32 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.recv_window_max()
    }

    /// Sets the write threshold; see [`crate::UdxStream::set_write_high_watermark`].
    pub fn set_write_high_watermark(&self, bytes: usize) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_write_high_watermark(bytes);
    }

    /// Caps the send window; see [`crate::UdxStream::set_send_window_max`].
    pub fn set_send_window_max(&self, bytes: u32) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_send_window_max(bytes);
    }

    /// A handle that keeps reporting the peer's current address after the stream is split or moved.
    pub fn peer(&self) -> crate::StreamPeer {
        crate::StreamPeer(Arc::clone(&self.inner))
    }

    /// Base of the write budget, equal to C libudx `UDX_HIGH_WATERMARK` (udx.c:47).
    /// `poll_write` accepts data while the payload not yet ACKed or SACKed is below
    /// `WRITE_HIGH_WATER + min(cwnd * mss, peer receive window)`, and returns `Pending`
    /// otherwise (with any room above zero it still accepts up to 64 KiB, so a write may
    /// overshoot the budget by up to 64 KiB - 1); every ACK and SACK frees its own bytes at once. Releasing only
    /// on the cumulative ACK would cap the flight behind a head hole, so SACKed bytes are
    /// freed too, as in C.
    pub const WRITE_HIGH_WATER: usize = WRITE_HIGH_WATERMARK;

    pub(crate) fn new(
        inner: Arc<Mutex<StreamInner>>,
        read_rx: mpsc::UnboundedReceiver<StreamEvent>,
        processor: Option<JoinHandle<()>>,
        local_id: u32,
    ) -> Self {
        Self {
            inner,
            local_id,
            read_rx,
            read_buf: Vec::new(),
            read_pos: 0,
            read_state: ReadState::Open,
            in_flight: InFlight::default(),
            processor,
            fin_queued: false,
            write_done: false,
            read_stats: Default::default(),
            write_stats: Default::default(),
        }
    }
}

impl Unpin for UdxAsyncStream {}
