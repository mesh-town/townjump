//! Window accounting: saturation, release, the update threshold and the floor of the maximum.
use super::*;
use crate::native::stream::test_support::stream_inner;

fn with_unread(unread: usize) -> StreamInner {
    let mut inner = stream_inner();
    inner.note_unread(unread);
    inner
}

#[test]
fn window_saturates_at_zero() {
    let inner = with_unread(DEFAULT_RWND as usize + 5_000);
    assert_eq!(inner.advertised_window(), 0);
}

#[test]
fn window_is_the_maximum_less_unread_and_buffered() {
    let mut inner = with_unread(1000);
    inner.recv_buf_bytes = 500;
    assert_eq!(inner.advertised_window(), DEFAULT_RWND - 1500);
    assert_eq!(inner.recv_queued(), 1500);
}

#[test]
fn release_saturates_at_zero() {
    let mut inner = with_unread(100);
    inner.release_read(1_000_000);
    assert_eq!(inner.unread, 0);
    assert_eq!(inner.advertised_window(), DEFAULT_RWND);
}

#[test]
fn release_reports_an_update_only_when_a_step_is_crossed() {
    let mut inner = with_unread(DEFAULT_RWND as usize);
    assert!(inner.release_read(1_048_577), "0 -> past the first step");
    assert!(!inner.release_read(1000), "inside the same step");
}

#[test]
fn update_due_crossing_a_multiple_of_the_step() {
    let max = 4_000;
    assert!(window_update_due(0, 1_000, max));
    assert!(window_update_due(900, 2_100, max));
    assert!(!window_update_due(1_000, 1_999, max));
    assert!(!window_update_due(1_500, 1_000, max));
}

#[test]
fn update_not_due_for_a_reader_that_keeps_up() {
    assert!(!window_update_due(3_100, 4_000, 4_000));
}

#[test]
fn maximum_has_a_floor() {
    let mut inner = stream_inner();
    inner.set_recv_window_max(1000);
    assert_eq!(inner.recv_rwnd_max, MIN_RECV_WINDOW);
    assert_eq!(inner.advertised_window(), MIN_RECV_WINDOW);
}

#[test]
fn growing_the_maximum_asks_for_an_update() {
    let mut inner = stream_inner();
    inner.set_recv_window_max(MIN_RECV_WINDOW);
    inner.note_unread(MIN_RECV_WINDOW as usize);
    assert!(inner.set_recv_window_max(1 << 20), "closed window reopened");
    assert!(!inner.set_recv_window_max(1 << 10), "shrinking is silent");
}

#[test]
fn out_of_order_fits_only_below_the_maximum() {
    let mut inner = stream_inner();
    inner.set_recv_window_max(MIN_RECV_WINDOW);
    inner.note_unread(MIN_RECV_WINDOW as usize - 10);
    assert!(inner.ooo_fits(10));
    assert!(!inner.ooo_fits(11));
}

#[test]
fn stamp_window_skips_destroy() {
    let mut data = vec![0u8; 20];
    data[2] = FLAG_DATA;
    stamp_window(&mut data, 0x0102_0304);
    assert_eq!(&data[8..12], &0x0102_0304u32.to_le_bytes());
    let mut destroy = vec![0u8; 20];
    destroy[2] = FLAG_DESTROY;
    stamp_window(&mut destroy, 7);
    assert_eq!(&destroy[8..12], &[0, 0, 0, 0]);
}

#[test]
fn off_by_default_window_equals_cap() {
    let mut inner = stream_inner();
    inner.set_recv_window_max(300_000);
    assert_eq!(inner.recv_rwnd_max, 300_000);
    assert_eq!(inner.recv_window_max(), 300_000);
    inner.receive_data(0, vec![0; 1000], FLAG_DATA);
    inner.release_read(1000);
    assert_eq!(inner.recv_rwnd_max, 300_000);
}

