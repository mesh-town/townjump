//! The node receive budget: accounting, the advertised remainder and floor, out-of-order intake, the growth stop,
//! the update step, separate nodes and the field that switches the rule on.
use super::*;
use crate::native::stream::recv_window::MIN_RECV_WINDOW;
use crate::native::stream::test_support::{peer_packet, stream_inner};
use std::time::Duration;

const KIB: usize = 1024;
const MAX: u32 = 4 * 1024 * 1024;

fn with_budget(limit: usize) -> (StreamInner, Arc<RecvBudget>) {
    let budget = Arc::new(RecvBudget::new(limit as u64));
    let mut inner = stream_inner();
    inner.set_recv_budget(budget.clone());
    (inner, budget)
}

fn data(inner: &mut StreamInner, seq: u32, len: usize) {
    inner.receive_data(seq, vec![1u8; len], FLAG_DATA);
}

#[test]
fn budget_counts_unread_and_ooo() {
    let (mut inner, budget) = with_budget(MAX as usize);
    data(&mut inner, 0, 1000);
    data(&mut inner, 2, 500);
    assert_eq!((inner.unread, inner.recv_buf_bytes), (1000, 500));
    assert_eq!(budget.used(), 1500);
    // The gap closes: the buffered bytes go to the reader, the sum stays.
    data(&mut inner, 1, 200);
    assert_eq!((inner.unread, inner.recv_buf_bytes), (1700, 0));
    assert_eq!(budget.used(), 1700);
    inner.release_read(1000);
    assert_eq!(budget.used(), 700);
}

#[test]
fn budget_returned_on_drop() {
    let (mut inner, budget) = with_budget(MAX as usize);
    data(&mut inner, 0, 3000);
    data(&mut inner, 5, 700);
    assert_eq!(budget.used(), 3700);
    drop(inner);
    assert_eq!(budget.used(), 0);

    // A stream that abandons its data returns it at once.
    let (mut inner, budget) = with_budget(MAX as usize);
    data(&mut inner, 0, 3000);
    data(&mut inner, 5, 700);
    inner.abandon_unsent();
    assert_eq!(budget.used(), 0);

    // The reader is gone (the receiver of the channel is dropped): the bytes come back at once.
    let (inner, budget) = with_budget(MAX as usize);
    let shared = Mutex::new(inner);
    let packet = peer_packet(FLAG_DATA, 0, 0, &[9u8; 4000]);
    let header = Header::decode(&packet).expect("header");
    let _ = receive::handle_data_packet(&shared, &header, &packet);
    assert_eq!(budget.used(), 0);
    assert_eq!(shared.lock().unwrap().unread, 0);
}

#[test]
fn advertised_takes_node_remainder() {
    let budget = Arc::new(RecvBudget::new(1024 * KIB as u64));
    let (mut a, mut b) = (stream_inner(), stream_inner());
    a.set_recv_budget(budget.clone());
    b.set_recv_budget(budget.clone());
    a.note_unread(600 * KIB);
    assert_eq!(b.recv_rwnd_max, MAX);
    // The empty stream counts itself next to the one holder: 424 KiB / 2.
    assert_eq!(b.advertised_window(), 212 * KIB as u32);
}

#[test]
fn advertised_keeps_floor() {
    let (mut a, budget) = with_budget(256 * KIB);
    a.note_unread(300 * KIB);
    let mut empty = stream_inner();
    empty.set_recv_budget(budget.clone());
    assert_eq!(empty.advertised_window(), MIN_RECV_WINDOW);
    empty.note_unread(MIN_RECV_WINDOW as usize);
    assert_eq!(empty.advertised_window(), 0);
}

#[test]
fn ooo_over_budget_dropped_in_order_taken() {
    let (mut inner, budget) = with_budget(256 * KIB);
    budget.add(300 * KIB);
    inner.note_unread(100 * KIB);
    let used = budget.used();
    data(&mut inner, 5, 1000);
    assert_eq!(
        inner.recv_buf_bytes, 0,
        "out of order and over budget: not taken"
    );
    assert_eq!(budget.used(), used);
    data(&mut inner, 0, 1000);
    assert_eq!(inner.unread, 100 * KIB + 1000, "in order: always taken");
    assert_eq!(budget.used(), used + 1000);
}

/// One epoch of a stream whose rule is already on, ending now: the rate asks for growth from the 64 KiB start.
fn run_epoch(inner: &mut StreamInner) -> u32 {
    let now = Instant::now();
    let a = inner.auto.as_mut().expect("auto");
    a.rtt = Some(Duration::from_millis(330));
    a.epoch_start = Some(now - Duration::from_millis(400));
    a.epoch_rx = 500_000;
    a.epoch_taken = 500_000;
    inner.auto_data(1000, now);
    inner.recv_rwnd_max
}

fn epoch(inner: &mut StreamInner) -> u32 {
    inner.enable_auto(4);
    run_epoch(inner)
}

#[test]
fn auto_holds_near_budget() {
    let grown = epoch(&mut stream_inner());
    assert!(grown > MIN_RECV_WINDOW, "without a budget the epoch grows");
    let (mut near, budget) = with_budget(1024 * KIB);
    budget.add(768 * KIB);
    assert_eq!(
        epoch(&mut near),
        MIN_RECV_WINDOW,
        "at 3/4 the maximum stays"
    );
    let (mut low, budget) = with_budget(1024 * KIB);
    budget.add(768 * KIB - 2000);
    assert_eq!(epoch(&mut low), grown, "below 3/4 the growth is the same");
}

