//! Gate of growth by pressure: above 256 KiB the window follows what the reader took in the last 4 s (default `gate_secs` = 4).
use super::*;
use crate::native::stream::test_support::stream_inner;

const KIB: usize = 1024;
const MIB: u32 = 1 << 20;
const W: u32 = 256 * 1024;

fn pressed() -> Auto {
    let mut a = Auto::new(4);
    a.pressure = true;
    a
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

/// 60 000 bytes taken in each of the seconds 0..4.
fn taken_240k(a: &mut Auto, t0: Instant) {
    for s in 0..4 {
        a.note_taken(60_000, ms(t0, s * 1000));
    }
}

#[test]
fn pressure_is_free_up_to_256k() {
    let mut a = pressed();
    let got = a.pressure_grow(64 * KIB, 0, 100_000, 131_072, 4 * MIB, Instant::now());
    assert_eq!(got, Some(262_144));
}

#[test]
fn pressure_stops_at_256k_without_taken() {
    let mut a = pressed();
    let got = a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, Instant::now());
    assert_eq!(got, None);
    assert_eq!(a.pressure_denied, 1);
    assert_eq!(a.pressure_grows, 0);
}

#[test]
fn pressure_follows_four_seconds_of_taken() {
    let t0 = Instant::now();
    let mut a = pressed();
    for s in 0..4 {
        a.note_taken(120_000, ms(t0, s * 1000));
    }
    let now = ms(t0, 3500);
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, now),
        Some(480_000)
    );
    assert_eq!(
        a.pressure_grow(128 * KIB, 0, 400_000, 480_000, 4 * MIB, now),
        None
    );
}

#[test]
fn default_gate_is_four_seconds() {
    assert_eq!(crate::native::stream::fix::GATE_SECS_DEFAULT, 4);
    let t0 = Instant::now();
    let mut a = pressed();
    assert_eq!(a.gate_secs, 4);
    taken_240k(&mut a, t0);
    let got = a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, ms(t0, 3500));
    assert_eq!(got, None);
    assert_eq!(a.pressure_denied, 1);
}

/// Taken per second in a bursty run (sum 372 736); the window follows that sum once, then stops.
#[test]
fn bursty_reader_gets_at_most_its_four_second_take() {
    let t0 = Instant::now();
    let mut a = pressed();
    for (s, n) in [0usize, 326_656, 17_408, 28_672].into_iter().enumerate() {
        a.note_taken(n, ms(t0, s as u64 * 1000));
    }
    let now = ms(t0, 3500);
    let first = a.pressure_grow(80 * KIB, 0, 290_000, 318_464, 4 * MIB, now);
    assert_eq!(first, Some(372_736));
    let second = a.pressure_grow(96 * KIB, 0, 290_000, 372_736, 4 * MIB, now);
    assert_eq!(second, None);
    assert_eq!(a.pressure_denied, 1);
}

#[test]
fn field_rule_gets_default_gate() {
    let token = std::env::var("UDX_FIX").unwrap_or_default();
    if crate::native::stream::fix::parse_rwg(&token).is_some() {
        return; // an explicit rwgN token sets the gate itself
    }
    let mut inner = stream_inner();
    inner.set_recv_window_auto(true);
    assert_eq!(inner.auto.as_ref().expect("auto").gate_secs, 4);
    if crate::native::stream::fix::rwa_k().is_some() {
        return; // with the rwaN token, the field rule does not grow by pressure
    }
    inner.recv_buf_bytes = 200_000;
    inner.recv_rwnd_max = W;
    inner.auto_data(64 * KIB, Instant::now());
    let a = inner.auto.as_ref().unwrap();
    assert_eq!((a.pressure_grows, a.pressure_denied), (0, 1));
}

