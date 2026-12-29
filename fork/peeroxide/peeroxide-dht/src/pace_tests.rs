//! Tests for `Pace` on a paused clock: own timers, the beat, and the switch between them.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, timeout};

use super::{Change, Pace, PaceWatch};

const PERIOD: Duration = Duration::from_secs(3);
const LONG: Duration = Duration::from_secs(3600);

async fn waited(watch: &mut PaceWatch) -> Duration {
    let from = Instant::now();
    watch.due(PERIOD).await;
    from.elapsed()
}

/// The next change; a wait that never ends fails the test.
async fn changed(watch: &mut PaceWatch) -> Change {
    let change = timeout(LONG, watch.change()).await;
    change.expect("no change")
}

fn at(seconds: u64, act: impl FnOnce() + Send + 'static) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        act();
    });
}

fn on_beat() -> (Arc<Pace>, PaceWatch) {
    let pace = Arc::<Pace>::default();
    pace.set_on_beat(true);
    let watch = pace.watch();
    (pace, watch)
}

#[tokio::test(start_paused = true)]
async fn own_timers_wait_for_the_period_and_ignore_a_beat() {
    let pace = Arc::<Pace>::default();
    let mut watch = pace.watch();
    let other = Arc::clone(&pace);
    at(1, move || other.beat());
    assert_eq!(waited(&mut watch).await.as_secs(), 3);
    assert!(timeout(LONG, watch.beat()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn on_the_beat_only_a_beat_ends_the_wait() {
    let (pace, mut watch) = on_beat();
    at(20, move || pace.beat());
    assert_eq!(waited(&mut watch).await.as_secs(), 20);
    assert!(timeout(LONG, watch.due(PERIOD)).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn missed_beats_count_as_one() {
    let (pace, mut watch) = on_beat();
    pace.beat();
    pace.beat();
    assert_eq!(waited(&mut watch).await.as_secs(), 0);
    assert!(timeout(LONG, watch.beat()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_switch_to_the_beat_stops_the_timer_that_runs() {
    let pace = Arc::<Pace>::default();
    let mut watch = pace.watch();
    let (first, second) = (Arc::clone(&pace), pace);
    at(1, move || first.set_on_beat(true));
    at(30, move || second.beat());
    assert_eq!(waited(&mut watch).await.as_secs(), 30);
}

#[tokio::test(start_paused = true)]
async fn a_switch_to_own_timers_starts_the_period() {
    let (pace, mut watch) = on_beat();
    at(10, move || pace.set_on_beat(false));
    assert_eq!(waited(&mut watch).await.as_secs(), 13);
}

#[tokio::test(start_paused = true)]
async fn the_same_mode_again_keeps_the_count() {
    let (pace, mut watch) = on_beat();
    pace.beat();
    watch.beat().await;
    pace.set_on_beat(true);
    assert!(timeout(LONG, watch.beat()).await.is_err());
    pace.beat();
    assert!(timeout(LONG, watch.beat()).await.is_ok());
}

/// A reader that is busy with a round sees only the last state.
#[tokio::test(start_paused = true)]
async fn a_beat_after_off_and_on_is_not_lost() {
    let (pace, mut watch) = on_beat();
    pace.beat();
    watch.beat().await;
    pace.set_on_beat(false);
    pace.set_on_beat(true);
    pace.beat();
    assert!(timeout(LONG, watch.beat()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn off_and_on_is_not_a_beat() {
    let (pace, mut watch) = on_beat();
    pace.beat();
    pace.beat();
    watch.beat().await;
    pace.set_on_beat(false);
    pace.set_on_beat(true);
    assert!(timeout(LONG, watch.beat()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_new_reader_does_not_count_the_beats_before_it() {
    let (pace, _) = on_beat();
    pace.beat();
    assert!(timeout(LONG, pace.watch().beat()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_beat_with_own_timers_does_not_count_later() {
    let pace = Arc::<Pace>::default();
    let mut watch = pace.watch();
    pace.beat();
    pace.set_on_beat(true);
    assert!(timeout(LONG, watch.beat()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn own_timers_after_an_unread_beat_wait_for_the_period() {
    let (pace, mut watch) = on_beat();
    pace.beat();
    pace.set_on_beat(false);
    assert_eq!(waited(&mut watch).await.as_secs(), 3);
}

#[tokio::test(start_paused = true)]
async fn change_tells_each_switch_of_the_mode() {
    let pace = Arc::<Pace>::default();
    let mut watch = pace.watch();
    assert!(timeout(LONG, watch.change()).await.is_err());
    pace.set_on_beat(true);
    assert_eq!(changed(&mut watch).await, Change::OnBeat);
    pace.set_on_beat(false);
    assert_eq!(changed(&mut watch).await, Change::OwnTimers);
}

#[tokio::test(start_paused = true)]
async fn change_tells_a_beat_once() {
    let (pace, mut watch) = on_beat();
    let other = Arc::clone(&pace);
    at(5, move || other.beat());
    assert_eq!(changed(&mut watch).await, Change::Beat);
    pace.beat();
    pace.beat();
    assert_eq!(changed(&mut watch).await, Change::Beat);
    assert!(timeout(LONG, watch.change()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn change_tells_the_mode_before_the_beat() {
    let pace = Arc::<Pace>::default();
    let mut watch = pace.watch();
    pace.set_on_beat(true);
    pace.beat();
    assert_eq!(changed(&mut watch).await, Change::OnBeat);
    assert_eq!(changed(&mut watch).await, Change::Beat);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_wait_for_a_change_loses_nothing() {
    let (pace, mut watch) = on_beat();
    assert!(timeout(PERIOD, watch.change()).await.is_err());
    pace.beat();
    assert_eq!(changed(&mut watch).await, Change::Beat);
}
