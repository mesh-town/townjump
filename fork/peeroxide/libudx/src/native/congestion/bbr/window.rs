//! Pacing rate and congestion window computation.

use super::*;

impl BbrState {
    /// Compute target pacing rate (bytes/ms).
    pub(super) fn set_pacing_rate(&self, bw: f64, mss: u32, pacing_gain: f64) -> u32 {
        (bw * mss as f64 * pacing_gain * BBR_PACING_MARGIN_PERCENT) as u32
    }

    /// Compute new congestion window (packets).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_cwnd(
        &mut self,
        rs: &RateSample,
        acked: u32,
        cwnd: u32,
        bw: f64,
        cwnd_gain: f64,
        min_rtt_ms: u32,
        inflight: u32,
        mss: u32,
        ca_state: CaState,
        delivered: u32,
    ) -> u32 {
        let z = diag::mode().z;
        if z {
            (self.zc_branch, self.zc_target) = ("", 0);
        }
        let mut new_cwnd = cwnd;
        if rs.losses > 0 {
            new_cwnd = new_cwnd.saturating_sub(rs.losses).max(1);
        }

        if ca_state == CaState::Recovery && self.prev_ca_state != CaState::Recovery {
            self.packet_conservation = true;
            self.next_rtt_delivered = delivered;
            new_cwnd = inflight.saturating_add(acked);
            self.zc_set(z, "enter");
        } else if self.prev_ca_state >= CaState::Recovery && ca_state == CaState::Open {
            new_cwnd = new_cwnd.max(self.prior_cwnd);
            self.packet_conservation = false;
            self.zc_set(z, "restore");
        }

        self.prev_ca_state = ca_state;

        if self.packet_conservation {
            self.zc_set(z, "conservation");
            return new_cwnd
                .max(inflight.saturating_add(acked))
                .max(BBR_CWND_MIN_TARGET);
        }

        if rs.delivered == 0 {
            self.zc_set(z, "delivered0");
            return new_cwnd.max(BBR_CWND_MIN_TARGET);
        }

        let target = self
            .target_cwnd(bw, cwnd_gain, min_rtt_ms, mss)
            .saturating_add(self.extra_acked());
        if z {
            self.zc_target = target;
        }
        self.zc_set(
            z,
            if self.full_bw_reached {
                "full_bw"
            } else {
                "grow"
            },
        );

        if self.full_bw_reached {
            // Full BW reached: grow up to BDP-based target (matches C bbr_full_bw_reached()).
            new_cwnd = new_cwnd.saturating_add(acked).min(target);
        } else {
            // Still in Startup: grow freely.
            new_cwnd = new_cwnd.saturating_add(acked);
        }

        // Always enforce the floor.
        new_cwnd.max(BBR_CWND_MIN_TARGET)
    }

    /// Z: `set_cwnd` branch; the first one set per call stays (`enter`/`restore` outrank `conservation`).
    pub(super) fn zc_set(&mut self, z: bool, branch: &'static str) {
        if z && self.zc_branch.is_empty() {
            self.zc_branch = branch;
        }
    }

    /// Z: branches outside `set_cwnd` — deferred restore after ProbeRtt and the ProbeRtt cut.
    pub(super) fn zc_override(&mut self, restored: bool, capped: bool) {
        if capped {
            self.zc_branch = "probe_rtt";
        } else if restored && self.zc_branch != "enter" {
            self.zc_branch = "restore";
        }
    }

    /// Advance to the next ProbeBw cycle slot.
    pub(super) fn advance_cycle_phase(&mut self, now: Instant) {
        self.cycle_stamp = Some(now);
        self.cycle_index = (self.cycle_index + 1) % BBR_CYCLE_LEN;
    }

    /// Compute target cwnd (packets) as BDP × gain.
    pub(super) fn target_cwnd(&self, bw: f64, gain: f64, min_rtt_ms: u32, _mss: u32) -> u32 {
        let bdp = (bw * min_rtt_ms as f64) as u32;
        let cwnd = (bdp as f64 * gain) as u32;
        cwnd.max(BBR_CWND_MIN_TARGET)
    }

    /// Current extra-acked estimate (packets), scaled by `BBR_EXTRA_ACKED_GAIN`.
    pub(super) fn extra_acked(&self) -> u32 {
        let max_extra = self.extra_acked[0].max(self.extra_acked[1]);
        (max_extra as f64 * BBR_EXTRA_ACKED_GAIN) as u32
    }

    /// `cwnd` with the pending ProbeRtt-exit restore applied; unchanged when none is pending.
    pub(super) fn restored_cwnd(&self, cwnd: u32) -> u32 {
        if !self.restore_cwnd {
            return cwnd;
        }
        cwnd.max(self.prior_cwnd)
    }

    /// Apply the pending restore once and clear it.
    pub(super) fn take_restored_cwnd(&mut self, cwnd: u32) -> u32 {
        let restored = self.restored_cwnd(cwnd);
        self.restore_cwnd = false;
        restored
    }

    /// ProbeRtt holds cwnd at the floor. C: udx_bbr.c:247-249.
    pub(super) fn probe_rtt_cwnd(&self, cwnd: u32) -> u32 {
        if self.mode != BbrMode::ProbeRtt {
            return cwnd;
        }
        cwnd.min(BBR_CWND_MIN_TARGET)
    }
}
