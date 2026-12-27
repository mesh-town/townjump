//! Three random punches run at a time; the next client waits.

use super::*;

/// The puzzle of the client `key`, after its punching round.
async fn started(node: &RandomPunches, key: u8) -> PunchState {
    let mut st = server_for(node, key).await;
    assert_eq!(refusal(punch(&mut st)), ERROR_NONE);
    run_puzzle().await;
    st
}

/// The answer to the punching round of the client `key`.
async fn call(node: &RandomPunches, key: u8) -> u64 {
    let mut st = server_for(node, key).await;
    refusal(punch(&mut st))
}

async fn three_punches(node: &RandomPunches) -> [PunchState; 3] {
    [
        started(node, 1).await,
        started(node, 2).await,
        started(node, 3).await,
    ]
}

#[tokio::test(start_paused = true)]
async fn three_clients_punch_at_once_and_the_fourth_waits() {
    let node = RandomPunches::default();
    let running = three_punches(&node).await;
    assert_eq!(call(&node, 4).await, ERROR_TRY_LATER);
    run_puzzle().await;
    assert!(
        running.iter().all(|st| !stopped(st)),
        "the three punches run"
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_call_replaces_only_its_own_punch() {
    let node = RandomPunches::default();
    let [first, old, third] = three_punches(&node).await;
    let new = started(&node, 2).await;
    assert!(stopped(&old));
    assert!(!stopped(&first) && !stopped(&new) && !stopped(&third));
    assert_eq!(call(&node, 4).await, ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn a_replaced_punch_frees_no_place() {
    let node = RandomPunches::default();
    let [_first, old, _third] = three_punches(&node).await;
    let _new = started(&node, 2).await;
    // The task of the old punch is over: it released all that it had.
    assert!(stopped(&old));
    assert_eq!(call(&node, 4).await, ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn one_free_place_is_enough() {
    let node = RandomPunches::default();
    let [first, _second, _third] = three_punches(&node).await;
    first.destroy();
    run_puzzle().await;
    let _fourth = started(&node, 4).await;
    assert_eq!(call(&node, 5).await, ERROR_TRY_LATER);
}

#[tokio::test(start_paused = true)]
async fn unknown_clients_each_take_a_place() {
    let node = RandomPunches::default();
    let mut running = Vec::new();
    for _ in 0..3 {
        let mut st = punching_server(&node).await;
        assert_eq!(refusal(punch(&mut st)), ERROR_NONE);
        running.push(st);
    }
    run_puzzle().await;
    let mut fourth = punching_server(&node).await;
    assert_eq!(refusal(punch(&mut fourth)), ERROR_TRY_LATER);
    assert!(
        running.iter().all(|st| !stopped(st)),
        "the three punches run"
    );
}
