//! The automatic receive window: RTT samples, epochs, growth rule and limits.
use super::*;
use crate::native::stream::test_support::stream_inner;

const KIB: u64 = 1024;
const CAP: u32 = 4 * 1024 * 1024;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn auto_with_rtt(rtt_ms: u64) -> Auto {
    let mut a = Auto::new(2);
    a.rtt = Some(ms(rtt_ms));
    a
}

#[test]
fn rtt_sample_needs_bytes_beyond_edge() {
    let t0 = Instant::now();
    let mut a = Auto::new(2);
    a.on_data(t0, 1000, 0, 60_000, 65_536, CAP);
    // The mark is 1000 + 60000 + 8192 = 69192; exactly that many bytes is not beyond it.
    a.on_data(t0 + ms(10), 68_192, 0, 0, 65_536, CAP);
    assert_eq!(a.rtt, None);
    a.on_data(t0 + ms(300), 1, 0, 0, 65_536, CAP);
    assert_eq!(a.rtt, Some(ms(300)));
}

#[test]
fn rtt_estimate_is_lifetime_minimum() {
    let t0 = Instant::now();
    let mut a = Auto::new(2);
    a.on_data(t0, 1, 0, 0, 65_536, CAP);
    let mut at = t0;
    for (sample, want) in [(300, 300), (500, 300), (280, 280), (900, 280)] {
        at += ms(sample);
        a.on_data(at, 100_000, 0, 0, 65_536, CAP);
        assert_eq!(a.rtt, Some(ms(want)));
    }
}

#[test]
fn grows_to_k_times_epoch_bytes() {
    let w = 256 * KIB as u32;
    assert_eq!(
        grow_target(2, w, CAP, 200 * KIB, 200 * KIB),
        Some(400 * KIB as u32)
    );
}

#[test]
fn growth_step_is_capped_by_k() {
    let w = 64 * KIB as u32;
    assert_eq!(
        grow_target(2, w, CAP, 200 * KIB, 200 * KIB),
        Some(128 * KIB as u32)
    );
}

#[test]
fn no_growth_below_threshold() {
    let w = 256 * KIB as u32;
    assert_eq!(grow_target(2, w, CAP, 100 * KIB, 100 * KIB), None);
    assert_eq!(
        grow_target(2, w, CAP, 128 * KIB, 500 * KIB),
        None,
        "k * min == max"
    );
}

#[test]
fn slow_reader_does_not_grow() {
    let w = 64 * KIB as u32;
    assert_eq!(grow_target(2, w, CAP, 200 * KIB, 10 * KIB), None);
}

#[test]
fn long_epoch_is_discarded() {
    let t0 = Instant::now();
    let mut a = auto_with_rtt(100);
    a.epoch_start = Some(t0);
    a.epoch_rx = 200 * KIB;
    a.epoch_taken = 200 * KIB;
    let now = t0 + ms(300);
    assert_eq!(a.on_data(now, 1000, 0, 0, 65_536, CAP), None);
    assert_eq!((a.epoch_rx, a.epoch_taken), (0, 0));
    assert_eq!(a.epoch_start, Some(now));
    assert_eq!((a.epochs, a.grows), (1, 0));
}

#[test]
fn epoch_closes_and_grows_after_one_rtt() {
    let t0 = Instant::now();
    let mut a = auto_with_rtt(100);
    a.epoch_start = Some(t0);
    a.epoch_rx = 100 * KIB;
    a.epoch_taken = 100 * KIB;
    assert_eq!(
        a.on_data(t0 + ms(50), 1000, 0, 0, 65_536, CAP),
        None,
        "epoch still open"
    );
    let got = a.on_data(t0 + ms(150), 1000, 0, 0, 65_536, CAP);
    assert_eq!(got, Some(131_072));
    assert_eq!((a.epochs, a.grows), (1, 1));
}

#[test]
fn never_exceeds_cap() {
    assert_eq!(
        grow_target(8, 1_000_000, 1_500_000, 10_000_000, 10_000_000),
        Some(1_500_000)
    );
    assert_eq!(
        grow_target(8, 1_500_000, 1_500_000, 10_000_000, 10_000_000),
        None
    );
}

#[test]
fn never_shrinks_on_quiet_epochs() {
    let mut inner = stream_inner();
    inner.enable_auto(2);
    inner.recv_rwnd_max = 1_000_000;
    let a = inner.auto.as_mut().unwrap();
    a.rtt = Some(ms(100));
    a.epoch_start = Some(Instant::now() - ms(150));
    inner.auto_data(1000, Instant::now());
    assert_eq!(inner.recv_rwnd_max, 1_000_000);
    assert_eq!(
        inner.auto.as_ref().unwrap().epochs,
        1,
        "the quiet epoch closed"
    );
}
