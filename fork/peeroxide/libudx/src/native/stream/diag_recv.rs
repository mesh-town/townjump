//! The `ZR` probe (under `UDX_DIAG=r`): once a second a receiver snapshot per stream: window, unread bytes, out-of-order bytes,
//! receive rate and "time to receive one window". Prints only; window, ACK and send decisions do not change.
use super::now_us;
use crate::native::stream::StreamInner;
use std::time::{Duration, Instant};

/// Receiver state at the moment of a `ZR` line.
pub(in crate::native::stream) struct RecvView {
    /// `used` of the node budget the stream holds; `None` without one (no `nb` field in the line).
    pub(in crate::native::stream) nb: Option<u64>,
    /// Streams of the node that hold bytes (`nh` in the line, next to `nb`).
    pub(in crate::native::stream) nh: usize,
    pub(in crate::native::stream) rid: u32,
    /// `recv_rwnd_max`.
    pub(in crate::native::stream) max: u32,
    /// The window we advertise now.
    pub(in crate::native::stream) adv: u32,
    pub(in crate::native::stream) unread: usize,
    /// Out-of-order bytes (`recv_buf_bytes`).
    pub(in crate::native::stream) ooo: usize,
    /// `ReadStats.delivered`, bytes since stream start.
    pub(in crate::native::stream) delivered: u64,
    /// `recv_rwnd_cap`: the ceiling of the window.
    pub(in crate::native::stream) cap: u32,
    /// RTT estimate of the automatic window, us; `-1` — none (or the window is not automatic).
    pub(in crate::native::stream) rtt_us: i64,
    /// Epochs closed since the stream start (the line prints the second's share).
    pub(in crate::native::stream) epochs: u64,
    /// Growths since the stream start (the line prints the second's share).
    pub(in crate::native::stream) grows: u64,
    /// Largest `taken` among epochs closed in the second.
    pub(in crate::native::stream) tkmax: u64,
    /// Growths by pressure since the stream start (the line prints the second's share).
    pub(in crate::native::stream) pressure_grows: u64,
    /// Growths by pressure the gate refused since the stream start (the line prints the second's share).
    pub(in crate::native::stream) pressure_denied: u64,
    /// Shrink target, 0 — none.
    pub(in crate::native::stream) shrto: u32,
}

/// A "window time" mark: bytes counter, time and advertised window when the mark was set.
struct Mark {
    total: u64,
    at: Instant,
    adv: u32,
}

/// Counters of the current second and of the whole stream.
#[derive(Default)]
pub(in crate::native::stream) struct Zr {
    lid: u32,
    start: Option<Instant>,
    last: Option<Instant>,
    first_ms: Option<u64>,
    closed: bool,
    /// First-time DATA bytes since stream start.
    total: u64,
    rx: u64,
    rxp: u64,
    adv_min: Option<u32>,
    ooo_max: usize,
    rd_base: u64,
    mark: Option<Mark>,
    rw_n: u64,
    rw_last_us: u64,
    rw_min_us: Option<u64>,
    ep_base: u64,
    grow_base: u64,
    pg_base: u64,
    pgd_base: u64,
}

impl Zr {
    pub(in crate::native::stream) fn lid(&self) -> u32 {
        self.lid
    }

    pub(in crate::native::stream) fn set_lid(&mut self, lid: u32) {
        self.lid = lid;
    }

    /// The window or the out-of-order bytes may have changed.
    pub(in crate::native::stream) fn note_state(&mut self, adv: u32, ooo: usize) {
        self.adv_min = Some(self.adv_min.map_or(adv, |m| m.min(adv)));
        self.ooo_max = self.ooo_max.max(ooo);
    }

