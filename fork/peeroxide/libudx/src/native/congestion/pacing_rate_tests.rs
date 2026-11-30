//! Controller-level pacing rate tests: C `udx_bbr.c:82-118`, `:142-143`, `:547-553`.
use super::*;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn unit_gain_rate(bw: f64, mss: u32) -> u32 {
    (bw * f64::from(mss) * 1.0 * BBR_PACING_MARGIN_PERCENT) as u32
}

#[test]
fn first_ack_paces_from_srtt_like_c() {
    let mss = 1180;
    let mut c = CongestionController::new(mss, 100);
    c.pacing.set_debt_mode(false); // these tests state the C allowance
    let t0 = Instant::now();
    c.on_transmit_start(t0);
    let first = c.on_packet_sent(1, 0, t0);
    for seq in 2..=10 {
        c.on_packet_sent(seq, seq - 1, t0);
    }
    c.set_srtt(100);
    c.on_ack(&[(1, first)], 0, 9, t0 + ms(100));
    let expected =
        (10.0 / 100.0 * f64::from(mss) * BBR_HIGH_GAIN * BBR_PACING_MARGIN_PERCENT) as u32;
    assert_eq!(c.pacing_bytes_per_ms, expected);
    assert!(c.pacing_delay(0, t0 + ms(100)).is_zero());
    assert_eq!(
        c.pacing.available(),
        100 * expected,
        "the bucket refills at the rate of the first ACK"
    );
}

#[test]
fn probe_bw_restart_paces_at_unit_gain() {
    let mss = 1180;
    let mut c = CongestionController::new(mss, 100);
    c.pacing.set_debt_mode(false); // these tests state the C allowance
    c.bbr.test_probe_bw(1.0, 0.75);
    assert!(c.app_limited > 0);
    c.on_transmit_start(Instant::now());
    assert_eq!(c.pacing_bytes_per_ms, unit_gain_rate(1.0, mss));
    assert_eq!(c.pacing_bytes_per_ms, 1168);
}

#[test]
fn probe_bw_restart_sets_bucket_rate() {
    let mss = 1180;
    let mut c = CongestionController::new(mss, 100);
    c.pacing.set_debt_mode(false); // these tests state the C allowance
    c.bbr.test_probe_bw(1.0, 0.75);
    c.pacing.set_rate(876); // the rate of the last ACK at gain 0.75
    let t0 = Instant::now();
    c.on_transmit_start(t0);
    let _ = c.pacing_delay(0, t0 + ms(10));
    assert_eq!(
        c.pacing.available(),
        10 * 1168,
        "the bucket refills at gain 1.0 after restart"
    );
}

#[test]
fn restart_outside_probe_bw_or_not_app_limited_keeps_rate() {
    let mut startup = CongestionController::new(1180, 100);
    startup.bbr.test_startup();
    startup.pacing_bytes_per_ms = 777;
    startup.on_transmit_start(Instant::now());
    assert_eq!(startup.pacing_bytes_per_ms, 777);

    let mut busy = CongestionController::new(1180, 100);
    busy.bbr.test_probe_bw(1.0, 0.75);
    busy.app_limited = 0;
    busy.pacing_bytes_per_ms = 777;
    busy.on_transmit_start(Instant::now());
    assert_eq!(busy.pacing_bytes_per_ms, 777);
}
