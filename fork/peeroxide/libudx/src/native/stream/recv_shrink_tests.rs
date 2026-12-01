//! The automatic window going down behind a slow reader: the streak rule, the target and the release step.
use super::*;
use crate::native::stream::StreamInner;
use crate::native::stream::recv_window::MIN_RECV_WINDOW;
use crate::native::stream::test_support::stream_inner;

const CAP: u32 = 4 * 1024 * 1024;
const MAX: u32 = 436_000;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn auto() -> (Auto, Instant) {
    let mut a = Auto::new(4);
    a.rtt = Some(ms(330));
    let t0 = Instant::now();
    a.epoch_start = Some(t0);
    (a, t0)
}

/// Closes `takes.len()` epochs of 0.33 s; every close sees `unread` and window `max`. Returns the time of the last close.
fn run(a: &mut Auto, t0: Instant, takes: &[u64], unread: usize, max: u32) -> Instant {
    let mut now = t0;
    for &t in takes {
        now += ms(330);
        a.epoch_taken = t;
        a.on_data(now, 1000, unread, 0, max, CAP);
    }
    now
}

#[test]
fn shrinks_after_slow_reader_streak() {
    let (mut a, t0) = auto();
    run(&mut a, t0, &[20_000; 8], 400_000, MAX);
    assert_eq!(a.shrink_to, Some(80_000));
    // The release step: half of what the reader took, down to the target.
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = MAX;
    inner.unread = 2_000_000;
    inner.auto.as_mut().unwrap().shrink_to = Some(80_000);
    inner.release_read(3000);
    assert_eq!(inner.recv_rwnd_max, MAX - 1500);
    for _ in 0..1000 {
        if inner.recv_rwnd_max <= 80_000 {
            break;
        }
        inner.release_read(3000);
    }
    assert_eq!(inner.recv_rwnd_max, 80_000);
    inner.release_read(3000);
    assert_eq!(inner.recv_rwnd_max, 80_000);
}

#[test]
fn shrink_target_covers_reader_bursts() {
    let (mut a, t0) = auto();
    let takes = [60_000, 0, 0, 60_000, 0, 0, 60_000, 0];
    run(&mut a, t0, &takes, 400_000, MAX);
    assert_eq!(a.shrink_to, Some(120_000));
}

#[test]
fn no_shrink_when_reader_keeps_up() {
    let (mut a, t0) = auto();
    run(&mut a, t0, &[20_000; 12], 200_000, MAX);
    assert_eq!(a.shrink_to, None);
}

#[test]
fn no_shrink_when_need_above_half() {
    let (mut a, t0) = auto();
    // 4 x 90 000 x 0.33 / 2.64 = 45 000, but twice the largest take is 400 000 > 218 000.
    run(&mut a, t0, &[200_000, 0, 0, 0, 0, 0, 0, 0], 400_000, MAX);
    assert_eq!(a.shrink_to, None);
    assert_eq!(shrink_target(4, MAX, ms(330), 1, 200_000, ms(2640)), None);
}

#[test]
fn short_streak_does_not_shrink() {
    let (mut a, t0) = auto();
    run(&mut a, t0, &[20_000; 7], 400_000, MAX);
    assert_eq!(a.shrink_to, None);
    // Eight closes in 0.8 s.
    let (mut a, t0) = auto();
    a.rtt = Some(ms(100));
    let mut now = t0;
    for _ in 0..8 {
        now += ms(100);
        a.epoch_taken = 20_000;
        a.on_data(now, 1000, 400_000, 0, MAX, CAP);
    }
    assert_eq!(a.shrink_to, None);
}

#[test]
fn ooo_bytes_do_not_count_as_unread() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = MAX;
    inner.recv_buf_bytes = (MAX as usize) * 9 / 10;
    let a = inner.auto.as_mut().unwrap();
    a.rtt = Some(ms(330));
    let mut now = Instant::now();
    a.epoch_start = Some(now);
    for _ in 0..8 {
        now += ms(330);
        inner.unread = 0;
        inner.auto.as_mut().unwrap().epoch_taken = 1000;
        inner.auto_data(1000, now);
    }
    assert_eq!(inner.auto.as_ref().unwrap().shrink_to, None);
}

#[test]
fn growth_cancels_shrink() {
    let (mut a, t0) = auto();
    let now = run(&mut a, t0, &[20_000; 8], 400_000, MAX);
    assert_eq!(a.shrink_to, Some(80_000));
    // An epoch where the window grows: rx and taken both above max / k.
    a.epoch_rx = 500_000;
    a.epoch_taken = 500_000;
    assert!(
        a.on_data(now + ms(330), 1000, 400_000, 0, MAX, CAP)
            .is_some()
    );
    assert_eq!(a.shrink_to, None);
}

