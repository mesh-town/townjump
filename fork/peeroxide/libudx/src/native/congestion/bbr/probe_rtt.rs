//! Drain check, min-RTT tracking, and the ProbeRtt dwell.

use super::*;

impl BbrState {
    /// Transition from Drain to ProbeBw once the queue has drained.
    pub(super) fn check_drain(&mut self, inflight: u32, mss: u32, now: Instant) -> Option<u32> {
        let mut ssthresh_out = None;
        if self.mode == BbrMode::Startup && self.full_bw_reached {
            tracing::debug!(from = ?BbrMode::Startup, to = ?BbrMode::Drain, "bbr: mode transition");
            self.mode = BbrMode::Drain;
            ssthresh_out = Some(self.target_cwnd(self.bw, 1.0, self.min_rtt_ms, mss));
        }
        if self.mode == BbrMode::Drain {
            let target = self.target_cwnd(self.bw, 1.0, self.min_rtt_ms, mss);
            if inflight <= target {
                self.reset_probe_bw_mode(now);
            }
        }
        ssthresh_out
    }

    /// Update minimum RTT estimate and handle ProbeRtt entry / exit.
    pub(super) fn update_min_rtt(
        &mut self,
        rs: &RateSample,
        cwnd: u32,
        delivered: u32,
        inflight: u32,
        now: Instant,
    ) {
        let min_rtt_expired = self
            .min_rtt_stamp
            .and_then(|stamp| now.checked_duration_since(stamp))
            .map(|d| d.as_millis() as u64 > BBR_MIN_RTT_INTERVAL_MS)
            .unwrap_or(false);

        if rs.rtt_ms > 0 && (self.min_rtt_ms == 0 || rs.rtt_ms < self.min_rtt_ms || min_rtt_expired)
        {
            self.min_rtt_ms = rs.rtt_ms;
            self.min_rtt_stamp = Some(now);
        }

        // Enter ProbeRtt if the min-RTT sample has gone stale.
        if min_rtt_expired && !self.idle_restart && self.mode != BbrMode::ProbeRtt {
            tracing::debug!(from = ?self.mode, to = ?BbrMode::ProbeRtt, "bbr: mode transition");
            self.mode = BbrMode::ProbeRtt;
            self.save_cwnd(cwnd);
            self.probe_rtt_done_stamp = None;
            self.probe_rtt_round_done = false;
        }

        self.update_probe_rtt(delivered, inflight, now);

        if rs.delivered > 0 {
            self.idle_restart = false;
        }
    }

    /// ProbeRtt dwell: arm the timer, mark the round, try to exit. C: udx_bbr.c:486-500.
    pub(super) fn update_probe_rtt(&mut self, delivered: u32, inflight: u32, now: Instant) {
        if self.mode != BbrMode::ProbeRtt {
            return;
        }
        if self.probe_rtt_done_stamp.is_none() {
            self.arm_probe_rtt(delivered, inflight, now);
            return;
        }
        // An armed timer survives inflight above the floor (C has no inflight check here).
        if !(self.probe_rtt_round_done || self.round_start) {
            return;
        }
        self.probe_rtt_round_done = true;
        self.check_probe_rtt_done(now);
    }

    /// Arm the dwell timer once inflight is down to the floor. C: udx_bbr.c:490-493.
    pub(super) fn arm_probe_rtt(&mut self, delivered: u32, inflight: u32, now: Instant) {
        if inflight > BBR_CWND_MIN_TARGET {
            return;
        }
        self.probe_rtt_done_stamp = Some(now);
        self.probe_rtt_round_done = false;
        // The dwell must also span a full round that starts here.
        self.next_rtt_delivered = delivered;
    }

    /// Leave ProbeRtt once the dwell is over. C: udx_bbr.c:442-450.
    pub(super) fn check_probe_rtt_done(&mut self, now: Instant) {
        if self.mode != BbrMode::ProbeRtt || !self.probe_rtt_dwell_done(now) {
            return;
        }
        self.min_rtt_stamp = Some(now);
        self.restore_cwnd = true;
        self.reset_mode(now);
    }

    pub(super) fn probe_rtt_dwell_done(&self, now: Instant) -> bool {
        self.probe_rtt_done_stamp
            .and_then(|stamp| now.checked_duration_since(stamp))
            .map(|d| d.as_millis() as u64 > BBR_MIN_PROBE_RTT_MODE_MS)
            .unwrap_or(false)
    }
}