    /// `bytes` of DATA arrived for the first time (not a duplicate); `adv` and `ooo` are the state after it.
    pub(in crate::native::stream) fn note_data(
        &mut self,
        bytes: usize,
        adv: u32,
        ooo: usize,
        now: Instant,
    ) {
        self.note_state(adv, ooo);
        self.first_ms
            .get_or_insert_with(|| (now_us() / 1000) as u64);
        let before = self.total;
        self.total += bytes as u64;
        self.rx += bytes as u64;
        self.rxp += 1;
        let mark = self.mark.get_or_insert(Mark {
            total: before,
            at: now,
            adv,
        });
        if mark.adv > 0 && self.total - mark.total >= u64::from(mark.adv) {
            let us = now.saturating_duration_since(mark.at).as_micros() as u64;
            self.rw_n += 1;
            self.rw_last_us = us;
            self.rw_min_us = Some(self.rw_min_us.map_or(us, |m| m.min(us)));
            self.mark = Some(Mark {
                total: self.total,
                at: now,
                adv,
            });
        }
    }

    /// The line if a second has passed and there was DATA or unread bytes; the first call only starts the clock.
    pub(in crate::native::stream) fn tick(&mut self, now: Instant, v: &RecvView) -> Option<String> {
        let start = *self.start.get_or_insert(now);
        let last = *self.last.get_or_insert(now);
        if self.closed || now.duration_since(last) < Duration::from_secs(1) {
            return None;
        }
        self.last = Some(now);
        if self.rxp == 0 && v.unread == 0 {
            self.reset_second(v);
            return None;
        }
        Some(self.line(now.duration_since(start).as_millis() as u64, v))
    }

    /// The last line, at stream close: once, and only if the stream received anything.
    pub(in crate::native::stream) fn last_line(
        &mut self,
        now: Instant,
        v: &RecvView,
    ) -> Option<String> {
        if self.closed {
            return None;
        }
        self.closed = true;
        if self.first_ms.is_none() && v.unread == 0 {
            return None;
        }
        let start = *self.start.get_or_insert(now);
        Some(self.line(now.duration_since(start).as_millis() as u64, v))
    }

    fn reset_second(&mut self, v: &RecvView) {
        self.adv_min = Some(v.adv);
        self.ooo_max = v.ooo;
        self.rx = 0;
        self.rxp = 0;
        self.rd_base = v.delivered;
        self.rw_n = 0;
        self.rw_last_us = 0;
        self.ep_base = v.epochs;
        self.grow_base = v.grows;
        self.pg_base = v.pressure_grows;
        self.pgd_base = v.pressure_denied;
    }

    /// The `ZR` line (`t` is ms since the first call; `rw_min_us=-1` means no window time measured yet); second counters are reset.
    pub(in crate::native::stream) fn line(&mut self, t_ms: u64, v: &RecvView) -> String {
        let adv_min = self.adv_min.map_or(v.adv, |m| m.min(v.adv));
        let ooo_max = self.ooo_max.max(v.ooo);
        let rd = v.delivered.saturating_sub(self.rd_base);
        let line = format!(
            "ZR t={t_ms} lid={} rid={} max={} adv={} adv_min={adv_min} unread={} ooo={} ooo_max={ooo_max} rx={} rxp={} rd={rd} rw_n={} rw_last_us={} rw_min_us={} first_ms={} cap={} rtt_us={} ep={} grow={} tkmax={} shrto={} pg={} pgd={}{}",
            self.lid,
            v.rid,
            v.max,
            v.adv,
            v.unread,
            v.ooo,
            self.rx,
            self.rxp,
            self.rw_n,
            self.rw_last_us,
            self.rw_min_us.map_or(-1, |m| m as i64),
            self.first_ms.unwrap_or(0),
            v.cap,
            v.rtt_us,
            v.epochs.saturating_sub(self.ep_base),
            v.grows.saturating_sub(self.grow_base),
            v.tkmax,
            v.shrto,
            v.pressure_grows.saturating_sub(self.pg_base),
            v.pressure_denied.saturating_sub(self.pgd_base),
            v.nb.map_or(String::new(), |n| format!(" nb={n} nh={}", v.nh)),
        );
        self.reset_second(v);
        line
    }
}

