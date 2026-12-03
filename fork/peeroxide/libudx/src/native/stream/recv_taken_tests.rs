//! `TakenMeter`: the sum of the last four seconds.
use super::TakenMeter;
use std::time::{Duration, Instant};

fn at(t0: Instant, ms: u64) -> Instant {
    t0 + Duration::from_millis(ms)
}

#[test]
fn meter_sums_last_four_seconds() {
    let t0 = Instant::now();
    let mut m = TakenMeter::default();
    for s in 0..4 {
        m.add(100, at(t0, s * 1000));
    }
    assert_eq!(m.sum(at(t0, 3500)), 400);
    assert_eq!(m.sum(at(t0, 4500)), 300);
    assert_eq!(m.sum(at(t0, 8000)), 0);
    m.add(50, at(t0, 4200));
    assert_eq!(m.sum(at(t0, 3900)), 300);
}

#[test]
fn meter_rolls_over_after_wrap() {
    let t0 = Instant::now();
    let mut m = TakenMeter::default();
    for s in 0..10 {
        m.add(100, at(t0, s * 1000));
    }
    assert_eq!(m.sum(at(t0, 9500)), 400);
    assert_eq!(m.sum(at(t0, 12_500)), 100);
}
