// JS: libudx/src/udx.c (udx_stream_t.recv_rwnd_max, send_ack: 267-277, 915)
//! The receive window we advertise: the maximum less the bytes received and not yet read (in-order, still queued for the
//! reader, and out-of-order). Related: `receive.rs` (counting), `wire.rs` (the header), `handle.rs` and `async_stream/read.rs` (release).

use super::*;

/// Floor of the window maximum: `set_recv_window_max` never goes below it, so the window cannot be pinned shut.
pub(super) const MIN_RECV_WINDOW: u32 = 65_536;

/// The window is reopened by a pure ACK when it crosses a multiple of `max / WINDOW_UPDATE_DIVISOR`.
pub(super) const WINDOW_UPDATE_DIVISOR: u32 = 4;

/// Multiplier of the automatic rule switched on by the `recv_window_auto` field (the same as `UDX_FIX=rwa4`).
pub(super) const AUTO_FIELD_K: u32 = 4;

/// A reader's release (or a bigger maximum) is worth an ACK: the window grew across a multiple of `max / 4` and was
/// below the last step before it (a reader that keeps up never sends extra ACKs).
pub(super) fn window_update_due(old: u32, new: u32, max: u32) -> bool {
    let step = (max / WINDOW_UPDATE_DIVISOR).max(1);
    new / step > old / step && old / step < WINDOW_UPDATE_DIVISOR - 1
}

/// Writes `window` into a built packet (header bytes 8..12) just before it goes out; DESTROY keeps window 0.
pub(super) fn stamp_window(packet: &mut [u8], window: u32) {
    if packet.len() >= HEADER_SIZE && packet[2] & FLAG_DESTROY == 0 {
        packet[8..12].copy_from_slice(&window.to_le_bytes());
    }
}

impl StreamInner {
    /// Bytes received and not yet read, out-of-order included.
    pub(super) fn recv_queued(&self) -> u64 {
        (self.unread + self.recv_buf_bytes) as u64
    }

    /// The ceiling of the window this stream advertises (the value of `set_recv_window_max`).
    pub(crate) fn recv_window_max(&self) -> u32 {
        self.recv_rwnd_cap
    }

    /// Switches the automatic window on with multiplier `k`: the window restarts at the floor.
    #[cfg(test)]
    pub(super) fn enable_auto(&mut self, k: u32) {
        self.auto = Some(recv_auto::Auto::new(k));
        self.recv_rwnd_max = MIN_RECV_WINDOW.min(self.recv_rwnd_cap);
    }

    /// First-time DATA of `bytes` was accepted (counters already updated): the automatic window may grow.
    /// Runs before the ACK of this packet, so the new window goes out in it.
    pub(super) fn auto_data(&mut self, bytes: usize, now: Instant) {
        if bytes == 0 {
            return;
        }
        let max = self.recv_rwnd_max;
        // Near the node's budget the window stops growing: the ceiling is the current maximum.
        let cap = if self.budget_nearly_used() {
            max
        } else {
            self.recv_rwnd_cap
        };
        let adv = self.advertised_window();
        let unread = self.unread;
        let ooo = self.recv_buf_bytes;
        let holders = self.budget.as_ref().map_or(0, |s| s.budget().holders());
        let pressed = self.auto.as_mut().and_then(|a| {
            a.holders = holders;
            a.pressure_grow(bytes, unread, ooo, max, cap, now)
        });
        let max = pressed.unwrap_or(max);
        if let Some(p) = pressed {
            self.recv_rwnd_max = p;
        }
        let adv = if pressed.is_some() {
            self.advertised_window()
        } else {
            adv
        };
        if let Some(new) = self
            .auto
            .as_mut()
            .and_then(|a| a.on_data(now, bytes, unread, adv, max, cap))
        {
            self.recv_rwnd_max = new;
        }
    }

    /// The window for the header of an outgoing packet; remembers it as the one the peer now holds.
    pub(super) fn sent_window(&self) -> u32 {
        let w = self.advertised_window();
        self.last_sent_window.set(Some(w));
        w
    }

