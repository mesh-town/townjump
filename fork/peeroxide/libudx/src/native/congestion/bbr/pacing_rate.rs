//! Pacing rate rule of C `udx_bbr.c:82-118`: `bbr_bw_to_pacing_rate`, `bbr_init_pacing_rate_from_rtt`,
//! `bbr_set_pacing_rate`, and its restart call from `bbr_on_transmit_start` (`udx_bbr.c:142-143`).

use super::*;

impl BbrState {
    /// C `bbr_bw_to_pacing_rate` (`udx_bbr.c:82-87`): bytes/ms, never below 1; the cast saturates at `u32::MAX`.
    pub(super) fn bw_to_pacing_rate(bw: f64, mss: u32, gain: f64) -> u32 {
        let bpms = (bw * f64::from(mss) * gain * BBR_PACING_MARGIN_PERCENT) as u64;
        u32::try_from(bpms.max(1)).unwrap_or(u32::MAX)
    }

    /// The stream's smoothed RTT in ms (`0` — no measurement yet, as C `stream->srtt == 0`).
    pub(crate) fn set_srtt(&mut self, srtt_ms: u32) {
        self.srtt_ms = srtt_ms;
    }

    /// Current pacing rate (C `stream->pacing_bytes_per_ms`), bytes/ms.
    pub(crate) fn pacing_rate(&self) -> u32 {
        self.pacing_rate
    }

    /// C `bbr_init_pacing_rate_from_rtt` (`udx_bbr.c:90-105`): start from the window over the stream's RTT.
    fn init_pacing_rate_from_rtt(&mut self, mss: u32, cwnd: u32) {
        let srtt = if self.srtt_ms != 0 {
            self.has_seen_rtt = true;
            self.srtt_ms
        } else {
            1
        };
        let bw = f64::from(cwnd) / f64::from(srtt);
        self.pacing_rate = Self::bw_to_pacing_rate(bw, mss, BBR_HIGH_GAIN);
    }

    /// C `bbr_set_pacing_rate` (`udx_bbr.c:108-118`); `cwnd` is the window at the call, as C `stream->cwnd`.
    pub(super) fn set_pacing_rate(&mut self, bw: f64, mss: u32, cwnd: u32, gain: f64) -> u32 {
        let rate = Self::bw_to_pacing_rate(bw, mss, gain);
        if !self.has_seen_rtt && self.srtt_ms != 0 {
            self.init_pacing_rate_from_rtt(mss, cwnd);
        }
        if self.full_bw_reached || rate > self.pacing_rate {
            self.pacing_rate = rate;
        }
        self.pacing_rate
    }

    /// C `bbr_on_transmit_start` (`udx_bbr.c:134-148`): returns the pacing rate to apply, if the restart sets one.
    pub(crate) fn on_transmit_start(
        &mut self,
        app_limited: bool,
        mss: u32,
        cwnd: u32,
        now: Instant,
    ) -> Option<u32> {
        if !app_limited {
            return None;
        }
        self.idle_restart = true;
        self.ack_epoch_stamp = Some(now);
        self.ack_epoch_acked = 0;
        match self.mode {
            BbrMode::ProbeBw => Some(self.set_pacing_rate(self.bw, mss, cwnd, 1.0)),
            // C: in ProbeRtt only the dwell timer gates this exit.
            BbrMode::ProbeRtt => {
                self.check_probe_rtt_done(now);
                None
            }
            _ => None,
        }
    }
}
