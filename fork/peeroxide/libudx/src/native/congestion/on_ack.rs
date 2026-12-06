//! `CongestionController::on_ack`: BBR update, window and pacing rate after acknowledgements (C `udx_bbr.c`, `udx.c` ack path).
use super::*;

impl CongestionController {
    /// Processes acknowledgements and updates BBR state.
    pub(crate) fn on_ack(
        &mut self,
        acked_packets: &[(u32, rate::PacketRateInfo)],
        lost_count: u32,
        inflight: u32,
        now: Instant,
    ) {
        let acked_count = acked_packets.len() as u32;
        self.delivered = self.delivered.wrapping_add(acked_count);
        self.delivered_ts = Some(now);

        // Recovery/Loss exit: once the highest ACK'd seq reaches the recovery
        // boundary, all packets from the loss epoch have been resolved.
        if self.sack_exit && self.ca_state >= CaState::Recovery {
            // Wrap-aware (mod 2^32): a plain numeric `max`/`>=` breaks at the 2^32 rollover.
            let max_acked = acked_packets
                .iter()
                .map(|(seq, _)| *seq)
                .reduce(|a, b| if seq_gt(b, a) { b } else { a })
                .unwrap_or(0);
            if seq_ge(max_acked, self.high_seq) {
                self.ca_state = CaState::Open;
            }
        }

        // Clear app-limited once enough data has been delivered (C: udx__rate_gen). The initial
        // `u32::MAX` is already exceeded at `delivered = 1`: the comparison must be `seq_gt`.
        if self.app_limited > 0 && seq_gt(self.delivered, self.app_limited) {
            self.app_limited = 0;
        }

        // Rate sampling — clamp sub-ms RTTs to 1ms so BBR can measure on localhost.
        // RTT and send interval run from the packet's own `time_sent` (C `udx.c:1305`,
        // `udx_rate.c:49`): from `first_sent_ts` they freeze at connection start under continuous
        // sending.
        for (_seq, info) in acked_packets {
            let dur = now
                .checked_duration_since(info.time_sent)
                .unwrap_or(Duration::ZERO);
            let rtt_ms = if dur.is_zero() {
                0
            } else {
                (dur.as_millis() as u32).max(1)
            };
            // C `udx.c:1342-1344`: `rs->rtt_ms` only when `!retransmitted || rtt >= udx_rtt_min`.
            let rtt = if info.retransmitted && self.rtt_min_ms.is_none_or(|m| rtt_ms < m) {
                None
            } else {
                Some(rtt_ms)
            };
            if let Some(new_first_sent) = self.rate.on_packet_delivered(info, info.time_sent, rtt) {
                self.first_sent_ts = Some(new_first_sent);
            }
        }
        let min_rtt = self.bbr.min_rtt_ms();
        let rs = self
            .rate
            .generate(
                self.delivered,
                self.first_sent_ts.unwrap_or(now),
                self.delivered_ts.unwrap_or(now),
                min_rtt,
                lost_count,
                acked_count,
            )
            .clone();

        let cwnd_before = self.cwnd;
        // BBR main
        let (new_cwnd, new_pacing, ssthresh_out) = self.bbr.on_ack(
            &rs,
            acked_count,
            self.cwnd,
            self.mss,
            self.delivered,
            self.lost,
            inflight,
            self.ca_state,
            now,
        );
        if let Some(ssth) = ssthresh_out {
            self.ssthresh = ssth;
        }
        self.cwnd = new_cwnd;
        if new_cwnd != cwnd_before && diag::mode().z {
            let (branch, target) = self.bbr.zc_note();
            diag::cwnd_change(&diag::ZcRow {
                cwnd_before,
                cwnd_after: new_cwnd,
                branch,
                inflight_arg: i64::from(inflight),
                acked: i64::from(acked_count),
                losses: i64::from(rs.losses),
                target: i64::from(target),
                ca_state: self.ca_state as u8,
            });
        }
        self.pacing_bytes_per_ms = new_pacing;
        self.pacing.set_rate(new_pacing);

        // Mark app-limited during ProbeRtt (C: bbr_main sets app_limited after ProbeRtt)
        if self.bbr.mode() == BbrMode::ProbeRtt {
            self.app_limited = self.delivered.wrapping_add(inflight).max(1);
        }
        tracing::debug!(
            mode = ?self.bbr.mode(),
            cwnd = self.cwnd,
            pacing_bytes_per_ms = self.pacing_bytes_per_ms,
            delivered = self.delivered,
            inflight,
            "bbr: on_ack update"
        );
    }
}
