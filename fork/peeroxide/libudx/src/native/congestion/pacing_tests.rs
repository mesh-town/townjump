//! Pacing token-bucket tests: time is set by hand (`Instant` + `Duration`), no sleeping.

use super::*;

const MS: Duration = Duration::from_millis(1);

#[test]
fn starts_with_initial_allowance() {
    let t = Instant::now();
    let mut bucket = TokenBucket::new();
    bucket.set_debt_mode(false);
    assert!(bucket.try_consume(25_000, t));
    assert!(!bucket.try_consume(1, t));
}

/// Every whole millisecond REPLACES the remainder with `elapsed_ms * rate`; the fractional tail stays in the time.
#[test]
fn refill_replaces_by_whole_milliseconds() {
    let t0 = Instant::now();
    let mut bucket = TokenBucket::new();
    bucket.set_debt_mode(false);
    bucket.set_rate(1000);

    // the first refill sets `last_refill = t0`
    assert!(bucket.try_consume(25_000, t0));
    assert_eq!(bucket.available, 0);

    bucket.refill(t0 + Duration::from_micros(900));
    assert_eq!(bucket.available, 0);

    bucket.refill(t0 + MS);
    assert_eq!(bucket.available, 1000);

    assert!(bucket.try_consume(400, t0 + MS));
    assert_eq!(bucket.available, 600);

    // 1.5 ms since the last refill: one whole millisecond, replacement (not 600 + 1000)
    bucket.refill(t0 + Duration::from_micros(2500));
    assert_eq!(bucket.available, 1000);
    assert_eq!(bucket.last_refill, Some(t0 + 2 * MS));

    assert!(bucket.try_consume(1000, t0 + Duration::from_micros(2500)));
    assert_eq!(bucket.available, 0);

    // exactly 1 ms has passed since t0 + 2 ms (with `last_refill = t0 + 2.5 ms` it would be 0)
    bucket.refill(t0 + 3 * MS);
    assert_eq!(bucket.available, 1000);
}

#[test]
fn delay_is_rest_of_millisecond() {
    let t0 = Instant::now();
    let mut bucket = TokenBucket::new();
    bucket.set_debt_mode(false);
    bucket.set_rate(1000);
    assert!(bucket.try_consume(25_000, t0));
    assert_eq!(
        bucket.delay_for(t0 + Duration::from_micros(300)),
        Duration::from_micros(700)
    );
}

#[test]
fn no_rate_never_delays() {
    let t = Instant::now();
    let mut bucket = TokenBucket::new();
    bucket.set_debt_mode(false);
    assert!(bucket.try_consume(25_000, t));
    assert_eq!(bucket.available, 0);
    assert_eq!(bucket.delay_for(t), Duration::ZERO);
}

#[test]
fn reset_restores_initial_allowance() {
    let t = Instant::now();
    let mut bucket = TokenBucket::new();
    bucket.set_debt_mode(false);
    bucket.set_rate(1000);
    assert!(bucket.try_consume(25_000, t));
    assert_eq!(bucket.available, 0);

    bucket.reset(t + MS);
    assert_eq!(bucket.available, 25_000);
    assert_eq!(bucket.last_refill, Some(t + MS));
}

fn bucket(debt: bool, rate: u32, t0: Instant) -> TokenBucket {
    let mut b = TokenBucket::new();
    b.set_debt_mode(debt);
    b.set_rate(rate);
    // drain the initial allowance
    assert!(b.try_consume(25_000, t0));
    b
}

/// Polls every millisecond; sends one packet whenever no delay is due. Returns packets sent.
fn run(debt: bool, rate: u32, pkt: u32, ms: u64) -> u32 {
    let t0 = Instant::now();
    let mut b = bucket(debt, rate, t0);
    let mut sent = 0;
    for i in 0..=ms {
        let now = t0 + Duration::from_millis(i);
        b.refill(now);
        if b.delay_for(now).is_zero() && b.try_consume(pkt, now) {
            sent += 1;
        }
    }
    sent
}

/// Sends packets while the pacer allows, polling every `step` ms. Returns bytes sent.
fn run_bytes(debt: bool, rate: u32, pkt: u32, step: u64, ms: u64) -> u64 {
    let t0 = Instant::now();
    let mut b = bucket(debt, rate, t0);
    let mut bytes = 0u64;
    let mut i = 0;
    while i <= ms {
        let now = t0 + Duration::from_millis(i);
        b.refill(now);
        let mut guard = 0;
        while b.delay_for(now).is_zero() && guard < 1000 {
            guard += 1;
            if !b.try_consume(pkt, now) {
                break;
            }
            bytes += u64::from(pkt);
        }
        i += step;
    }
    bytes
}

#[test]
fn fractional_rate_holds() {
    // 2500 bytes/ms, 1400-byte packets: 2_500_000 / 1400 = 1786 packets in 1000 ms.
    let n = run_bytes(true, 2500, 1400, 1, 999) / 1400;
    assert!((1750..=1822).contains(&n), "sent {n}");
    let n = run_bytes(false, 2500, 1400, 1, 999) / 1400;
    assert!((1980..=2020).contains(&n), "off: sent {n}");
}

