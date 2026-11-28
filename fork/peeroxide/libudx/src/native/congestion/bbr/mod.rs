//! BBR congestion control state machine.
//! Exact port of C libudx's `udx_bbr.c`.
//!
//! Files: `model` (bandwidth, aggregation, cycle phase), `probe_rtt` (drain, min-RTT,
//! ProbeRtt), `mode` (mode resets, gains), `window` (pacing rate, cwnd).

use crate::native::stream::diag;
use std::time::Instant;

use super::{
    BBR_BW_FILTER_CYCLES, BBR_CWND_GAIN, BBR_CWND_MIN_TARGET, BBR_CYCLE_LEN, BBR_DRAIN_GAIN,
    BBR_EXTRA_ACKED_GAIN, BBR_EXTRA_ACKED_WIN_RTTS, BBR_FULL_BW_COUNT, BBR_FULL_BW_THRESH,
    BBR_HIGH_GAIN, BBR_MIN_PROBE_RTT_MODE_MS, BBR_MIN_RTT_INTERVAL_MS, BBR_PACING_GAIN,
    BBR_PACING_MARGIN_PERCENT, BbrMode, CaState, filter::WindowedMaxFilter, rate::RateSample,
    seq_ge,
};

/// Full BBR state machine.
///
/// Unit conventions: BW = packets/ms, CWND = packets, pacing = bytes/ms.
#[derive(Debug, Clone)]
pub(crate) struct BbrState {
    mode: BbrMode,
    prev_ca_state: CaState,
    // Bandwidth estimation
    bw_filter: WindowedMaxFilter,
    bw: f64,
    // Round tracking
    round_count: u32,
    round_start: bool,
    next_rtt_delivered: u32,
    // Startup
    full_bw: f64,
    full_bw_count: u32,
    full_bw_reached: bool,
    // PROBE_BW
    cycle_index: u32,
    cycle_stamp: Option<Instant>,
    // PROBE_RTT
    min_rtt_ms: u32,
    min_rtt_stamp: Option<Instant>,
    probe_rtt_done_stamp: Option<Instant>,
    probe_rtt_round_done: bool,
    idle_restart: bool,
    // Gains (current)
    pacing_gain: f64,
    cwnd_gain: f64,
    // Recovery
    prior_cwnd: u32,
    packet_conservation: bool,
    // ProbeRtt exit restores cwnd (C: udx_bbr.c:442-450), but cwnd is kept in mod.rs: applied on next on_ack.
    restore_cwnd: bool,
    // Ack aggregation
    extra_acked: [u32; 2],
    extra_acked_win_rtts: u32,
    extra_acked_win_rtts_thresh: u32,
    ack_epoch_acked: u32,
    ack_epoch_stamp: Option<Instant>,
    extra_acked_idx: usize,
    /// Z (`UDX_DIAG=z`, line `ZC`): branch of the last `set_cwnd` and its `target`; not written without `z`.
    zc_branch: &'static str,
    zc_target: u32,
}

impl BbrState {
    /// Initialise BBR state. Corresponds to `bbr_init()` in C.
    pub(crate) fn new(initial_rtt_ms: u32) -> Self {
        Self {
            mode: BbrMode::Startup,
            prev_ca_state: CaState::Open,
            bw_filter: WindowedMaxFilter::new(),
            bw: 0.0,
            round_count: 0,
            round_start: false,
            next_rtt_delivered: 0,
            full_bw: 0.0,
            full_bw_count: 0,
            full_bw_reached: false,
            cycle_index: 0,
            cycle_stamp: None,
            min_rtt_ms: initial_rtt_ms,
            min_rtt_stamp: Some(Instant::now()),
            probe_rtt_done_stamp: None,
            probe_rtt_round_done: false,
            idle_restart: false,
            pacing_gain: BBR_HIGH_GAIN,
            cwnd_gain: BBR_HIGH_GAIN,
            prior_cwnd: 0,
            packet_conservation: false,
            restore_cwnd: false,
            extra_acked: [0; 2],
            extra_acked_win_rtts: 0,
            extra_acked_win_rtts_thresh: BBR_EXTRA_ACKED_WIN_RTTS,
            ack_epoch_acked: 0,
            ack_epoch_stamp: None,
            extra_acked_idx: 0,
            zc_branch: "",
            zc_target: 0,
        }
    }

