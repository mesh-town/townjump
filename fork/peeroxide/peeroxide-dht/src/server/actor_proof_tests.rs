//! A punch that runs out of time removes an older proof of a direct path.

use super::*;

/// The actor holds the record 4 of a relayed connection. Its puzzle started after a proof.
async fn punch_after_a_proof(st: &mut State, pool: &SocketPool) {
    relayed_record(st, pool, FIREWALL_RANDOM).await;
    prove(st);
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(punching_round(st, 4, FIREWALL_RANDOM).await, 0);
}

/// A direct path to `CLIENT` is seen now.
fn prove(st: &State) {
    st.relayed[&4].punch.path_is_direct();
}

/// The time of the record `id` runs out and the actor ticks.
fn run_out(st: &mut State, id: u64) {
    st.relayed.get_mut(&id).expect("a record").deadline = Instant::now();
    on_tick(st);
    assert!(!st.relayed.contains_key(&id));
}

fn proven(st: &State) -> bool {
    st.dht.random_punches.has_direct_path(&CLIENT)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_punch_ends_the_proof() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        punch_after_a_proof(&mut st, &pool).await;
        assert!(proven(&st));
        run_out(&mut st, 4);
        assert!(!proven(&st));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slot_that_runs_out_ends_the_proof() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let other = client_punch(&st, &pool, FIREWALL_RANDOM).await;
        other.path_is_direct();
        tokio::time::sleep(Duration::from_millis(10)).await;
        let (id, error) = call_with_a_relay(&mut st, &pool, b"slot").await;
        assert_eq!(error, 0);
        assert!(proven(&st));
        st.table.extend(id, Instant::now());
        on_tick(&mut st);
        assert!(!proven(&st));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_punch_keeps_a_newer_proof() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        punch_after_a_proof(&mut st, &pool).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        prove(&st);
        run_out(&mut st, 4);
        assert!(proven(&st));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_punch_keeps_the_proof() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        punch_after_a_proof(&mut st, &pool).await;
        relay_done(&mut st, false).await;
        on_tick(&mut st);
        assert!(proven(&st));
    })
    .await;
}