#[test]
fn coarse_timer_holds_rate() {
    for rate in [500u64, 5000] {
        let bytes = run_bytes(true, rate as u32, 1400, 16, 1599);
        let want = rate * 1600;
        assert!(
            bytes.abs_diff(want) * 20 <= want,
            "rate {rate}: {bytes} vs {want}"
        );
    }
}

#[test]
fn rate_raise_shortens_delay() {
    let t = Instant::now();
    let mut b = bucket(true, 10, t);
    b.refill(t + MS);
    assert!(b.try_consume(1400, t + MS));
    let d = b.delay_for(t + MS);
    assert!(
        d >= Duration::from_millis(138) && d <= Duration::from_millis(142),
        "{d:?}"
    );
    b.set_rate(1400);
    assert!(b.delay_for(t + MS) <= Duration::from_millis(2));
}

#[test]
fn off_token_restores_floor() {
    assert!(run(false, 100, 1400, 999) >= 900);
}

#[test]
fn low_rate_holds_rate() {
    // 100 bytes/ms, 1400-byte packets: the target is about 71 packets in 1000 ms.
    assert!(
        run(false, 100, 1400, 999) >= 900,
        "defect: old pacer sends a packet per ms"
    );
    let n = run(true, 100, 1400, 999);
    assert!((69..=73).contains(&n), "sent {n}");
}

#[test]
fn high_rate_unchanged() {
    let a = run(false, 25_000, 1400, 100);
    let b = run(true, 25_000, 1400, 100);
    let diff = a.abs_diff(b);
    assert!(u64::from(diff) * 50 <= u64::from(a), "off {a}, on {b}");
}

#[test]
fn debt_at_most_one_packet() {
    let t = Instant::now();
    let mut b = bucket(true, 100, t);
    b.refill(t + MS);
    assert!(b.try_consume(1400, t + MS));
    assert!(b.balance() >= -1400, "balance {}", b.balance());
    // a forced second write cannot deepen the debt
    b.try_consume(1400, t + MS);
    assert!(b.balance() >= -1400);
}

#[test]
fn small_packet_small_delay() {
    let t = Instant::now();
    let mut b = bucket(true, 5, t);
    b.refill(t + MS);
    assert!(b.try_consume(100, t + MS));
    assert!(b.delay_for(t + MS) <= Duration::from_millis(20));
}

#[test]
fn zero_rate_never_delays() {
    let t = Instant::now();
    let mut b = TokenBucket::new();
    b.set_debt_mode(true);
    assert!(b.try_consume(25_000, t));
    assert_eq!(b.delay_for(t), Duration::ZERO);
}

#[test]
fn reset_restores_init_tokens() {
    let t = Instant::now();
    let mut b = bucket(true, 1000, t);
    b.reset(t + MS);
    assert_eq!(b.balance(), 25_000);
    assert_eq!(b.last_refill, Some(t + MS));
}

#[test]
fn delay_longer_than_1ms_is_returned() {
    let t = Instant::now();
    let mut b = bucket(true, 100, t);
    b.refill(t + MS);
    assert!(b.try_consume(1400, t + MS));
    // balance -1300: 14 ms to positive
    assert_eq!(b.delay_for(t + MS), Duration::from_millis(14));
}

#[test]
fn new_takes_env_mode_and_positive_balance_is_replaced() {
    let t = Instant::now();
    let mut b = TokenBucket::new();
    // the constructor takes the mode from UDX_FIX (empty under cargo test: debt on)
    assert_eq!(b.debt_mode, crate::native::stream::fix::pacer_debt());
    b.set_debt_mode(true);
    b.set_rate(1000);
    assert!(b.try_consume(25_000, t)); // balance 0
    b.refill(t + MS); // a zero balance is paid up: 0 + 1000
    assert_eq!(b.balance(), 1000);
    b.refill(t + 2 * MS); // a positive balance is replaced, not summed (same ceiling as C)
    assert_eq!(b.balance(), 1000);
}

#[test]
fn zero_to_positive_rate_with_debt_clears_debt() {
    let t = Instant::now();
    let mut b = bucket(true, 1, t);
    b.refill(t + MS);
    // a packet leaves with a nearly empty bucket: a debt of about one packet, 1400 ms to pay at 1 byte/ms
    assert!(b.try_consume(1400, t + MS));
    assert_eq!(b.delay_for(t + MS), Duration::from_millis(1400));
    // the rate drops to zero: refill leaves the bucket untouched however long it lasts
    b.set_rate(0);
    let later = t + Duration::from_secs(10);
    b.refill(later);
    assert!(b.balance() < 0, "no rate, no payment: {}", b.balance());
    // the rate comes back: the whole idle time counts at once, the debt is gone
    b.set_rate(1);
    b.refill(later);
    assert!(b.balance() > 0, "balance {}", b.balance());
    assert_eq!(b.delay_for(later), Duration::ZERO);
}
