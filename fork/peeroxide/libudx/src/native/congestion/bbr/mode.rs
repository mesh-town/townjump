//! Mode resets and gain refresh.

use super::*;

impl BbrState {
    /// Mode after ProbeRtt follows the full-bandwidth flag. C: udx_bbr.c:313-319.
    pub(super) fn reset_mode(&mut self, now: Instant) {
        if self.full_bw_reached {
            self.reset_probe_bw_mode(now);
            return;
        }
        self.reset_startup_mode();
    }

    /// C: udx_bbr.c:289-294 — only the mode; gains follow in update_gains.
    pub(super) fn reset_startup_mode(&mut self) {
        tracing::debug!(from = ?self.mode, to = ?BbrMode::Startup, "bbr: mode transition");
        self.mode = BbrMode::Startup;
    }

    /// C: udx_bbr.c:296-310.
    pub(super) fn reset_probe_bw_mode(&mut self, now: Instant) {
        tracing::debug!(from = ?self.mode, to = ?BbrMode::ProbeBw, "bbr: mode transition");
        self.mode = BbrMode::ProbeBw;
        self.cycle_index = 3;
        self.advance_cycle_phase(now); // → cycle_index becomes 4
    }

    /// Refresh `pacing_gain` / `cwnd_gain` from the current mode.
    pub(super) fn update_gains(&mut self) {
        match self.mode {
            BbrMode::Startup => {
                self.pacing_gain = BBR_HIGH_GAIN;
                self.cwnd_gain = BBR_HIGH_GAIN;
            }
            BbrMode::Drain => {
                self.pacing_gain = BBR_DRAIN_GAIN;
                self.cwnd_gain = BBR_HIGH_GAIN;
            }
            BbrMode::ProbeBw => {
                self.pacing_gain = BBR_PACING_GAIN[self.cycle_index as usize];
                self.cwnd_gain = BBR_CWND_GAIN;
            }
            BbrMode::ProbeRtt => {
                self.pacing_gain = 1.0;
                self.cwnd_gain = 1.0;
            }
        }
    }
}