    /// Z: branch and `target` of the last `on_ack` (for the `ZC` line).
    pub(crate) fn zc_note(&self) -> (&'static str, u32) {
        (self.zc_branch, self.zc_target)
    }

    /// Returns the current BBR mode.
    pub(crate) fn mode(&self) -> BbrMode {
        self.mode
    }

    /// Whether the startup bandwidth plateau was detected (C `full_bw_reached`); diagnostics only.
    pub(crate) fn full_bw_reached(&self) -> bool {
        self.full_bw_reached
    }

    /// Windowed-max bandwidth estimate, packets per ms (the value pacing is derived from); diagnostics only.
    pub(crate) fn bw(&self) -> f64 {
        self.bw
    }

    /// Main BBR update on ACK. Returns `(new_cwnd, new_pacing_bytes_per_ms)`.
    /// Corresponds to `bbr_main()` in C.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_ack(
        &mut self,
        rs: &RateSample,
        acked: u32,
        cwnd: u32,
        mss: u32,
        delivered: u32,
        lost: u32,
        inflight: u32,
        ca_state: CaState,
        now: Instant,
    ) -> (u32, u32, Option<u32>) {
        let cwnd_in = cwnd;
        // Exit at transmit time (C: udx_bbr.c:134-148) left the restore pending.
        let cwnd = self.take_restored_cwnd(cwnd);
        let ssthresh_out = self.update_model(rs, cwnd, mss, delivered, lost, inflight, now);
        // Exit on this ACK: C restores before set_pacing_rate / set_cwnd (udx_bbr.c:532-554).
        let cwnd = self.take_restored_cwnd(cwnd);
        let z = diag::mode().z;
        let pacing = self.set_pacing_rate(self.bw, mss, self.pacing_gain);
        let new_cwnd = self.set_cwnd(
            rs,
            acked,
            cwnd,
            self.bw,
            self.cwnd_gain,
            self.min_rtt_ms,
            inflight,
            mss,
            ca_state,
            delivered,
        );
        // C caps ProbeRtt after the `done:` label, on every set_cwnd path (udx_bbr.c:247-249).
        let capped = self.probe_rtt_cwnd(new_cwnd);
        if z {
            self.zc_override(cwnd_in != cwnd, capped != new_cwnd);
        }
        (capped, pacing, ssthresh_out)
    }

    /// Handle RTO event. Corresponds to `bbr_on_rto()` in C.
    pub(crate) fn on_rto(&mut self) {
        // C udx_bbr.c:609-615: `prev_ca_state = UDX_CA_LOSS; full_bw = 0.0; round_start = true;`.
        // full_bw_count and full_bw_reached survive, so a ProbeRtt exit after a timeout still returns to ProbeBw.
        self.full_bw = 0.0;
        self.round_start = true;
        self.prev_ca_state = CaState::Loss;
    }

    /// Handle start of a transmit opportunity.
    pub(crate) fn on_transmit_start(&mut self, app_limited: bool, _mss: u32, now: Instant) {
        if !app_limited {
            return;
        }
        self.idle_restart = true;
        self.ack_epoch_stamp = Some(now);
        self.ack_epoch_acked = 0;
        // C: udx_bbr.c:134-148 — in ProbeRtt only the dwell timer gates this exit.
        self.check_probe_rtt_done(now);
    }

    /// Returns the cwnd to save (used as ssthresh). Corresponds to `bbr_save_cwnd()` in C.
    pub(crate) fn save_cwnd(&mut self, cwnd: u32) {
        // A loss before the pending restore lands must see the cwnd C already restored.
        let cwnd = self.restored_cwnd(cwnd);
        if self.prev_ca_state < CaState::Recovery && self.mode != BbrMode::ProbeRtt {
            self.prior_cwnd = cwnd;
        } else {
            self.prior_cwnd = self.prior_cwnd.max(cwnd);
        }
    }

    /// Returns the current minimum RTT in ms; never returns 0.
    pub(crate) fn min_rtt_ms(&self) -> u32 {
        if self.min_rtt_ms == 0 {
            1
        } else {
            self.min_rtt_ms
        }
    }
}

mod mode;
mod model;
mod probe_rtt;
mod window;

#[cfg(test)]
mod tests;
