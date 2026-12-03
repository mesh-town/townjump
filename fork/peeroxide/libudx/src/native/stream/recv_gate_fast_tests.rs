//! Threshold of the pressure gate (`rwtK`): a reader that took `gate_fast_kib` or more over four seconds is not held by the gate.
use super::*;
use crate::native::stream::fix::parse_rwt;
use crate::native::stream::test_support::stream_inner;

const KIB: usize = 1024;
const MIB: u32 = 1 << 20;

fn pressed(fast_kib: u32) -> Auto {
    let mut a = Auto::new(4);
    a.pressure = true;
    a.gate_fast_kib = fast_kib;
    a
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

/// `kib` KiB taken in each of the seconds 0..4.
fn taken(a: &mut Auto, t0: Instant, kib: usize) {
    for s in 0..4 {
        a.note_taken(kib * KIB, ms(t0, s * 1000));
    }
}

/// One pressure decision at 3.5 s with the window `max`: three quarters occupied, half a window of new bytes.
fn grow(a: &mut Auto, t0: Instant, max: u32) -> Option<u32> {
    let ooo = (u64::from(max) * 3 / 4) as usize;
    a.pressure_grow(max as usize / 2, 0, ooo, max, 4 * MIB, ms(t0, 3500))
}

#[test]
fn fast_reader_doubles_past_taken() {
    let t0 = Instant::now();
    let mut a = pressed(1024);
    taken(&mut a, t0, 300);
    assert_eq!(grow(&mut a, t0, MIB), Some(2 * MIB));
    // Threshold off: the window follows the take, 1200 KiB.
    let mut b = pressed(0);
    taken(&mut b, t0, 300);
    assert_eq!(grow(&mut b, t0, MIB), Some(1200 * 1024));
}

#[test]
fn threshold_edge_is_free() {
    let t0 = Instant::now();
    let mut a = pressed(1024);
    taken(&mut a, t0, 256);
    assert_eq!(grow(&mut a, t0, MIB), Some(2 * MIB));
    let mut b = pressed(1024);
    for s in 0..3 {
        b.note_taken(256 * KIB, ms(t0, s * 1000));
    }
    b.note_taken(256 * KIB - 1, ms(t0, 3000));
    assert_eq!(grow(&mut b, t0, MIB), None);
}

/// Taken per second 13, 90, 220, 500, 900, 1800 KiB; the window starts at 1 MiB under constant pressure.
fn ramp(fast_kib: u32) -> u32 {
    let t0 = Instant::now();
    let mut a = pressed(fast_kib);
    let mut max = MIB;
    for (s, kib) in [13usize, 90, 220, 500, 900, 1800].into_iter().enumerate() {
        a.note_taken(kib * KIB, ms(t0, s as u64 * 1000));
        let ooo = (u64::from(max) * 3 / 4) as usize;
        let now = ms(t0, s as u64 * 1000 + 500);
        if let Some(w) = a.pressure_grow(max as usize / 2, 0, ooo, max, 4 * MIB, now) {
            max = w;
        }
    }
    max
}

#[test]
fn ramp_reaches_cap_by_sixth_second() {
    assert_eq!(ramp(1024), 4 * MIB);
    // Threshold off: the last step stops at the four-second take, 3420 KiB.
    assert_eq!(ramp(0), 3420 * 1024);
}

#[test]
fn reader_below_threshold_stays_gated() {
    let t0 = Instant::now();
    let mut a = pressed(1024);
    taken(&mut a, t0, 200);
    assert_eq!(grow(&mut a, t0, 512 * 1024), Some(800 * 1024));
    let mut b = pressed(1024);
    taken(&mut b, t0, 200);
    assert_eq!(grow(&mut b, t0, MIB), None);
    assert_eq!(b.pressure_denied, 1);
}

#[test]
fn burst_reader_stays_gated() {
    let t0 = Instant::now();
    let mut a = pressed(1024);
    for (s, kib) in [0usize, 383, 64, 9].into_iter().enumerate() {
        a.note_taken(kib * KIB, ms(t0, s as u64 * 1000));
    }
    assert_eq!(grow(&mut a, t0, 512 * 1024), None);
}

#[test]
fn old_fast_burst_does_not_free_gate() {
    let t0 = Instant::now();
    let mut a = pressed(1024);
    a.note_taken(2 * MIB as usize, t0);
    let ooo = 384 * KIB;
    let got = a.pressure_grow(256 * KIB, 0, ooo, 512 * 1024, 4 * MIB, ms(t0, 5500));
    assert_eq!(got, None);
    assert_eq!(a.pressure_denied, 1);
}

#[test]
fn rwt_token_parses() {
    assert_eq!(parse_rwt("rwt0"), Some(0));
    assert_eq!(parse_rwt("rwa4,rwt768"), Some(768));
    assert_eq!(parse_rwt("rwt4096"), Some(4096));
    for bad in ["rwt", "rwt+1", "rwt01", "rwt4097", "", "rwg4"] {
        assert_eq!(parse_rwt(bad), None, "{bad}");
    }
}

#[test]
fn field_rule_has_no_fast_threshold_by_default() {
    let token = std::env::var("UDX_FIX").unwrap_or_default();
    if parse_rwt(&token).is_some() {
        return; // an explicit rwtK token sets the threshold itself
    }
    assert_eq!(crate::native::stream::fix::GATE_FAST_DEFAULT, 0);
    let mut inner = stream_inner();
    inner.set_recv_window_auto(true);
    assert_eq!(inner.auto.as_ref().expect("auto").gate_fast_kib, 0);
}

#[test]
fn lab_rule_gets_gate_and_threshold() {
    use crate::native::stream::fix;
    let a = crate::native::stream::init::lab_rule(4);
    assert_eq!(a.gate_fast_kib, fix::rwt_kib());
    assert_eq!(a.gate_secs, fix::rwg_secs());
    assert_eq!(a.pressure, fix::rwp_on());
    let token = std::env::var("UDX_FIX").unwrap_or_default();
    if parse_rwt(&token).is_none() {
        assert_eq!(a.gate_fast_kib, 0);
    }
}