#[test]
fn window_update_step_from_budget() {
    let (mut inner, _budget) = with_budget(256 * KIB);
    inner.note_unread(256 * KIB);
    assert_eq!(inner.advertised_window(), 0);
    assert!(
        inner.release_read(64 * KIB),
        "the budget-sized step is crossed"
    );
}

#[test]
fn two_nodes_two_counters() {
    let (mut first, b1) = with_budget(MAX as usize);
    let (_second, b2) = with_budget(MAX as usize);
    data(&mut first, 0, 5000);
    assert_eq!((b1.used(), b2.used()), (5000, 0));
}

#[test]
fn auto_field_grows_like_rwa4() {
    if fix::rwa_k().is_some() {
        return; // under a token the field cannot be told from it
    }
    let mut field = stream_inner();
    field.set_recv_window_auto(true);
    assert_eq!(field.recv_rwnd_max, MIN_RECV_WINDOW);
    let by_field = run_epoch(&mut field);
    assert_eq!(by_field, epoch(&mut stream_inner()));
    assert_eq!(by_field, 262_144);
    let mut two = stream_inner();
    two.enable_auto(2);
    assert_ne!(by_field, run_epoch(&mut two));
    field.set_recv_window_auto(false);
    assert!(field.auto.is_none());
    assert_eq!(field.recv_rwnd_max, MAX);
}

#[test]
fn advertised_own_window_below_remainder() {
    let (mut inner, _budget) = with_budget(1024 * KIB);
    inner.enable_auto(4);
    inner.note_unread(16 * KIB);
    assert_eq!(
        inner.advertised_window(),
        (MIN_RECV_WINDOW as usize - 16 * KIB) as u32
    );
}

#[test]
fn ooo_under_floor_taken_when_budget_spent() {
    let (mut inner, budget) = with_budget(256 * KIB);
    budget.add(300 * KIB);
    let used = budget.used();
    data(&mut inner, 5, 1000);
    assert_eq!(inner.recv_buf_bytes, 1000);
    assert_eq!(budget.used(), used + 1000);
}

#[test]
fn budget_joined_after_data_counts_held() {
    let mut inner = stream_inner();
    data(&mut inner, 0, 1000);
    data(&mut inner, 3, 500);
    let b1 = Arc::new(RecvBudget::new(1 << 20));
    let b2 = Arc::new(RecvBudget::new(1 << 20));
    inner.set_recv_budget(b1.clone());
    assert_eq!(b1.used(), 1500);
    inner.set_recv_budget(b2.clone());
    assert_eq!((b1.used(), b2.used()), (0, 1500));
    drop(inner);
    assert_eq!(b2.used(), 0);
}

#[test]
fn window_update_on_floor() {
    let (mut inner, budget) = with_budget(1024 * KIB);
    budget.add(1024 * KIB);
    inner.note_unread(MIN_RECV_WINDOW as usize);
    assert_eq!(inner.advertised_window(), 0);
    assert!(inner.release_read(32 * KIB), "the floor step is crossed");
}

fn pressured(inner: &mut StreamInner) {
    inner.enable_auto(4);
    inner.auto.as_mut().expect("auto").pressure = true;
}

#[test]
fn pressure_growth_holds_near_budget() {
    // Without a budget the out-of-order bytes press the window open.
    let mut free = stream_inner();
    pressured(&mut free);
    data(&mut free, 5, 40_000);
    assert!(free.recv_rwnd_max > MIN_RECV_WINDOW, "pressure grows");
    // At 3/4 of the budget the same pressure leaves the maximum alone.
    let (mut near, budget) = with_budget(1024 * KIB);
    budget.add(768 * KIB);
    pressured(&mut near);
    data(&mut near, 5, 40_000);
    assert_eq!(near.recv_rwnd_max, MIN_RECV_WINDOW);
    assert_eq!(near.auto.as_ref().expect("auto").pressure_grows, 0);
}

#[test]
fn budget_clamp_is_not_pressure() {
    // The budget cuts the advertised window to about half of the maximum; the stream holds almost nothing.
    let (mut inner, budget) = with_budget(512 * KIB);
    budget.add(380 * KIB);
    pressured(&mut inner);
    inner.recv_rwnd_max = 256 * KIB as u32;
    assert!(inner.advertised_window() <= 132 * KIB as u32);
    data(&mut inner, 5, 20_000);
    assert_eq!(inner.recv_rwnd_max, 256 * KIB as u32);
    assert_eq!(inner.auto.as_ref().expect("auto").pressure_grows, 0);
}

#[test]
fn window_update_after_other_stream_released() {
    // The window that went to the peer is 0; another stream frees budget before this reader reads.
    let (mut inner, budget) = with_budget(1024 * KIB);
    budget.add(960 * KIB);
    inner.note_unread(64 * KIB);
    assert_eq!(inner.sent_window(), 0);
    budget.sub(200 * KIB);
    assert!(
        inner.release_read(32 * KIB),
        "the peer still holds 0, the window is 232 KiB"
    );
}

#[test]
fn budget_clamp_is_not_a_gate_denial() {
    // At 3/4 of the budget the cap equals the maximum: the budget holds the window, not the gate.
    let (mut inner, budget) = with_budget(2048 * KIB);
    budget.add(1600 * KIB);
    pressured(&mut inner);
    inner.recv_rwnd_max = 512 * KIB as u32;
    for seq in [5, 7, 9] {
        data(&mut inner, seq, 100 * KIB);
    }
    let auto = inner.auto.as_ref().expect("auto");
    assert_eq!(auto.pressure_denied, 0);
    assert_eq!(inner.recv_rwnd_max, 512 * KIB as u32);
}
