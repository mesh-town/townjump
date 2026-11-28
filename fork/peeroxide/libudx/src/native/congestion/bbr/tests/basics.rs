//! Model basics: gains, full-pipe detection, cycle advance, RTO, window floors.

use super::*;

// ─── Model basics ───

/// Construct a RateSample with the fields accessible from this crate.
fn make_rs(
    delivered: u32,
    interval_ms: u32,
    prior_delivered: u32,
    app_limited: bool,
) -> RateSample {
    let mut rs = RateSample::default();
    rs.delivered = delivered;
    rs.interval_ms = interval_ms;
    rs.rtt_ms = interval_ms;
    rs.prior_delivered = prior_delivered;
    rs.is_app_limited = app_limited;
    rs
}

// ── 1. Startup gains after new() ─────────────────────────────────────────

#[test]
fn test_new_startup_gains() {
    let state = BbrState::new(100);
    assert_eq!(state.mode, BbrMode::Startup);
    assert_eq!(state.pacing_gain, BBR_HIGH_GAIN);
    assert_eq!(state.cwnd_gain, BBR_HIGH_GAIN);
}

// ── 2. Full-BW detection ─────────────────────────────────────────────────

#[test]
fn test_full_bw_detection() {
    let mut state = BbrState::new(100);
    let now = Instant::now();
    let mss = 1180_u32;
    let cwnd = 10_u32;

    // Round 0: establishes full_bw baseline (bw >= 0.0 * 1.25 == 0.0).
    let rs = make_rs(10, 10, 0, false);
    state.on_ack(&rs, 10, cwnd, mss, 10, 0, 5, CaState::Open, now);

    // Rounds 1-3: same rate, no 25 % growth → count increments each round.
    for i in 1_u32..=3 {
        let rs = make_rs(10, 10, i * 10, false);
        state.on_ack(&rs, 10, cwnd, mss, (i + 1) * 10, 0, 5, CaState::Open, now);
    }

    assert_eq!(state.full_bw_count, BBR_FULL_BW_COUNT);
}

// ── 3. Drain → ProbeBw transition ────────────────────────────────────────

#[test]
fn test_drain_to_probe_bw() {
    let mut state = BbrState::new(100);
    let now = Instant::now();
    let mss = 1180_u32;
    let cwnd = 10_u32;

    // Drive to Drain: 4 rounds of constant BW with inflight >> target so that
    // check_drain does not fire in the same tick as check_full_bw_reached.
    // After min_rtt_ms settles to 10 ms, target ≈ bw(1.0) × 10 × gain(2) = 20 pkts.
    for i in 0_u32..4 {
        let rs = make_rs(10, 10, i * 10, false);
        state.on_ack(&rs, 10, cwnd, mss, (i + 1) * 10, 0, 100, CaState::Open, now);
    }
    assert_eq!(state.mode, BbrMode::Drain);

    // Drop inflight below the target → transition to ProbeBw.
    let rs = make_rs(10, 10, 40, false);
    state.on_ack(&rs, 10, cwnd, mss, 50, 0, 1, CaState::Open, now);

    assert_eq!(state.mode, BbrMode::ProbeBw);
}

// ── 4. ProbeBw cycle advance ─────────────────────────────────────────────

#[test]
fn test_probe_bw_cycle_advance() {
    let mut state = BbrState::new(10);
    let now = Instant::now();
    let mss = 1180_u32;
    let cwnd = 10_u32;

    // Drive to ProbeBw.
    for i in 0_u32..4 {
        let rs = make_rs(10, 10, i * 10, false);
        state.on_ack(&rs, 10, cwnd, mss, (i + 1) * 10, 0, 5, CaState::Open, now);
    }
    let rs = make_rs(10, 10, 40, false);
    state.on_ack(&rs, 10, cwnd, mss, 50, 0, 1, CaState::Open, now);
    assert_eq!(state.mode, BbrMode::ProbeBw);

    let before = state.cycle_index;

    // Advance time past min_rtt_ms so the cycle phase advances.
    let later = now + Duration::from_millis(state.min_rtt_ms as u64 + 5);
    let rs = make_rs(10, 10, 50, false);
    state.on_ack(&rs, 10, cwnd, mss, 60, 0, 1, CaState::Open, later);

    let expected = (before + 1) % BBR_CYCLE_LEN;
    assert_eq!(state.cycle_index, expected);
}

// ── 5. on_rto resets ─────────────────────────────────────────────────────

#[test]
fn test_on_rto_resets() {
    // C bbr_on_rto (udx_bbr.c:609-615) zeroes only full_bw; the full-pipe flag survives.
    let mut state = BbrState::new(100);
    state.full_bw = 5.0;
    state.full_bw_count = BBR_FULL_BW_COUNT;
    state.full_bw_reached = true;
    state.round_start = false;
    state.prev_ca_state = CaState::Open;
    state.on_rto();
    assert_eq!(state.full_bw, 0.0);
    assert!(state.round_start);
    assert_eq!(state.prev_ca_state, CaState::Loss);
    assert!(state.full_bw_reached);
    assert_eq!(state.full_bw_count, BBR_FULL_BW_COUNT);
}

// ── 6. save_cwnd behaviour ───────────────────────────────────────────────

#[test]
fn test_save_cwnd() {
    let mut state = BbrState::new(100);
    state.save_cwnd(42);
    assert_eq!(state.prior_cwnd, 42);

    let mut probe = BbrState::new(100);
    probe.mode = BbrMode::ProbeRtt;
    probe.save_cwnd(42);
    assert_eq!(probe.prior_cwnd, 42);
}

// ── 7. set_pacing_rate applies 0.99 margin ───────────────────────────────

#[test]
fn test_set_pacing_rate_margin() {
    let state = BbrState::new(100);
    // 1.0 packets/ms × 1180 bytes/pkt × 1.0 gain × 0.99 = 1168.2 → 1168
    let pacing = state.set_pacing_rate(1.0, 1180, 1.0);
    assert_eq!(pacing, 1168);
}

// ── 8. set_cwnd never goes below BBR_CWND_MIN_TARGET ─────────────────────

#[test]
fn test_set_cwnd_minimum() {
    let mut state = BbrState::new(100);
    let rs = make_rs(1, 10, 0, false);
    // cwnd=0, acked=0 → must return at least BBR_CWND_MIN_TARGET.
    let new_cwnd = state.set_cwnd(
        &rs,
        0,
        0,
        0.0,
        BBR_CWND_GAIN,
        100,
        0,
        1180,
        CaState::Open,
        0,
    );
    assert!(new_cwnd >= BBR_CWND_MIN_TARGET);
}

// ── 9. min_rtt_ms() never returns 0 ─────────────────────────────────────

#[test]
fn test_min_rtt_ms_nonzero() {
    let state = BbrState::new(0);
    assert!(state.min_rtt_ms() >= 1);
}
