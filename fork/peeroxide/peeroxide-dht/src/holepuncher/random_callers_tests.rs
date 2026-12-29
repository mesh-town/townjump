//! The memory of the clients: it holds an entry only while the entry changes an answer.

use super::*;

#[tokio::test(start_paused = true)]
async fn old_callers_are_forgotten() {
    let mut callers = Callers::default();
    callers.relay_ended([1; 32], false, Instant::now());
    tokio::time::advance(MARK_LIFE / 2).await;
    callers.path_is_direct([2; 32], Instant::now());
    assert_eq!(callers.len(), 2);

    // The mark of the first client is over; the proof of the second one lives.
    tokio::time::advance(MARK_LIFE / 2).await;
    callers.relay_ended([3; 32], true, Instant::now());
    assert_eq!(callers.len(), 2);

    tokio::time::advance(MARK_LIFE).await;
    callers.path_is_direct([4; 32], Instant::now());
    assert_eq!(callers.len(), 1);
}
