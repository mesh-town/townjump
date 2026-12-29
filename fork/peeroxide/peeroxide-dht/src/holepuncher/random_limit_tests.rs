//! The place of a random punch is free again after each way a punch can end.

use libudx::UdxRuntime;
use tokio::sync::mpsc;
use tokio::time::Duration;

use super::*;
use crate::hyperdht_messages::FIREWALL_CONSISTENT;
use crate::messages::Ipv4Peer;
use crate::socket_pool::SocketPool;

/// A passive puncher of `node` with a RANDOM peer at a documentation address. `verified = false`: `punch()` refuses at once.
async fn puncher(node: &RandomPunches, verified: bool) -> (Holepuncher, SocketPool, UdxRuntime) {
    let rt = UdxRuntime::new().expect("runtime");
    let pool = SocketPool::new("127.0.0.1".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut p = Holepuncher::new(&pool, &rt, true, false, FIREWALL_RANDOM, tx)
        .await
        .expect("puncher");
    // A CONSISTENT socket that counts as random: a running punch uses one socket only.
    node.assume_random_nat();
    p.count_random_punches(node);
    p.nat.firewall = FIREWALL_CONSISTENT;
    let remote = Ipv4Peer {
        host: "192.0.2.7".into(),
        port: 7000,
    };
    let host = verified.then_some("192.0.2.7");
    p.update_remote(true, FIREWALL_RANDOM, &[remote], host);
    assert!(p.reserve_random_place(false));
    (p, pool, rt)
}

fn running(node: &RandomPunches) -> usize {
    node.places().owners.len()
}

#[tokio::test(start_paused = true)]
async fn place_is_free_after_success() {
    let node = RandomPunches::default();
    let (mut p, pool, rt) = puncher(&node, true).await;
    let cut = tokio::time::timeout(Duration::from_secs(1), p.punch(&pool, &rt)).await;
    assert!(cut.is_err(), "the punch still runs");
    assert_eq!(running(&node), 1);
    // The client arrived: its connection drops the puncher.
    drop(p);
    assert_eq!(running(&node), 0);
}

#[tokio::test(start_paused = true)]
async fn place_is_free_after_the_deadline() {
    let node = RandomPunches::default();
    let (mut p, pool, rt) = puncher(&node, true).await;
    assert!(p.punch(&pool, &rt).await);
    // The puncher gave up and still lives.
    assert!(p.destroyed);
    assert_eq!(running(&node), 0);
}

#[tokio::test]
async fn place_is_free_after_a_refused_punch() {
    let node = RandomPunches::default();
    let (mut p, pool, rt) = puncher(&node, false).await;
    assert!(!p.punch(&pool, &rt).await);
    assert!(!p.destroyed);
    assert_eq!(running(&node), 0);
}

#[tokio::test]
async fn place_is_free_after_destroy() {
    let node = RandomPunches::default();
    let (mut p, _pool, _rt) = puncher(&node, true).await;
    p.destroy();
    assert_eq!(running(&node), 0);
}

#[tokio::test]
async fn place_is_free_after_a_panic() {
    let node = RandomPunches::default();
    let (p, _pool, _rt) = puncher(&node, true).await;
    let task = tokio::spawn(async move {
        let _puzzle = p;
        panic!("boom");
    });
    assert!(task.await.is_err());
    assert_eq!(running(&node), 0);
}

#[tokio::test]
async fn a_replacement_adds_no_owner() {
    let node = RandomPunches::default();
    let (mut old, _pool, _rt) = puncher(&node, true).await;
    old.destroy();
    old.punch_for([1; 32]);
    assert!(old.reserve_random_place(false));
    let (mut new, _pool_new, _rt_new) = puncher(&node, true).await;
    new.destroy();
    new.punch_for([1; 32]);
    assert!(new.reserve_random_place(false));
    assert_eq!(running(&node), 1);
}

#[tokio::test(start_paused = true)]
async fn a_second_claim_of_the_same_punch_changes_nothing() {
    let node = RandomPunches::default();
    let (mut p, pool, rt) = puncher(&node, true).await;
    assert!(p.reserve_random_place(false));
    assert_eq!(running(&node), 1);

    p.release_random_place();
    p.punch_for([1; 32]);
    assert!(p.reserve_random_place(false) && p.reserve_random_place(false));
    assert_eq!(running(&node), 1);
    let cut = tokio::time::timeout(Duration::from_secs(1), p.punch(&pool, &rt)).await;
    assert!(cut.is_err(), "the punch did not stop itself");
}
