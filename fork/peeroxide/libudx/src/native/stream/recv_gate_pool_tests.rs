//! Crowd rule of the pressure gate (`rwcK`): the gate limit is at least the pool divided by the streams that hold bytes of the node's budget.
use super::*;
use crate::RecvBudget;
use crate::native::stream::fix::{self, parse_rwc};
use crate::native::stream::test_support::stream_inner;
use std::sync::Arc;

const KIB: usize = 1024;
const MIB: u32 = 1 << 20;

/// A rule with the gate on and the field defaults of the pool; `holders` streams hold bytes of the budget.
fn crowd(holders: usize, pool_kib: u32) -> Auto {
    let mut a = Auto::new(4);
    a.pressure = true;
    a.gate_fast_kib = 1024;
    a.gate_pool_kib = pool_kib;
    a.holders = holders;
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

/// One pressure decision at 3.5 s with the window `max`: three quarters occupied, half a window of new bytes; cap 8 MiB.
fn grow(a: &mut Auto, t0: Instant, max: u32) -> Option<u32> {
    let ooo = (u64::from(max) * 3 / 4) as usize;
    a.pressure_grow(max as usize / 2, 0, ooo, max, 8 * MIB, ms(t0, 3500))
}

#[test]
fn lone_stream_is_free_of_gate() {
    let t0 = Instant::now();
    let mut a = crowd(1, 8192);
    assert_eq!(grow(&mut a, t0, MIB), Some(2 * MIB));
    assert_eq!(grow(&mut a, t0, 2 * MIB), Some(4 * MIB));
    assert_eq!(a.pressure_denied, 0);
    let mut b = crowd(1, 0);
    assert_eq!(grow(&mut b, t0, MIB), None);
    assert_eq!(b.pressure_denied, 1);
}

#[test]
fn two_holders_keep_the_cap() {
    let mut a = crowd(2, 8192);
    let got = a.pressure_grow(
        MIB as usize,
        0,
        3 * MIB as usize,
        2 * MIB,
        4 * MIB,
        Instant::now(),
    );
    assert_eq!(got, Some(4 * MIB));
}

#[test]
fn pool_share_clips_step() {
    let t0 = Instant::now();
    let mut a = crowd(3, 8192);
    assert_eq!(grow(&mut a, t0, 2 * MIB), Some(2_796_202));
    assert_eq!(grow(&mut a, t0, 2_796_202), None);
    assert_eq!(a.pressure_denied, 1);
}

#[test]
fn crowd_keeps_taken_gate() {
    let t0 = Instant::now();
    let mut a = crowd(40, 8192);
    taken(&mut a, t0, 200);
    assert_eq!(grow(&mut a, t0, 512 * 1024), Some(800 * 1024));
    let mut b = crowd(40, 8192);
    taken(&mut b, t0, 200);
    assert_eq!(grow(&mut b, t0, MIB), None);
}

#[test]
fn larger_of_taken_and_share_wins() {
    let t0 = Instant::now();
    let mut a = crowd(8, 8192);
    taken(&mut a, t0, 150);
    assert_eq!(grow(&mut a, t0, 512 * 1024), Some(MIB));
}

/// Windows after each of the seconds with taken 13, 90, 220, 500, 900, 1800 KiB; start 256 KiB, constant pressure.
fn ramp(gate_secs: u32, holders: usize) -> Vec<u32> {
    let t0 = Instant::now();
    let mut a = crowd(holders, 8192);
    a.gate_secs = gate_secs;
    let mut max = 256 * 1024;
    let mut out = Vec::new();
    for (s, kib) in [13usize, 90, 220, 500, 900, 1800].into_iter().enumerate() {
        a.note_taken(kib * KIB, ms(t0, s as u64 * 1000));
        let ooo = (u64::from(max) * 3 / 4) as usize;
        let now = ms(t0, s as u64 * 1000 + 500);
        if let Some(w) = a.pressure_grow(max as usize / 2, 0, ooo, max, 4 * MIB, now) {
            max = w;
        }
        out.push(max);
    }
    out
}

#[test]
fn lone_ramp_equals_ungated() {
    assert_eq!(ramp(4, 1), ramp(0, 1));
    assert!(ramp(4, 40)[4] < ramp(0, 40)[4]);
}

#[test]
fn no_budget_keeps_reader_rate_gate() {
    let mut a = crowd(0, 8192);
    assert_eq!(grow(&mut a, Instant::now(), MIB), None);
    assert_eq!(a.pressure_denied, 1);
}

/// One stream with bytes behind a hole, a budget far from used, and `others` more holders on the budget.
fn grown_window(others: usize) -> u32 {
    let budget = Arc::new(RecvBudget::new(256 * 1024 * 1024));
    let mut inner = stream_inner();
    inner.recv_rwnd_cap = 8 * MIB;
    inner.enable_auto(4);
    inner.recv_rwnd_max = MIB;
    let a = inner.auto.as_mut().expect("auto");
    a.pressure = true;
    a.set_gate_from_env();
    (a.gate_secs, a.gate_fast_kib, a.gate_pool_kib) = (4, 1024, 8192);
    let ooo = MIB as usize * 3 / 4;
    inner.recv_buf_bytes = ooo;
    let mut share = crate::native::stream::recv_share::RecvShare::new(budget.clone());
    share.add(ooo);
    inner.budget = Some(share);
    for _ in 0..others {
        budget.holder_add();
    }
    inner.auto_data(MIB as usize / 2, Instant::now());
    inner.recv_rwnd_max
}

/// A stream without a node budget goes through `auto_data` with 0 holders: the gate on the reader rate stays.
#[test]
fn no_budget_wiring_keeps_reader_rate_gate() {
    let mut inner = stream_inner();
    assert!(inner.budget.is_none());
    inner.recv_rwnd_cap = 8 * MIB;
    inner.enable_auto(4);
    inner.recv_rwnd_max = MIB;
    let a = inner.auto.as_mut().expect("auto");
    a.pressure = true;
    (a.gate_secs, a.gate_fast_kib, a.gate_pool_kib) = (4, 1024, 8192);
    inner.recv_buf_bytes = MIB as usize * 3 / 4;
    inner.auto_data(MIB as usize / 2, Instant::now());
    let a = inner.auto.as_ref().expect("auto");
    assert_eq!(inner.recv_rwnd_max, MIB);
    assert_eq!((a.pressure_denied, a.holders), (1, 0));
}

#[test]
fn budget_holders_reach_gate() {
    assert_eq!(grown_window(0), 2 * MIB);
    assert_eq!(grown_window(40), MIB);
}

#[test]
fn rwc_token_parses() {
    for (s, k) in [
        ("rwc0", 0),
        ("rwc4096", 4096),
        ("rwc8192", 8192),
        ("rwc65536", 65536),
    ] {
        assert_eq!(parse_rwc(s), Some(k), "{s}");
    }
    assert_eq!(parse_rwc("rwa4,rwc512"), Some(512));
    for bad in ["rwc", "rwc+1", "rwc01", "rwc65537", "", "rwt4"] {
        assert_eq!(parse_rwc(bad), None, "{bad}");
    }
}

#[test]
fn field_rule_gets_default_pool() {
    let token = std::env::var("UDX_FIX").unwrap_or_default();
    if parse_rwc(&token).is_some() {
        return; // an explicit rwcK token sets the pool itself
    }
    assert_eq!(fix::GATE_POOL_DEFAULT, 8192);
    let mut inner = stream_inner();
    inner.set_recv_window_auto(true);
    assert_eq!(inner.auto.as_ref().expect("auto").gate_pool_kib, 8192);
}

#[test]
fn lab_rule_gets_pool() {
    let a = crate::native::stream::init::lab_rule(4);
    assert_eq!(a.gate_pool_kib, fix::rwc_kib());
    let token = std::env::var("UDX_FIX").unwrap_or_default();
    if parse_rwc(&token).is_none() {
        assert_eq!(a.gate_pool_kib, 8192);
    }
}

#[test]
fn crowd_gates_fast_reader_by_default() {
    // Field defaults: no threshold, pool 8 MiB. With 48 holders the share (170 KiB) is below 256 KiB,
    // so a reader that took 1.5 MiB in 4 s grows to 1.5 MiB, not 2 MiB.
    let t0 = Instant::now();
    let mut a = crowd(48, fix::GATE_POOL_DEFAULT);
    a.gate_fast_kib = fix::GATE_FAST_DEFAULT;
    taken(&mut a, t0, 384);
    assert_eq!(grow(&mut a, t0, MIB), Some(1536 * KIB as u32));
}