#[test]
fn starts_at_min_window() {
    let mut inner = stream_inner();
    inner.enable_auto(2);
    assert_eq!(inner.recv_window_max(), DEFAULT_RWND);
    assert_eq!(inner.advertised_window(), 65_536);
    inner.set_recv_window_max(4 * 1024 * 1024);
    assert_eq!(inner.advertised_window(), 65_536);
    inner.set_recv_window_max(64 * 1024);
    assert_eq!(inner.advertised_window(), 65_536);
}

#[test]
fn lower_cap_lowers_window() {
    let mut inner = stream_inner();
    inner.enable_auto(2);
    inner.recv_rwnd_max = 1_000_000;
    inner.set_recv_window_max(2_000_000);
    assert_eq!(
        inner.recv_rwnd_max, 1_000_000,
        "a higher cap does not raise the window"
    );
    inner.set_recv_window_max(512_000);
    assert_eq!(inner.recv_rwnd_max, 512_000);
    assert_eq!(inner.recv_window_max(), 512_000);
}

#[test]
fn ack_carries_grown_window() {
    use std::time::{Duration, Instant};
    let mut inner = stream_inner();
    inner.enable_auto(2);
    let rtt = Duration::from_millis(100);
    inner.auto.as_mut().unwrap().rtt = Some(rtt);
    // 200 KiB arrives and is read inside one epoch.
    inner.receive_data(0, vec![0; 200 * 1024], FLAG_DATA);
    inner.release_read(200 * 1024);
    inner.auto.as_mut().unwrap().epoch_start = Some(Instant::now() - rtt * 3 / 2);
    inner.receive_data(1, vec![0; 1000], FLAG_DATA);
    // k * 200 KiB = 400 KiB, but one step is at most k * 64 KiB = 128 KiB; the ACK of this packet carries it.
    assert_eq!(inner.recv_rwnd_max, 131_072);
    assert_eq!(inner.advertised_window(), 131_072 - 1000);
}

#[test]
fn field_turns_pressure_on() {
    let mut inner = stream_inner();
    inner.set_recv_window_auto(true);
    let auto = inner.auto.as_ref().expect("rule on");
    // The token `rwaN` is stronger than the field and grows by pressure only with `rwp`.
    let by_field = crate::native::stream::fix::rwa_k().is_none();
    assert_eq!(auto.pressure, by_field);
    assert_eq!(
        inner.recv_rwnd_max,
        MIN_RECV_WINDOW.min(inner.recv_rwnd_cap)
    );
}

#[test]
fn window_grows_with_live_reader() {
    use std::time::{Duration, Instant};
    // given: the automatic window on, a reader that takes everything at once, 100 ms round trip
    let mut inner = stream_inner();
    inner.enable_auto(2);
    let rtt = Duration::from_millis(100);
    inner.auto.as_mut().unwrap().rtt = Some(rtt);
    let start = inner.advertised_window();
    assert_eq!(start, 65_536);
    let mut seq = 0;
    let mut seen = vec![start];
    // when: four epochs pass, each fills the advertised window and the reader takes it
    for _ in 0..4 {
        let bytes = inner.advertised_window() as usize;
        inner.receive_data(seq, vec![0; bytes], FLAG_DATA);
        inner.release_read(bytes);
        seq += 1;
        // the RTT sampler keeps the lowest value it saw and real time is near zero here: set the 100 ms again
        inner.auto.as_mut().unwrap().rtt = Some(rtt);
        inner.auto.as_mut().unwrap().epoch_start = Some(Instant::now() - rtt * 3 / 2);
        inner.receive_data(seq, vec![0; 1000], FLAG_DATA);
        inner.release_read(1000);
        seq += 1;
        seen.push(inner.advertised_window());
    }
    // then: every epoch grows the window, and it ends well above the start
    assert!(seen.windows(2).all(|w| w[1] > w[0]), "{seen:?}");
    assert!(inner.advertised_window() > 4 * start, "{seen:?}");
}
