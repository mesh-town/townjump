//! Receive window that grows by itself (token `UDX_FIX=rwa`, see `fix.rs`).
//! The window starts at the floor and grows to `k` times what one round trip delivers, never above the cap set by
//! `set_recv_window_max`. It goes down only behind a slow reader (see `shrink_target`), and only as the reader takes
//! bytes (`Auto::shrink_to`, applied in `release_read`). The state and the step are pure: no socket, no clock inside (time comes in
//! as an argument). `grow_target` is the single place that decides "grow or not, and to how much".
use std::time::{Duration, Instant};

/// Bytes counted `max / 8` ahead of the mark: spare for packets the sender wrote off as lost.
const SPARE_DIVISOR: u32 = 8;

/// A streak needs at least this many closed epochs and this much time before it may lower the window.
const STREAK_EPOCHS: u32 = 8;
const STREAK_MIN: Duration = Duration::from_secs(1);

/// Closed epochs in a row where the window stayed more than half full of unread bytes.
#[derive(Clone, Copy, Debug, Default)]
struct Streak {
    n: u32,
    taken: u64,
    taken_max: u64,
    start: Option<Instant>,
}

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
    streak: Streak,
    /// Window the reader's releases lower the maximum to; `None` — no shrink.
    pub(super) shrink_to: Option<u32>,
    /// Largest `taken` among epochs closed since the last `ZR` line.
    pub(super) tk_max_sec: u64,
    /// Token `rwp`: grow by pressure (see `pressure_grow`).
    pub(super) pressure: bool,
    /// First-time DATA bytes since the last growth of any kind.
    since_growth: u64,
    /// Growths by pressure over the stream's life.
    pub(super) pressure_grows: u64,
}

/// The window a slow reader needs, or `None` to keep the current one. `taken` is the sum of the reader's takes over the
/// streak, `taken_max` the largest take of one epoch, `rtt` and `span` the RTT estimate and the streak's length.
/// Needs more than `max / 2` - no shrink.
pub(super) fn shrink_target(
    k: u32,
    max: u32,
    rtt: Duration,
    taken: u64,
    taken_max: u64,
    span: Duration,
) -> Option<u32> {
    let span_us = span.as_micros().max(1);
    let by_rate = u128::from(k) * u128::from(taken) * rtt.as_micros() / span_us;
    let need = by_rate
        .max(u128::from(taken_max) * 2)
        .max(u128::from(super::recv_window::MIN_RECV_WINDOW));
    (need <= u128::from(max / 2)).then_some(need as u32)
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
            streak: Streak::default(),
            shrink_to: None,
            tk_max_sec: 0,
            pressure: false,
            since_growth: 0,
            pressure_grows: 0,
        }
    }

    /// Pressure growth, run before the epoch check on every first-time DATA of `bytes`. `unread` is the in-order
    /// unread count, `ooo` the out-of-order bytes. The window doubles (up to `cap`) when all three hold: more than
    /// half of it is occupied, the reader keeps up (`unread < max / 4`), and at least `max / 4` new bytes came in
    /// since the last growth. RTT and epoch do not matter.
    pub(super) fn pressure_grow(
        &mut self,
        bytes: usize,
        unread: usize,
        ooo: usize,
        max: u32,
        cap: u32,
    ) -> Option<u32> {
        self.since_growth += bytes as u64;
        if !self.pressure {
            return None;
        }
        let (max, unread) = (u64::from(max), unread as u64);
        let busy = unread + ooo as u64;
        if busy <= max / 2 || unread >= max / 4 || self.since_growth < max / 4 {
            return None;
        }
        let new = (max * 2).min(u64::from(cap)) as u32;
        if u64::from(new) <= max {
            return None;
        }
        self.since_growth = 0;
        self.pressure_grows += 1;
        Some(new)
    }

    /// The reader took `n` bytes.
    pub(super) fn note_taken(&mut self, n: usize) {
        self.epoch_taken += n as u64;
    }

    /// `bytes` of DATA arrived for the first time; `unread` is the in-order unread count, `adv` and `max` are the
    /// window and the maximum after the packet. Returns the new window if it grows now.
    pub(super) fn on_data(
        &mut self,
        now: Instant,
        bytes: usize,
        unread: usize,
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
        self.close_epoch(now, start, unread, max, grown.is_some());
        self.epochs += 1;
        self.grows += u64::from(grown.is_some());
        if grown.is_some() {
            self.since_growth = 0;
        }
        self.epoch_rx = 0;
        self.epoch_taken = 0;
        self.epoch_start = Some(now);
        grown
    }

    /// Shrink bookkeeping at the close of an epoch that began at `start` (counters still hold the epoch's values).
    fn close_epoch(&mut self, now: Instant, start: Instant, unread: usize, max: u32, grew: bool) {
        let taken = self.epoch_taken;
        self.tk_max_sec = self.tk_max_sec.max(taken);
        let unread = unread as u64;
        let max = u64::from(max);
        if grew {
            self.shrink_to = None;
            self.streak = Streak::default();
            return;
        }
        if unread * 2 < max {
            self.streak = Streak::default();
            if unread * 4 < max {
                self.shrink_to = None;
            }
            return;
        }
        let s = &mut self.streak;
        s.start.get_or_insert(start);
        s.n += 1;
        s.taken += taken;
        s.taken_max = s.taken_max.max(taken);
        let span = now.saturating_duration_since(s.start.unwrap_or(start));
        let Some(rtt) = self.rtt else { return };
        if s.n < STREAK_EPOCHS || span < STREAK_MIN {
            return;
        }
        self.shrink_to = shrink_target(self.k, max as u32, rtt, s.taken, s.taken_max, span);
        self.streak = Streak::default();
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
#[path = "recv_pressure_tests.rs"]
mod pressure_tests;
#[cfg(test)]
#[path = "recv_shrink_tests.rs"]
mod shrink_tests;
#[cfg(test)]
#[path = "recv_auto_tests.rs"]
mod tests;