#[test]
fn pressure_doubles_for_fast_reader() {
    let t0 = Instant::now();
    let mut a = pressed();
    for s in 0..4 {
        a.note_taken(2 * MIB as usize, ms(t0, s * 1000));
    }
    let now = ms(t0, 3500);
    let first = a.pressure_grow(512 * KIB, 0, 700 * KIB, MIB, 4 * MIB, now);
    assert_eq!(first, Some(2 * MIB));
    let second = a.pressure_grow(MIB as usize, 0, 1500 * KIB, 2 * MIB, 4 * MIB, now);
    assert_eq!(second, Some(4 * MIB));
    assert_eq!(a.pressure_denied, 0);
}

#[test]
fn old_burst_does_not_open_pressure() {
    let t0 = Instant::now();
    let mut a = pressed();
    a.note_taken(4 << 20, t0);
    let got = a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, ms(t0, 5000));
    assert_eq!(got, None);
}

/// 60 s: 60 000 bytes taken per second, 8 data calls per second with a 90 % full gap buffer and an empty queue.
fn model(gate: bool) -> u32 {
    let t0 = Instant::now();
    let mut a = pressed();
    if !gate {
        a.gate_secs = 0;
    }
    let mut max = 65_536u32;
    for s in 0..60u64 {
        a.note_taken(60_000, ms(t0, s * 1000));
        for k in 0..8u64 {
            let ooo = (u64::from(max) * 9 / 10) as usize;
            let bytes = (max / 4) as usize;
            if let Some(n) =
                a.pressure_grow(bytes, 0, ooo, max, 4 * MIB, ms(t0, s * 1000 + k * 100))
            {
                max = n;
            }
        }
    }
    max
}

#[test]
fn slow_lossy_stream_stays_at_256k_by_default() {
    assert!(model(true) <= 262_144, "gated: {}", model(true));
    assert_eq!(model(false), 4_194_304);
}

#[test]
fn rwg0_token_restores_old_rule() {
    assert!(crate::native::stream::fix::parse_rwg("rwa4,rwp,rwg0") == Some(0));
    assert!(crate::native::stream::fix::parse_rwg("rwa4,rwp").is_none());
    let t0 = Instant::now();
    let mut a = pressed();
    a.gate_secs = 0;
    taken_240k(&mut a, t0);
    let got = a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, ms(t0, 3500));
    assert_eq!(got, Some(524_288));
}

#[test]
fn denials_show_in_zr_line() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.auto.as_mut().unwrap().pressure = true;
    inner.recv_rwnd_max = W;
    inner.recv_buf_bytes = 200_000;
    inner.auto_data(64 * KIB, Instant::now());
    let v = inner.recv_view();
    assert_eq!((v.pressure_grows, v.pressure_denied), (0, 1));
    let line = inner.zr.line(1000, &v);
    assert!(line.contains(" pg=0 pgd=1"), "{line}");
}

#[test]
fn cap_clamp_is_not_a_denial() {
    let mut a = pressed();
    let got = a.pressure_grow(512 * KIB, 0, 700 * KIB, MIB, MIB, Instant::now());
    assert_eq!(got, None);
    assert_eq!(a.pressure_denied, 0);
}

#[test]
fn denial_restarts_byte_count() {
    let now = Instant::now();
    let mut a = pressed();
    assert_eq!(a.pressure_grow(64 * KIB, 0, 200_000, W, 4 * MIB, now), None);
    assert_eq!(a.pressure_denied, 1);
    // 32 KiB is less than W / 4 new bytes since the denial.
    assert_eq!(a.pressure_grow(32 * KIB, 0, 200_000, W, 4 * MIB, now), None);
    assert_eq!(a.pressure_denied, 1);
}

#[test]
fn pressure_doubles_after_ten_seconds() {
    let t0 = Instant::now();
    let mut a = pressed();
    for s in 0..10 {
        a.note_taken(2 * MIB as usize, ms(t0, s * 1000));
    }
    let got = a.pressure_grow(512 * KIB, 0, 700 * KIB, MIB, 4 * MIB, ms(t0, 9500));
    assert_eq!(got, Some(2 * MIB));
}
