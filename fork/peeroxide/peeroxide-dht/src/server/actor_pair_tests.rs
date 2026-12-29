//! The relay pairs the client before or after the punching round, and the client then comes to
//! another socket of the punch.

use super::*;
use crate::hyperdht::Moved;
use crate::server::conn::{FollowStream, follow_frames};
use crate::socket_pool::UdxFrameSeen;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_age_counts_from_the_round() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        relayed_record(&mut st, &pool, FIREWALL_RANDOM).await;
        assert_eq!(st.relayed[&4].punch.probe_age(), None);
        assert_eq!(punching_round(&mut st, 4, FIREWALL_RANDOM).await, 0);
        let pause = Duration::from_millis(50);
        tokio::time::sleep(pause).await;
        let age = st.relayed[&4].punch.probe_age();
        assert!(age.is_some_and(|age| age >= pause), "{age:?}");
    })
    .await;
}

/// The record 4 of a relayed connection. A frame of the client came to `socket`, and the actor
/// got the notice. The result is what the switch got.
async fn news_of_a_frame(
    st: &mut State,
    pool: &SocketPool,
    socket: Option<&libudx::UdxSocket>,
) -> Option<Moved> {
    let (internal, mut notices) = mpsc::unbounded_channel();
    relayed_record(st, pool, FIREWALL_RANDOM).await;
    let (tell, mut news) = oneshot::channel();
    let record = st.relayed.get_mut(&4).expect("a record");
    record.moved = Some(tell);
    let follow = FollowStream::new(4, internal.clone());
    record.punch.follow(follow.clone());
    let addr = "203.0.113.5:6000".parse().expect("address");
    let notice = match socket {
        Some(socket) => {
            let (tx, frames) = mpsc::unbounded_channel();
            let socket = socket.clone();
            tx.send(UdxFrameSeen { socket, addr }).ok();
            follow_frames(follow, frames).await;
            notices.recv().await.expect("a notice")
        }
        None => Internal::Arrived { id: 4, addr },
    };
    on_internal(st, notice, &internal).await;
    news.try_recv().ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_on_another_socket_of_the_punch_is_news_for_the_switch() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let other = pool.acquire(&st.rt).await.expect("socket").socket.clone();
        let news = news_of_a_frame(&mut st, &pool, Some(&other)).await;
        let news = news.expect("the switch gets the socket");
        assert!(news.socket.ptr_eq(&other));
        assert_eq!(news.addr.to_string(), "203.0.113.5:6000");
        assert!(st.relayed.contains_key(&4), "the switch is not over yet");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_on_the_first_socket_is_no_news() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        assert!(news_of_a_frame(&mut st, &pool, None).await.is_none());
        let record = st.relayed.get(&4).expect("a record");
        assert!(record.moved.is_some(), "a later frame can still be news");
    })
    .await;
}