    /// The window to put into the header of an outgoing packet.
    /// With a node budget the window is also at most the remainder of the budget, but never below what keeps the
    /// stream alive: the floor less what it already holds.
    pub(super) fn advertised_window(&self) -> u32 {
        let queued = self.recv_queued().min(u64::from(u32::MAX)) as u32;
        let own = self.recv_rwnd_max.saturating_sub(queued);
        let Some(share) = self.budget.as_ref() else {
            return own;
        };
        let floor = MIN_RECV_WINDOW.saturating_sub(queued);
        own.min(self.budget_share(share).max(floor))
    }

    /// This stream's part of the budget remainder: the remainder divided by the streams that hold bytes, and by one
    /// more when this stream holds none (it counts itself).
    fn budget_share(&self, share: &recv_share::RecvShare) -> u32 {
        let b = share.budget();
        let rest = b.limit().saturating_sub(b.used()).min(u64::from(u32::MAX));
        let n = b.holders() as u64 + u64::from(share.held() == 0);
        (rest / n.max(1)) as u32
    }

    /// `used` of the node's budget is at least 3/4 of its limit.
    fn budget_nearly_used(&self) -> bool {
        self.budget.as_ref().is_some_and(|s| {
            let b = s.budget();
            u128::from(b.used()) * 4 >= u128::from(b.limit()) * 3
        })
    }

    /// The maximum the update step is counted from: the window cannot open wider than the budget.
    pub(super) fn update_step_max(&self, old: u32) -> u32 {
        let Some(s) = self.budget.as_ref() else {
            return self.recv_rwnd_max;
        };
        let b = s.budget();
        let step_max = self
            .recv_rwnd_max
            .min(self.budget_share(s).max(MIN_RECV_WINDOW));
        // The peer holds less than the floor (the budget was spent when it got the window): the window cannot open
        // far, so count the step from the floor, and wake the peer as soon as it can send again.
        if old < MIN_RECV_WINDOW || b.limit().saturating_sub(b.used()) < u64::from(MIN_RECV_WINDOW)
        {
            return step_max.min(MIN_RECV_WINDOW);
        }
        step_max
    }

    /// Takes (and gives back) bytes of the node budget along with `unread`.
    pub(super) fn share_add(&mut self, n: usize) {
        if let Some(s) = self.budget.as_mut() {
            s.add(n);
        }
    }

    pub(super) fn share_sub(&mut self, n: usize) {
        if let Some(s) = self.budget.as_mut() {
            s.sub(n);
        }
    }

    /// Out-of-order bytes left `recv_buf` (the bytes that enter it are counted in `receive.rs`).
    pub(super) fn buf_sub(&mut self, n: usize) {
        self.recv_buf_bytes -= n;
        self.share_sub(n);
    }

    /// Joins the node budget (before the first data). Bytes already held move over.
    pub(crate) fn set_recv_budget(&mut self, budget: Arc<RecvBudget>) {
        self.budget = Some(match self.budget.take() {
            Some(old) => old.moved_to(budget),
            None => {
                let mut s = recv_share::RecvShare::new(budget);
                s.add(self.unread + self.recv_buf_bytes);
                s
            }
        });
    }

    /// Switches the automatic rule (multiplier 4) on or off (before the first data). The token `UDX_FIX=rwaN`
    /// is stronger: with it the rule is on with the token's multiplier whatever `on` says, and it grows by
    /// pressure only with the token `rwp`. A rule that the field creates also grows by pressure.
    pub(crate) fn set_recv_window_auto(&mut self, on: bool) {
        let token = fix::rwa_k();
        let k = token.or(on.then_some(AUTO_FIELD_K));
        match (k, self.auto.is_some()) {
            (Some(k), false) => {
                let mut auto = recv_auto::Auto::new(k);
                auto.set_gate_from_env();
                if token.is_none() {
                    auto.pressure = true;
                    log_field_rule(k);
                }
                self.auto = Some(auto);
                self.recv_rwnd_max = MIN_RECV_WINDOW.min(self.recv_rwnd_cap);
            }
            (None, true) => {
                self.auto = None;
                self.recv_rwnd_max = self.recv_rwnd_cap;
            }
            _ => {}
        }
    }