#[test]
fn reader_catching_up_cancels_shrink() {
    let (mut a, t0) = auto();
    let now = run(&mut a, t0, &[20_000; 8], 400_000, MAX);
    assert_eq!(a.shrink_to, Some(80_000));
    // unread below max / 2: the streak ends, the target stays; below max / 4: the target goes.
    let now = run(&mut a, now, &[20_000], 200_000, MAX);
    assert_eq!(a.shrink_to, Some(80_000));
    run(&mut a, now, &[20_000], 100_000, MAX);
    assert_eq!(a.shrink_to, None);
}

#[test]
fn long_epochs_count_for_shrink() {
    let (mut a, t0) = auto();
    a.rtt = Some(ms(100));
    // Epochs of 0.33 s are longer than two estimates (0.2 s): no growth, the streak still runs.
    let mut now = t0;
    for _ in 0..8 {
        now += ms(330);
        a.epoch_rx = 10_000_000;
        a.epoch_taken = 20_000;
        assert_eq!(a.on_data(now, 1000, 400_000, 0, MAX, CAP), None);
    }
    assert_eq!(a.grows, 0);
    // 4 x 160 000 x 0.1 / 2.64 = 24 242 -> floor of the window.
    assert_eq!(a.shrink_to, Some(MIN_RECV_WINDOW));
}

#[test]
fn shrink_never_below_min_window() {
    assert_eq!(
        shrink_target(4, MAX, ms(1), 100, 10, ms(2640)),
        Some(MIN_RECV_WINDOW)
    );
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = 70_000;
    inner.unread = 70_000;
    inner.auto.as_mut().unwrap().shrink_to = Some(MIN_RECV_WINDOW);
    for _ in 0..30 {
        inner.release_read(2000);
        assert!(inner.recv_rwnd_max >= MIN_RECV_WINDOW);
    }
}

#[test]
fn advertised_edge_never_moves_back() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = MAX;
    inner.unread = 400_000;
    inner.auto.as_mut().unwrap().shrink_to = Some(80_000);
    let edge = |i: &StreamInner, released: usize| {
        released as u64 + i.unread as u64 + u64::from(i.advertised_window())
    };
    let mut released = 0;
    let mut last = edge(&inner, 0);
    for n in [3000, 1, 777, 10_000, 3000, 50_000, 3000, 3000, 100_000] {
        inner.release_read(n);
        released += n;
        let now = edge(&inner, released);
        assert!(now >= last, "edge went back: {last} -> {now}");
        last = now;
    }
}

#[test]
fn off_without_token_unchanged() {
    let mut inner = stream_inner();
    inner.auto = None;
    inner.recv_rwnd_max = MAX;
    inner.unread = 400_000;
    inner.release_read(3000);
    assert_eq!(inner.recv_rwnd_max, MAX);
}

#[test]
fn release_beyond_unread_keeps_edge() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = MAX;
    inner.unread = 1000;
    inner.auto.as_mut().unwrap().shrink_to = Some(80_000);
    let before = inner.unread as u64 + u64::from(inner.advertised_window());
    // The reader asks to release 3000, but only 1000 bytes were queued: the step uses 1000 / 2.
    inner.release_read(3000);
    assert_eq!(inner.unread, 0);
    assert_eq!(inner.recv_rwnd_max, MAX - 500);
    let after = 1000 + inner.unread as u64 + u64::from(inner.advertised_window());
    assert!(
        after >= 1000 + before - 1000,
        "edge moved back: {after} < {before}"
    );
}

#[test]
fn streak_restarts_after_break() {
    // a) one fast epoch (unread between max / 4 and max / 2) breaks the streak.
    let (mut a, t0) = auto();
    let now = run(&mut a, t0, &[20_000; 5], 400_000, MAX);
    let now = run(&mut a, now, &[20_000], 200_000, MAX);
    run(&mut a, now, &[20_000; 3], 400_000, MAX);
    assert_eq!(a.shrink_to, None);
    // b) a growth epoch restarts the streak too.
    let (mut a, t0) = auto();
    let now = run(&mut a, t0, &[20_000; 5], 400_000, MAX);
    a.epoch_rx = 500_000;
    a.epoch_taken = 500_000;
    let now = now + ms(330);
    assert!(a.on_data(now, 1000, 400_000, 0, MAX, CAP).is_some());
    run(&mut a, now, &[20_000; 3], 400_000, MAX);
    assert_eq!(a.shrink_to, None);
}
