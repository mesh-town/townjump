//! Pacing rate rule of C `udx_bbr.c:82-118` at the state-machine level.

use super::*;

const SRTT_MS: u32 = 100;
const CWND: u32 = 10;

/// One ACK with the given sample; returns the pacing rate it produced.
fn ack_rate(b: &mut BbrState, rs: &RateSample, now: Instant) -> u32 {
    let (_, pacing, _) = b.on_ack(rs, rs.delivered, CWND, MSS, 10, 0, 4, CaState::Open, now);
    pacing
}

/// Forgets the bandwidth history so the next sample is the whole estimate (a drop in bandwidth).
fn forget_bw(b: &mut BbrState) {
    b.bw_filter = WindowedMaxFilter::new();
}

fn init_rate() -> u32 {
    BbrState::bw_to_pacing_rate(f64::from(CWND) / f64::from(SRTT_MS), MSS, BBR_HIGH_GAIN)
}

impl BbrState {
    /// Test hook for the controller-level tests: ProbeBw, full pipe, `bw` packets/ms, the given pacing gain.
    pub(in crate::native::congestion) fn test_probe_bw(&mut self, bw: f64, gain: f64) {
        self.mode = BbrMode::ProbeBw;
        self.full_bw_reached = true;
        self.bw = bw;
        self.pacing_gain = gain;
    }

    /// Test hook: leaves the model in Startup with an unreached full pipe.
    pub(in crate::native::congestion) fn test_startup(&mut self) {
        self.mode = BbrMode::Startup;
        self.full_bw_reached = false;
    }
}

#[test]
fn init_from_rtt_waits_for_srtt_and_runs_once() {
    let t0 = Instant::now();
    let mut b = BbrState::new(0);
    let low = sample(1, 100, 100, 0, false);
    let p0 = ack_rate(&mut b, &low, at(t0, 10));
    assert!(!b.has_seen_rtt, "srtt == 0: the rule does not run");
    assert_eq!(p0, BbrState::bw_to_pacing_rate(0.01, MSS, BBR_HIGH_GAIN));

    b.set_srtt(SRTT_MS);
    let p1 = ack_rate(&mut b, &low, at(t0, 20));
    assert!(b.has_seen_rtt, "first ACK with srtt > 0 runs the rule");
    assert_eq!(p1, init_rate());

    b.set_srtt(SRTT_MS / 2);
    let p2 = ack_rate(&mut b, &low, at(t0, 30));
    assert_eq!(
        p2,
        init_rate(),
        "the rule runs once: srtt/2 would double it"
    );
}

#[test]
fn pacing_does_not_drop_before_full_bw() {
    let t0 = Instant::now();
    let mut b = BbrState::new(0);
    let p1 = ack_rate(&mut b, &sample(10, 10, 10, 0, false), at(t0, 10));
    forget_bw(&mut b);
    let p2 = ack_rate(&mut b, &sample(1, 10, 10, 0, false), at(t0, 20));
    assert!(!b.full_bw_reached);
    assert!(p1 > 0);
    assert_eq!(
        p2, p1,
        "C udx_bbr.c:115-117: before full_bw_reached the rate only grows"
    );
}

#[test]
fn pacing_follows_bw_down_after_full_bw() {
    let t0 = Instant::now();
    let mut b = full_pipe(t0);
    let p1 = ack_rate(&mut b, &sample(10, 10, 10, 0, false), at(t0, 10));
    forget_bw(&mut b);
    let p2 = ack_rate(&mut b, &sample(1, 10, 10, 0, false), at(t0, 20));
    assert!(b.full_bw_reached);
    assert_eq!(p2, BbrState::bw_to_pacing_rate(0.1, MSS, b.pacing_gain));
    assert!(p2 < p1);
}

#[test]
fn pacing_rate_is_at_least_one() {
    let t0 = Instant::now();
    let mut b = full_pipe(t0);
    forget_bw(&mut b);
    let p = ack_rate(&mut b, &sample(1, 1_000_000_000, 10, 0, false), at(t0, 10));
    assert_eq!(p, 1);
}