    /// `n` bytes of `Data` went to the reader's channel (under the same lock, before the send).
    pub(super) fn note_unread(&mut self, n: usize) {
        self.unread += n;
        self.share_add(n);
    }

    /// The reader took `n` bytes (or the channel is gone). `true` — the window grew enough to send an update.
    pub(crate) fn release_read(&mut self, n: usize) -> bool {
        // The peer holds the window of the last packet: the budget may have changed since (another stream).
        let old = self
            .last_sent_window
            .get()
            .unwrap_or_else(|| self.advertised_window());
        let before = self.unread;
        self.unread = self.unread.saturating_sub(n);
        let released = before - self.unread;
        self.share_sub(released);
        if let Some(auto) = self.auto.as_mut() {
            auto.note_taken(released, Instant::now());
            // Lower the maximum by half of what the reader took: the advertised edge still moves forward.
            if let Some(to) = auto.shrink_to.filter(|&to| self.recv_rwnd_max > to) {
                self.recv_rwnd_max = to.max(self.recv_rwnd_max - (released / 2) as u32);
            }
        }
        self.zr_state();
        self.zr_tick();
        window_update_due(old, self.advertised_window(), self.update_step_max(old))
    }

    /// An out-of-order packet of `n` bytes fits the window (and the node budget, or the floor); an in-order one is
    /// always taken (a retransmission ignores the window).
    pub(super) fn ooo_fits(&self, n: usize) -> bool {
        let queued = self.recv_queued() + n as u64;
        if queued > u64::from(self.recv_rwnd_max) {
            return false;
        }
        match self.budget.as_ref() {
            None => true,
            Some(s) => {
                let b = s.budget();
                b.used() + n as u64 <= b.limit() || queued <= u64::from(MIN_RECV_WINDOW)
            }
        }
    }

    /// New maximum (not below `MIN_RECV_WINDOW`). `true` — the window grew enough to send an update.
    pub(crate) fn set_recv_window_max(&mut self, bytes: u32) -> bool {
        let old = self.advertised_window();
        self.recv_rwnd_cap = bytes.max(MIN_RECV_WINDOW);
        self.recv_rwnd_max = if self.auto.is_some() {
            self.recv_rwnd_max.min(self.recv_rwnd_cap)
        } else {
            self.recv_rwnd_cap
        };
        window_update_due(old, self.advertised_window(), self.update_step_max(old))
    }

    /// A pure ACK with the current window; nothing without a runtime (the next ACK or the probe answer carries it).
    pub(crate) fn send_window_update(&self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            send_ack(self);
        }
    }
}

impl UdxStream {
    /// Joins the node's receive budget (before the first data): the window is also limited by what the budget has left.
    pub fn set_recv_budget(&self, budget: Arc<RecvBudget>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_recv_budget(budget);
    }

    /// Switches the automatic receive window (multiplier 4) on or off (before the first data).
    pub fn set_recv_window_auto(&self, on: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.set_recv_window_auto(on);
    }

    /// Sets the largest receive window this stream advertises (default 4 MiB, floor 64 KiB). Bytes received and not
    /// yet read count against it. A bigger window is announced to the peer when it grows enough.
    pub fn set_recv_window_max(&self, bytes: u32) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.set_recv_window_max(bytes) {
            inner.send_window_update();
        }
    }
}

/// Logs once per process that the field made the rule and that it grows by pressure.
fn log_field_rule(k: u32) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::info!("receive window auto, k={k}: grows by pressure (node field)"));
}

#[cfg(test)]
#[path = "recv_window_tests.rs"]
mod tests;
