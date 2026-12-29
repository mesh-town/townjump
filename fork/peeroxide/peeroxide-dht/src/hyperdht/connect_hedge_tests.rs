use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::time::{Instant, sleep, timeout};

use super::*;

/// What happened to one side of the race.
#[derive(Clone, Default)]
struct Probe {
    started: Arc<Mutex<Option<Duration>>>,
    ended: Arc<Mutex<Option<Duration>>>,
    dropped: Arc<Mutex<Option<Duration>>>,
    value_dropped: Arc<AtomicBool>,
}

/// Records when its future is dropped.
struct OnDrop(Probe, Instant);

impl Drop for OnDrop {
    fn drop(&mut self) {
        *self.0.dropped.lock().unwrap() = Some(self.1.elapsed());
    }
}

/// A result of the race; records when it is dropped.
#[derive(Debug)]
struct Value(&'static str, Arc<AtomicBool>);

impl Drop for Value {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Relaxed);
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

async fn side(probe: Probe, zero: Instant, after: Duration) {
    let _guard = OnDrop(probe.clone(), zero);
    *probe.started.lock().unwrap() = Some(zero.elapsed());
    sleep(after).await;
    *probe.ended.lock().unwrap() = Some(zero.elapsed());
}

fn route(probe: &Probe, zero: Instant, after: Duration, ok: bool) -> Route<Value> {
    let probe = probe.clone();
    Box::pin(async move {
        let flag = probe.value_dropped.clone();
        side(probe, zero, after).await;
        ok.then(|| Value("route", flag))
    })
}

async fn dial(
    probe: &Probe,
    zero: Instant,
    after: Duration,
    ok: bool,
) -> Result<Value, &'static str> {
    let flag = probe.value_dropped.clone();
    side(probe.clone(), zero, after).await;
    if ok {
        Ok(Value("dial", flag))
    } else {
        Err("dial failed")
    }
}

fn at(cell: &Mutex<Option<Duration>>) -> Option<Duration> {
    *cell.lock().unwrap()
}

/// Runs the race: the route answers at `route_ms`, the dial `dial_ms` after its start.
async fn race(
    (route_ms, route_ok): (u64, bool),
    (dial_ms, dial_ok): (u64, bool),
) -> (Result<&'static str, &'static str>, Duration, Probe, Probe) {
    let (r, d, zero) = (Probe::default(), Probe::default(), Instant::now());
    let got = hedged(
        route(&r, zero, ms(route_ms), route_ok),
        dial(&d, zero, ms(dial_ms), dial_ok),
    )
    .await;
    (got.map(|v| v.0), zero.elapsed(), r, d)
}

#[tokio::test(start_paused = true)]
async fn an_answer_in_time_never_starts_the_dial() {
    let (got, took, _, d) = race((900, true), (10, true)).await;
    assert_eq!(got, Ok("route"));
    assert_eq!(took, ms(900));
    assert_eq!(at(&d.started), None, "the dial was polled");
}

#[tokio::test(start_paused = true)]
async fn a_failed_route_starts_the_dial_at_once() {
    let (got, _, _, d) = race((300, false), (10, true)).await;
    assert_eq!(got, Ok("dial"));
    assert_eq!(at(&d.started), Some(ms(300)));
}

#[tokio::test(start_paused = true)]
async fn a_silent_route_starts_the_dial_after_a_second() {
    let (got, _, _, d) = race((60_000, false), (10, true)).await;
    assert_eq!(got, Ok("dial"));
    assert_eq!(at(&d.started), Some(ms(1000)));
}

#[tokio::test(start_paused = true)]
async fn the_route_can_still_win() {
    let (got, took, _, d) = race((1500, true), (60_000, true)).await;
    assert_eq!(got, Ok("route"));
    assert_eq!(took, ms(1500));
    assert_eq!(at(&d.started), Some(ms(1000)));
    assert_eq!(at(&d.dropped), Some(ms(1500)), "the dial was not dropped");
    assert_eq!(at(&d.ended), None);
}

#[tokio::test(start_paused = true)]
async fn a_failed_dial_waits_for_the_route() {
    let (got, took, _, _) = race((2000, true), (200, false)).await;
    assert_eq!(got, Ok("route"));
    assert_eq!(took, ms(2000));
}

#[tokio::test(start_paused = true)]
async fn both_failed_returns_the_error_of_the_dial() {
    // the dial fails first
    let (got, took, _, _) = race((2000, false), (200, false)).await;
    assert_eq!((got, took), (Err("dial failed"), ms(2000)));
    // the route fails first
    let (got, took, _, _) = race((1200, false), (1000, false)).await;
    assert_eq!((got, took), (Err("dial failed"), ms(2000)));
}

#[tokio::test(start_paused = true)]
async fn a_beaten_route_runs_to_its_end() {
    let (got, took, r, _) = race((4000, true), (100, true)).await;
    assert_eq!((got, took), (Ok("dial"), ms(1100)));
    assert_eq!(at(&r.ended), None);
    sleep(ms(3000)).await;
    assert_eq!(at(&r.ended), Some(ms(4000)), "the route was abandoned");
    assert!(
        r.value_dropped.load(Ordering::Relaxed),
        "its value was kept"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dropped_connect_drops_the_route() {
    let (r, d, zero) = (Probe::default(), Probe::default(), Instant::now());
    let connect = hedged(
        route(&r, zero, ms(4000), true),
        dial(&d, zero, ms(60_000), true),
    );
    assert!(timeout(ms(1500), connect).await.is_err());
    sleep(ms(5000)).await;
    assert_eq!(at(&r.dropped), Some(ms(1500)), "the route was not dropped");
    assert_eq!(at(&r.ended), None);
}
