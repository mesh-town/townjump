//! Growth by pressure (token `rwp`): the three conditions, the cap, no RTT needed, the token, the `ZR` field.
use super::*;
use crate::native::stream::StreamInner;
use crate::native::stream::test_support::stream_inner;

const KIB: usize = 1024;
const W: u32 = 256 * 1024;

fn pressed() -> Auto {
    let mut a = Auto::new(4);
    a.pressure = true;
    // The reader took a lot just now: the gate above 256 KiB is open.
    a.taken.add(4 << 20, Instant::now());
    a
}

fn prime(inner: &mut StreamInner, at: Instant) {
    inner.auto.as_mut().unwrap().taken.add(4 << 20, at);
}

#[test]
fn pressure_grows_when_half_full_and_reader_keeps_up() {
    let mut a = pressed();
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 160 * KIB, W, 4 << 20, Instant::now()),
        Some(2 * W)
    );
    assert_eq!(a.pressure_grows, 1);
}

#[test]
fn pressure_waits_quarter_window_of_new_bytes() {
    let mut a = pressed();
    assert_eq!(
        a.pressure_grow(32 * KIB, 0, 160 * KIB, W, 4 << 20, Instant::now()),
        None
    );
    assert_eq!(
        a.pressure_grow(32 * KIB, 0, 160 * KIB, W, 4 << 20, Instant::now()),
        Some(2 * W)
    );
    // The count restarts after a growth.
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 400 * KIB, 2 * W, 4 << 20, Instant::now()),
        None
    );
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 400 * KIB, 2 * W, 4 << 20, Instant::now()),
        Some(4 * W)
    );
}

#[test]
fn pressure_off_when_reader_slow() {
    let mut a = pressed();
    assert_eq!(
        a.pressure_grow(64 * KIB, 100 * KIB, 100 * KIB, W, 4 << 20, Instant::now()),
        None
    );
}

#[test]
fn pressure_off_when_window_roomy() {
    let mut a = pressed();
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 120 * KIB, W, 4 << 20, Instant::now()),
        None
    );
}

#[test]
fn pressure_respects_cap() {
    let mut a = pressed();
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 160 * KIB, W, W, Instant::now()),
        None
    );
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 160 * KIB, W, W + W / 2, Instant::now()),
        Some(W + W / 2)
    );
}

#[test]
fn pressure_works_without_rtt_sample() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.auto.as_mut().unwrap().pressure = true;
    prime(&mut inner, Instant::now());
    inner.recv_rwnd_max = W;
    inner.recv_buf_bytes = 160 * KIB;
    assert_eq!(inner.auto.as_ref().unwrap().rtt, None);
    inner.auto_data(64 * KIB, Instant::now());
    assert_eq!(inner.recv_rwnd_max, 2 * W);
}

fn series(token: bool) -> Vec<u32> {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.auto.as_mut().unwrap().pressure = token;
    let t0 = Instant::now();
    prime(&mut inner, t0);
    inner.recv_rwnd_max = W;
    inner.recv_buf_bytes = 160 * KIB;
    (0..12)
        .map(|i| {
            inner.auto_data(16 * KIB, t0 + Duration::from_millis(10 * i));
            inner.recv_rwnd_max
        })
        .collect()
}

#[test]
fn pressure_off_without_token() {
    assert_eq!(series(false), vec![W; 12], "rwa4 alone keeps the window");
    assert_ne!(series(true), vec![W; 12], "the token changes the series");
}

#[test]
fn pressure_counted_in_view() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.auto.as_mut().unwrap().pressure = true;
    prime(&mut inner, Instant::now());
    inner.recv_rwnd_max = W;
    inner.recv_buf_bytes = 160 * KIB;
    inner.auto_data(64 * KIB, Instant::now());
    let v = inner.recv_view();
    assert_eq!((v.pressure_grows, v.grows), (1, 0));
}

#[test]
fn rwp_token_parses() {
    assert!(crate::native::stream::fix::parse_rwp("rwa4,rwp"));
    assert!(!crate::native::stream::fix::parse_rwp("rwa4"));
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn pressure_count_restarts_after_epoch_growth() {
    let t0 = Instant::now();
    let mut a = pressed();
    a.rtt = Some(ms(100));
    a.epoch_start = Some(t0);
    a.note_taken(1 << 20, t0);
    assert_eq!(
        a.pressure_grow(200 * KIB, 0, 0, W, 4 << 20, Instant::now()),
        None
    );
    assert_eq!(
        a.on_data(t0 + ms(150), 200 * KIB, 0, W, W, 4 << 20),
        Some(800 * 1024)
    );
    // Only 64 KiB came in since the epoch growth; 200 KiB are needed.
    assert_eq!(
        a.pressure_grow(64 * KIB, 0, 500 * KIB, 800 * 1024, 4 << 20, Instant::now()),
        None
    );
}

#[test]
fn pressure_growth_feeds_new_window_to_epoch() {
    let t0 = Instant::now();
    let mut inner = stream_inner();
    inner.enable_auto(4);
    inner.recv_rwnd_max = W;
    inner.recv_buf_bytes = 160 * KIB;
    prime(&mut inner, t0);
    let a = inner.auto.as_mut().unwrap();
    a.pressure = true;
    a.rtt = Some(ms(100));
    a.epoch_start = Some(t0);
    a.epoch_rx = 16 * KIB as u64;
    a.note_taken(80 * KIB, t0);
    inner.auto_data(64 * KIB, t0 + ms(150));
    // The epoch sees the new window: 4 * 80 KiB = 320 KiB <= 512 KiB, no epoch growth.
    assert_eq!(inner.recv_rwnd_max, 2 * W);
    let mark = inner.auto.as_ref().unwrap().mark.map(|m| m.target);
    assert_eq!(mark, Some(480 * KIB as u64));
}