/// Glue to the stream state. Every method does nothing without the `r` token (`on == false`) and prints nothing itself
/// in the `_at` form, so tests can read the line.
impl StreamInner {
    pub(in crate::native::stream) fn recv_view(&self) -> RecvView {
        RecvView {
            rid: self.remote_id,
            max: self.recv_rwnd_max,
            adv: self.advertised_window(),
            unread: self.unread,
            ooo: self.recv_buf_bytes,
            delivered: self.read_stats.delivered,
            cap: self.recv_rwnd_cap,
            rtt_us: self
                .auto
                .as_ref()
                .and_then(|a| a.rtt)
                .map_or(-1, |r| r.as_micros() as i64),
            epochs: self.auto.as_ref().map_or(0, |a| a.epochs),
            grows: self.auto.as_ref().map_or(0, |a| a.grows),
            tkmax: self.auto.as_ref().map_or(0, |a| a.tk_max_sec),
            pressure_grows: self.auto.as_ref().map_or(0, |a| a.pressure_grows),
            pressure_denied: self.auto.as_ref().map_or(0, |a| a.pressure_denied),
            nb: self.budget.as_ref().map(|s| s.budget().used()),
            nh: self.budget.as_ref().map_or(0, |s| s.budget().holders()),
            shrto: self.auto.as_ref().and_then(|a| a.shrink_to).unwrap_or(0),
        }
    }

    fn reset_tkmax(&mut self) {
        if let Some(a) = self.auto.as_mut() {
            a.tk_max_sec = 0;
        }
    }

    /// First-time DATA of `bytes` was accepted (state already updated).
    pub(in crate::native::stream) fn zr_data_at(&mut self, on: bool, bytes: usize, now: Instant) {
        if on && bytes > 0 {
            let (adv, ooo) = (self.advertised_window(), self.recv_buf_bytes);
            self.zr.note_data(bytes, adv, ooo, now);
        }
    }

    /// The window changed (the reader released bytes).
    pub(in crate::native::stream) fn zr_state_at(&mut self, on: bool) {
        if on {
            let (adv, ooo) = (self.advertised_window(), self.recv_buf_bytes);
            self.zr.note_state(adv, ooo);
        }
    }

    pub(in crate::native::stream) fn zr_tick_at(
        &mut self,
        on: bool,
        now: Instant,
    ) -> Option<String> {
        if !on {
            return None;
        }
        let v = self.recv_view();
        let line = self.zr.tick(now, &v);
        if line.is_some() {
            self.reset_tkmax();
        }
        line
    }

    pub(in crate::native::stream) fn zr_close_at(
        &mut self,
        on: bool,
        now: Instant,
    ) -> Option<String> {
        if !on {
            return None;
        }
        let v = self.recv_view();
        let line = self.zr.last_line(now, &v);
        if line.is_some() {
            self.reset_tkmax();
        }
        line
    }

    /// Entry points used by the receive, read, heartbeat and close paths.
    pub(in crate::native::stream) fn zr_data(&mut self, bytes: usize) {
        self.zr_data_at(super::mode().r, bytes, Instant::now());
    }

    pub(in crate::native::stream) fn zr_state(&mut self) {
        self.zr_state_at(super::mode().r);
    }

    pub(in crate::native::stream) fn zr_tick(&mut self) {
        if let Some(line) = self.zr_tick_at(super::mode().r, Instant::now()) {
            eprintln!("{line}");
        }
    }

    pub(in crate::native::stream) fn zr_close(&mut self) {
        if let Some(line) = self.zr_close_at(super::mode().r, Instant::now()) {
            eprintln!("{line}");
        }
    }
}

#[cfg(test)]
#[path = "diag_recv_tests.rs"]
mod tests;
