//! The remainder of the node budget is shared between the streams that hold bytes: the holder count, the divided
//! window, the update step counted from the share, and many streams filling at once.
use super::*;
use crate::native::stream::recv_window::MIN_RECV_WINDOW;
use crate::native::stream::test_support::stream_inner;

const KIB: usize = 1024;

fn node(limit: usize) -> Arc<RecvBudget> {
    Arc::new(RecvBudget::new(limit as u64))
}

fn joined(budget: &Arc<RecvBudget>) -> StreamInner {
    let mut inner = stream_inner();
    inner.set_recv_budget(budget.clone());
    inner
}

fn holding(budget: &Arc<RecvBudget>, bytes: usize) -> StreamInner {
    let mut inner = joined(budget);
    inner.note_unread(bytes);
    inner
}

#[test]
fn share_splits_rest_between_holders() {
    let budget = node(1024 * KIB);
    let streams: Vec<StreamInner> = (0..8).map(|_| holding(&budget, 64 * KIB)).collect();
    assert_eq!((budget.holders(), budget.used()), (8, 512 * KIB as u64));
    for s in &streams {
        assert_eq!(
            s.advertised_window(),
            64 * KIB as u32,
            "512 KiB / 8, not 512"
        );
    }
}

#[test]
fn lone_holder_gets_whole_rest() {
    let budget = node(1024 * KIB);
    let holder = holding(&budget, 100 * KIB);
    let _empty: Vec<StreamInner> = (0..20).map(|_| joined(&budget)).collect();
    assert_eq!(budget.holders(), 1);
    assert_eq!(
        holder.advertised_window(),
        924 * KIB as u32,
        "the whole rest"
    );
    // The own window is the smaller one when the rest is bigger.
    let big = node(8 * 1024 * KIB);
    let holder = holding(&big, 100 * KIB);
    assert_eq!(
        holder.advertised_window(),
        holder.recv_rwnd_max - 100 * KIB as u32
    );
}

#[test]
fn empty_stream_counts_itself() {
    let budget = node(1024 * KIB);
    let _held: Vec<StreamInner> = (0..3).map(|_| holding(&budget, 100 * KIB)).collect();
    let empty = joined(&budget);
    assert_eq!(empty.advertised_window(), 724 * KIB as u32 / 4);
    // The share is under the floor: the floor holds.
    let tight = node(400 * KIB);
    let _held: Vec<StreamInner> = (0..3).map(|_| holding(&tight, 100 * KIB)).collect();
    assert_eq!(joined(&tight).advertised_window(), MIN_RECV_WINDOW);
}

#[test]
fn holders_back_to_zero() {
    let budget = node(1024 * KIB);
    let mut a = joined(&budget);
    assert_eq!(budget.holders(), 0, "joining is not holding");
    a.note_unread(100);
    assert_eq!(budget.holders(), 1, "the first byte");
    a.note_unread(50);
    assert_eq!(budget.holders(), 1, "more bytes, the same holder");
    a.release_read(100);
    assert_eq!(budget.holders(), 1);
    a.release_read(50);
    assert_eq!((budget.holders(), budget.used()), (0, 0), "read to zero");
    a.receive_data(5, vec![1u8; 70], FLAG_DATA);
    assert_eq!(budget.holders(), 1, "out-of-order bytes count");
    drop(a);
    assert_eq!((budget.holders(), budget.used()), (0, 0), "drop with bytes");

    // A move to another budget carries the holder.
    let other = node(1024 * KIB);
    let mut c = holding(&budget, 10);
    c.set_recv_budget(other.clone());
    assert_eq!((budget.holders(), budget.used()), (0, 0));
    assert_eq!((other.holders(), other.used()), (1, 10));
    drop(c);
    assert_eq!((other.holders(), other.used()), (0, 0));
}

/// 8 holders, 7 of them with 64 KiB and this one with `mine`, in a budget of `limit`; the peer holds `sent`.
fn eight(limit: usize, mine: usize, sent: u32) -> (StreamInner, Vec<StreamInner>) {
    let budget = node(limit);
    let others = (0..7).map(|_| holding(&budget, 64 * KIB)).collect();
    let inner = holding(&budget, mine);
    inner.last_sent_window.set(Some(sent));
    (inner, others)
}

#[test]
fn window_update_due_when_share_small() {
    // The peer holds 0; the share after the read is 67.5 KiB, own window 4 MiB.
    let (mut inner, _others) = eight(1024 * KIB, 96 * KIB, 0);
    assert_eq!(inner.advertised_window(), 60 * KIB as u32);
    assert!(inner.release_read(60 * KIB), "the update is due");
    // The peer holds 70 KiB (above the floor): the step is counted from the share (195 KiB), not from 2 MiB / 4.
    let (mut inner, _others) = eight(2048 * KIB, 96 * KIB, 70 * KIB as u32);
    assert!(inner.release_read(60 * KIB), "a share step is crossed");
}

#[test]
fn simultaneous_fill_stays_near_budget() {
    let limit = 1024 * KIB;
    let budget = node(limit);
    let mut streams: Vec<StreamInner> = (0..8).map(|_| joined(&budget)).collect();
    let (mut seq, mut peak, mut used_at) = (0u32, 0u64, Vec::new());
    for tick in 0..30 {
        for s in streams.iter_mut() {
            let w = s.advertised_window() as usize;
            if w > 0 {
                s.receive_data(seq, vec![1u8; w], FLAG_DATA);
            }
        }
        seq += 1;
        peak = peak.max(budget.used());
        if tick >= 9 {
            used_at.push(budget.used());
        }
        for s in streams.iter_mut() {
            let n = s.unread.min(60 * KIB);
            s.release_read(n);
        }
    }
    used_at.sort_unstable();
    let median = used_at[used_at.len() / 2];
    assert!(peak <= (limit + 8 * 64 * KIB) as u64, "peak {peak}");
    assert!(median <= (limit as u64) * 11 / 10, "median {median}");
}

#[test]
fn empty_stream_leaves_holders_alone() {
    let budget = node(1024 * KIB);
    let a = holding(&budget, 100 * KIB);
    let mut b = joined(&budget);
    b.release_read(0);
    b.release_read(10);
    assert_eq!(budget.holders(), 1, "an empty stream reads");
    drop(b);
    assert_eq!(budget.holders(), 1, "an empty stream closes");
    let mut c = holding(&budget, 10);
    assert_eq!(budget.holders(), 2);
    c.release_read(10);
    drop(c);
    assert_eq!(budget.holders(), 1, "a holder that read all and closed");
    let other = node(1024 * KIB);
    let mut d = joined(&budget);
    d.set_recv_budget(other.clone());
    assert_eq!(budget.holders(), 1, "an empty stream moves away");
    assert_eq!(other.holders(), 0);
    assert_eq!(a.advertised_window(), 924 * KIB as u32, "the whole rest");
}

#[test]
fn update_step_from_floor_when_share_below_floor() {
    // 8 holders; after the read the share is 30 KiB (under the 64 KiB floor), the rest is 240 KiB.
    let (mut inner, _others) = eight(724 * KIB, 96 * KIB, 20 * KIB as u32);
    assert!(
        !inner.release_read(60 * KIB),
        "20 -> 30 KiB is under the 16 KiB floor step"
    );
    assert_eq!(inner.advertised_window(), 30 * KIB as u32);
}
