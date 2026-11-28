//! Tests for the BBR state machine; parity with C libudx `udx_bbr.c`.

use super::*;
use std::time::{Duration, Instant};

const MSS: u32 = 1180;

fn at(t0: Instant, offset_ms: u64) -> Instant {
    t0 + Duration::from_millis(offset_ms)
}

/// Rate sample; `acked_sacked` equals `delivered`.
fn sample(
    delivered: u32,
    interval_ms: u32,
    rtt_ms: u32,
    prior_delivered: u32,
    app_limited: bool,
) -> RateSample {
    let mut rs = RateSample::default();
    rs.delivered = delivered;
    rs.interval_ms = interval_ms;
    rs.rtt_ms = rtt_ms;
    rs.acked_sacked = delivered;
    rs.prior_delivered = prior_delivered;
    rs.is_app_limited = app_limited;
    rs
}

/// Filled pipe: ProbeBw at gain 1.0, bw 1 packet/ms, min_rtt 250 ms stamped at `t0`.
fn full_pipe(t0: Instant) -> BbrState {
    let mut b = BbrState::new(250);
    b.mode = BbrMode::ProbeBw;
    b.cycle_index = 4;
    b.pacing_gain = 1.0;
    b.cwnd_gain = BBR_CWND_GAIN;
    b.full_bw_reached = true;
    b.full_bw_count = BBR_FULL_BW_COUNT;
    b.bw_filter.update(1.0, 0, BBR_BW_FILTER_CYCLES);
    b.bw = 1.0;
    b.min_rtt_stamp = Some(t0);
    b
}

/// ProbeRtt with the dwell timer armed at `t0`; the round ends at 100 delivered packets.
fn in_probe_rtt(t0: Instant, prior_cwnd: u32) -> BbrState {
    let mut b = full_pipe(t0);
    b.mode = BbrMode::ProbeRtt;
    b.prior_cwnd = prior_cwnd;
    b.probe_rtt_done_stamp = Some(t0);
    b.next_rtt_delivered = 100;
    b.pacing_gain = 1.0;
    b.cwnd_gain = 1.0;
    b
}

/// One ACK in CA Open without losses, `acked = rs.delivered`; returns the new cwnd.
fn ack(
    b: &mut BbrState,
    rs: &RateSample,
    cwnd: u32,
    delivered: u32,
    inflight: u32,
    now: Instant,
) -> u32 {
    let (new_cwnd, _, _) = b.on_ack(
        rs,
        rs.delivered,
        cwnd,
        MSS,
        delivered,
        0,
        inflight,
        CaState::Open,
        now,
    );
    new_cwnd
}

mod basics;
mod bw;
mod pacing_rate;
mod probe_rtt;
