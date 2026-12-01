//! Receive window that grows by itself (token `UDX_FIX=rwa`, see `fix.rs`).
//! The window starts at the floor and grows to `k` times what one round trip delivers, never above the cap set by
//! `set_recv_window_max`. It never shrinks. The state and the step are pure: no socket, no clock inside (time comes in
//! as an argument). `grow_target` is the single place that decides "grow or not, and to how much".
use std::time::{Duration, Instant};

/// Bytes counted `max / 8` ahead of the mark: spare for packets the sender wrote off as lost.
const SPARE_DIVISOR: u32 = 8;

/// RTT mark: the sample is taken when the total passes `target`.
#[derive(Clone, Copy, Debug)]
struct Mark {
    target: u64,
    at: Instant,
}

/// Per-stream state of the automatic window.
#[derive(Clone, Debug)]
pub(super) struct Auto {
    k: u32,
    /// First-time DATA bytes over the stream's life.
    total: u64,
    /// First-time DATA bytes in the current epoch.
    pub(super) epoch_rx: u64,
    /// Bytes the reader took in the current epoch.
    pub(super) epoch_taken: u64,
    pub(super) epoch_start: Option<Instant>,
    mark: Option<Mark>,
    /// Lifetime minimum of the samples.
    pub(super) rtt: Option<Duration>,
    /// Epochs closed over the stream's life (discarded ones included).
    pub(super) epochs: u64,
    /// Growths over the stream's life.
    pub(super) grows: u64,
}

/// The new window, or `None` to keep the current one. `rx` and `taken` are the epoch counters.
pub(super) fn grow_target(k: u32, max: u32, cap: u32, rx: u64, taken: u64) -> Option<u32> {
    let target = u64::from(k) * rx.min(taken);
    if target <= u64::from(max) {
        return None;
    }
    let step = u64::from(k) * u64::from(max);
    let new = target.min(step).min(u64::from(cap)) as u32;
    (new > max).then_some(new)
}

impl Auto {
    pub(super) fn new(k: u32) -> Self {
        Auto {
            k,
            total: 0,
            epoch_rx: 0,
            epoch_taken: 0,
            epoch_start: None,
            mark: None,
            rtt: None,
            epochs: 0,
            grows: 0,
        }
    }

    /// The reader took `n` bytes.
    pub(super) fn note_taken(&mut self, n: usize) {
        self.epoch_taken += n as u64;
    }

    /// `bytes` of DATA arrived for the first time; `adv` and `max` are the window and the maximum after the packet.
    /// Returns the new window if it grows now.
    pub(super) fn on_data(
        &mut self,
        now: Instant,
        bytes: usize,
        adv: u32,
        max: u32,
        cap: u32,
    ) -> Option<u32> {
        self.total += bytes as u64;
        self.epoch_rx += bytes as u64;
        let start = *self.epoch_start.get_or_insert(now);
        self.sample(now, adv, max);
        let rtt = self.rtt?;
        let elapsed = now.saturating_duration_since(start);
        if elapsed < rtt {
            return None;
        }
        let grown = if elapsed > rtt * 2 {
            None
        } else {
            grow_target(self.k, max, cap, self.epoch_rx, self.epoch_taken)
        };
        self.epochs += 1;
        self.grows += u64::from(grown.is_some());
        self.epoch_rx = 0;
        self.epoch_taken = 0;
        self.epoch_start = Some(now);
        grown
    }

    /// RTT: the sender writes a byte beyond the edge of the window only after an ACK sent no earlier than the mark.
    fn sample(&mut self, now: Instant, adv: u32, max: u32) {
        let new = Mark {
            target: self.total + u64::from(adv) + u64::from(max / SPARE_DIVISOR),
            at: now,
        };
        match self.mark {
            Some(m) if self.total > m.target => {
                let s = now.saturating_duration_since(m.at);
                self.rtt = Some(self.rtt.map_or(s, |r| r.min(s)));
                self.mark = Some(new);
            }
            Some(_) => {}
            None => self.mark = Some(new),
        }
    }
}

#[cfg(test)]
#[path = "recv_auto_tests.rs"]
mod tests;
