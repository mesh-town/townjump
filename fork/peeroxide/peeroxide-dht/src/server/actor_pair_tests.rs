//! The relay pairs the client before or after the punching round.

use super::*;

/// The relay paired the client of the handshake `id`. The time that its puzzle still has.
async fn time_after_the_pair(st: &mut State, id: u64) -> Duration {
    let paired = RelayPaired {
        relay_addr: "127.0.0.1:9".parse().expect("address"),
        socket: st.rt.create_socket().await.expect("socket"),
        remote_id: 1,
        session: RelaySession::probe().0,
    };
    let notice = Internal::RelayPaired {
        id,
        paired: Ok(paired),
    };
    let (internal, _notices) = mpsc::unbounded_channel();
    on_internal(st, notice, &internal).await;
    let deadline = st.relayed.get(&id).expect("a record").deadline;
    deadline.saturating_duration_since(Instant::now())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pair_does_not_shorten_a_running_punch() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (id, error) = call_with_a_relay(&mut st, &pool, b"slot").await;
        assert_eq!(error, 0);
        let left = time_after_the_pair(&mut st, id).await;
        assert!(left > Duration::from_secs(25), "{left:?}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pair_before_the_punch_gives_the_client_ten_seconds() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        st.dht.dht().set_on_beat(true);
        let (id, error) = call_with_a_relay(&mut st, &pool, b"slot").await;
        assert_eq!(error, ERROR_TRY_LATER);
        let left = time_after_the_pair(&mut st, id).await;
        assert!(left <= Duration::from_secs(10), "{left:?}");
    })
    .await;
}
