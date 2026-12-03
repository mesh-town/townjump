//! Seconds of reader rate in the gate of growth by pressure (`rwgN`).
use super::*;
use crate::native::stream::fix::parse_rwg;

const MIB: u32 = 1 << 20;

fn pressed(secs: u32) -> Auto {
    let mut a = Auto::new(4);
    a.pressure = true;
    a.gate_secs = secs;
    a
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

/// `per_sec` bytes taken in each of the seconds 0..4.
fn taken(a: &mut Auto, t0: Instant, per_sec: usize) {
    for s in 0..4 {
        a.note_taken(per_sec, ms(t0, s * 1000));
    }
}

/// One pressure decision at 3.5 s with the window `max`.
fn grow(a: &mut Auto, t0: Instant, max: u32, cap: u32) -> Option<u32> {
    let ooo = (u64::from(max) * 3 / 4) as usize;
    a.pressure_grow(max as usize / 2, 0, ooo, max, cap, ms(t0, 3500))
}

#[test]
fn rwg_token_parses_seconds() {
    assert_eq!(parse_rwg("rwg4"), Some(4));
    assert_eq!(parse_rwg("rwa4,rwg2"), Some(2));
    assert_eq!(parse_rwg("rwg0"), Some(0));
    for bad in ["rwg", "rwg9", "rwg16", "", "rwa4", "rwg04", "rwg+4"] {
        assert_eq!(parse_rwg(bad), None, "{bad}");
    }
}

#[test]
fn gate_eight_seconds_equals_old_limit() {
    let t0 = Instant::now();
    let mut a = pressed(8);
    taken(&mut a, t0, 60_000);
    assert_eq!(grow(&mut a, t0, 262_144, 4 * MIB), Some(480_000));
}

#[test]
fn gate_four_seconds_holds_slow_reader_at_256k() {
    let t0 = Instant::now();
    let mut a = pressed(4);
    taken(&mut a, t0, 60_000);
    assert_eq!(grow(&mut a, t0, 262_144, 4 * MIB), None);
    assert_eq!(a.pressure_denied, 1);
}

#[test]
fn gate_four_seconds_follows_reader_rate() {
    let t0 = Instant::now();
    let mut a = pressed(4);
    taken(&mut a, t0, 150_000);
    assert_eq!(grow(&mut a, t0, 262_144, 4 * MIB), Some(524_288));
    assert_eq!(grow(&mut a, t0, 524_288, 4 * MIB), Some(600_000));
    assert_eq!(grow(&mut a, t0, 600_000, 4 * MIB), None);
}

#[test]
fn gate_two_seconds_limits_fast_taker() {
    let t0 = Instant::now();
    let mut a = pressed(2);
    taken(&mut a, t0, 614_400);
    assert_eq!(grow(&mut a, t0, MIB, 4 * MIB), Some(1_228_800));
    assert_eq!(grow(&mut a, t0, 1_228_800, 4 * MIB), None);
    let mut b = pressed(4);
    taken(&mut b, t0, 614_400);
    assert_eq!(grow(&mut b, t0, MIB, 4 * MIB), Some(2_097_152));
    assert_eq!(grow(&mut b, t0, 2_097_152, 4 * MIB), Some(2_457_600));
}

#[test]
fn gate_seconds_keep_fast_reader_free() {
    for secs in [4, 2] {
        let t0 = Instant::now();
        let mut a = pressed(secs);
        taken(&mut a, t0, 2 * MIB as usize);
        assert_eq!(grow(&mut a, t0, MIB, 4 * MIB), Some(2 * MIB), "{secs}");
        assert_eq!(grow(&mut a, t0, 2 * MIB, 4 * MIB), Some(4 * MIB), "{secs}");
    }
}

#[test]
fn slow_lossy_stream_stays_at_256k_with_four_seconds() {
    let t0 = Instant::now();
    let mut a = pressed(4);
    let mut max = 65_536u32;
    for s in 0..60u64 {
        a.note_taken(60_000, ms(t0, s * 1000));
        for k in 0..8u64 {
            let ooo = (u64::from(max) * 9 / 10) as usize;
            let bytes = (max / 4) as usize;
            let now = ms(t0, s * 1000 + k * 100);
            if let Some(n) = a.pressure_grow(bytes, 0, ooo, max, 4 * MIB, now) {
                max = n;
            }
        }
    }
    assert!(max <= 262_144, "{max}");
}
