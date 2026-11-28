//! Model update pipeline: bandwidth, ack aggregation, cycle phase, full-pipe detection.

use super::*;

impl BbrState {
    /// Full model update. Inner body of `bbr_main()`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_model(
        &mut self,
        rs: &RateSample,
        cwnd: u32,
        mss: u32,
        delivered: u32,
        _lost: u32,
        inflight: u32,
        now: Instant,
    ) -> Option<u32> {
        self.update_bw(rs, delivered);
        self.update_ack_aggregation(rs, cwnd, now);
        self.update_cycle_phase(rs, inflight, self.min_rtt_ms, now);
        self.check_full_bw_reached(rs);
        let ssthresh_out = self.check_drain(inflight, mss, now);
        self.update_min_rtt(rs, cwnd, delivered, inflight, now);
        self.update_gains();
        ssthresh_out
    }

    /// Update bandwidth estimate and round counter.
    pub(super) fn update_bw(&mut self, rs: &RateSample, delivered: u32) {
        self.round_start = false;

        if rs.delivered == 0 || rs.interval_ms == 0 {
            return;
        }

        // Round detection: a new round starts when we ACK past the RTT boundary
        // (C: udx_bbr.c:320-335, after the early return). The counters wrap at 2^32, and the
        // reference compares with `seq_diff(...) >= 0` (udx_bbr.c:330), so a plain `>=` would
        // miss every round boundary for a whole wrap once `delivered` passes u32::MAX.
        if seq_ge(rs.prior_delivered, self.next_rtt_delivered) {
            self.next_rtt_delivered = delivered;
            self.round_count = self.round_count.wrapping_add(1);
            self.round_start = true;
            // Packet conservation lasts one round (C: udx_bbr.c:334).
            self.packet_conservation = false;
        }

        let delivery_rate = rs.delivered as f64 / rs.interval_ms as f64;
        // Only update filter if not app-limited, or if the new rate reaches the max (C: udx_bbr.c:341).
        if !rs.is_app_limited || delivery_rate >= self.bw_filter.get() {
            self.bw_filter
                .update(delivery_rate, self.round_count, BBR_BW_FILTER_CYCLES);
            self.bw = self.bw_filter.get();
        }
    }

    /// Update ack aggregation accounting.
    pub(super) fn update_ack_aggregation(&mut self, rs: &RateSample, cwnd: u32, now: Instant) {
        if rs.acked_sacked == 0 || rs.delivered == 0 || rs.interval_ms == 0 {
            return;
        }

        // On new round: advance window slot if threshold reached.
        if self.round_start {
            self.extra_acked_win_rtts = self.extra_acked_win_rtts.saturating_add(1).min(0xff);
            if self.extra_acked_win_rtts >= self.extra_acked_win_rtts_thresh {
                self.extra_acked_win_rtts = 0;
                // Rotate: discard old window, start fresh slot.
                self.extra_acked_idx ^= 1;
                self.extra_acked[self.extra_acked_idx] = 0;
            }
        }

        // Initialise epoch on first call.
        if self.ack_epoch_stamp.is_none() {
            self.ack_epoch_stamp = Some(now);
            self.ack_epoch_acked = 0;
        }

        let elapsed_ms = self
            .ack_epoch_stamp
            .and_then(|stamp| now.checked_duration_since(stamp))
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let mut expected_acked = (elapsed_ms as f64 * self.bw) as u32;

        if self.ack_epoch_acked <= expected_acked
            || (self.ack_epoch_acked as u64).saturating_add(rs.acked_sacked as u64)
                >= (u32::MAX as u64)
        /* bbr_ack_epoch_acked_reset_thresh = UINT32_MAX in C */
        {
            self.ack_epoch_acked = 0;
            self.ack_epoch_stamp = Some(now);
            expected_acked = 0;
        }

        self.ack_epoch_acked = self.ack_epoch_acked.saturating_add(rs.acked_sacked);
        let extra_acked = self
            .ack_epoch_acked
            .saturating_sub(expected_acked)
            .min(cwnd);

        if extra_acked > self.extra_acked[self.extra_acked_idx] {
            self.extra_acked[self.extra_acked_idx] = extra_acked;
        }
    }

    /// Advance the ProbeBw cycle phase when conditions are met.
    pub(super) fn update_cycle_phase(
        &mut self,
        rs: &RateSample,
        inflight: u32,
        min_rtt_ms: u32,
        now: Instant,
    ) {
        if self.mode != BbrMode::ProbeBw {
            return;
        }

        let elapsed_enough = self
            .cycle_stamp
            .and_then(|stamp| now.checked_duration_since(stamp))
            .map(|d| d.as_millis() as u64 > min_rtt_ms as u64)
            .unwrap_or(true);

        if self.pacing_gain == 1.0 {
            if elapsed_enough {
                self.advance_cycle_phase(now);
            }
            return;
        }

        if self.pacing_gain > 1.0 {
            let target = self.target_cwnd(self.bw, self.pacing_gain, min_rtt_ms, 0);
            if elapsed_enough && (rs.losses > 0 || inflight > target) {
                self.advance_cycle_phase(now);
            }
            return;
        }

        let target = self.target_cwnd(self.bw, 1.0, min_rtt_ms, 0);
        if elapsed_enough || inflight <= target {
            self.advance_cycle_phase(now);
        }
    }

    /// Check whether full bandwidth has been reached (Startup only).
    pub(super) fn check_full_bw_reached(&mut self, rs: &RateSample) {
        if self.full_bw_reached || !self.round_start || rs.is_app_limited {
            return;
        }
        if self.bw >= self.full_bw * BBR_FULL_BW_THRESH {
            // BW grew by threshold: reset baseline.
            self.full_bw = self.bw;
            self.full_bw_count = 0;
            return;
        }
        self.full_bw_count += 1;
        self.full_bw_reached = self.full_bw_count >= BBR_FULL_BW_COUNT;
    }
}
