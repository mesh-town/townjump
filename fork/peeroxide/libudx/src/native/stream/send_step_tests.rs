//! Sender step tests: choice of pacing re-arm, notification coalescing, a step on a live socket.
use super::*;
use crate::native::stream::test_support::stream_inner;
use std::net::UdpSocket as StdUdp;
use tokio::sync::mpsc::error::TryRecvError;

// ── setup and helpers ────────────────────────────────────────────────────────

/// A stream with `remote_id = 7` and a real socket, the destination is `peer`.
fn wired(peer: SocketAddr) -> StreamInner {
    let own = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    own.set_nonblocking(true).unwrap();
    let mut inner = stream_inner();
    inner.remote_id = 7;
    inner.remote_addr = Some(peer);
    inner.udp = Some(Arc::new(UdpSocket::from_std(own).unwrap()));
    inner
}

/// Queues `n` DATA with numbers `0..n`.
fn queue_n(inner: &mut StreamInner, n: u32, addr: SocketAddr) {
    let packets = (0..n)
        .map(|s| (s, build_data_packet(inner.remote_id, s, 0, b"q")))
        .collect();
    inner.queue_for_send(packets, addr);
}

fn shared(inner: StreamInner) -> Arc<Mutex<StreamInner>> {
    Arc::new(Mutex::new(inner))
}

fn peer_socket() -> (StdUdp, SocketAddr) {
    let peer = StdUdp::bind("127.0.0.1:0").unwrap();
    peer.set_nonblocking(true).unwrap();
    let addr = peer.local_addr().unwrap();
    (peer, addr)
}

// ── after_step ───────────────────────────────────────────────────────────────

#[test]
fn after_step_rearms_exactly_by_pacing_delay() {
    // given: rows (delay, has_more, in_flight, shutting_down) -> expectation
    let d = Duration::from_micros(300);
    let far = ControlFlow::Continue(FAR_FUTURE);
    let rows = [
        ((Some(d), true, false, false), ControlFlow::Continue(d)),
        ((None, true, false, false), far),
        ((None, false, false, true), ControlFlow::Break(())),
        ((Some(d), true, false, true), ControlFlow::Continue(d)),
        ((None, false, false, false), far),
    ];
    for ((delay, more, flight, down), want) in rows {
        // when, then
        assert_eq!(
            after_step(delay, more, flight, down),
            want,
            "{delay:?} {more} {flight} {down}"
        );
    }
}

#[test]
fn after_step_keeps_running_while_end_is_unacked() {
    // given: shutting down, queue empty, sent packets (our END) not acked
    // when, then
    assert_eq!(
        after_step(None, false, true, true),
        ControlFlow::Continue(FAR_FUTURE)
    );
}

#[test]
fn after_step_breaks_when_shutdown_and_everything_acked() {
    assert_eq!(after_step(None, false, false, true), ControlFlow::Break(()));
}

// ── drain_notifies ───────────────────────────────────────────────────────────

#[test]
fn drain_sees_shutdown_behind_data_queued_and_empties_channel() {
    // given: [Shutdown, DataQueued] in the channel
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send(StreamNotify::Shutdown).unwrap();
    tx.send(StreamNotify::DataQueued).unwrap();
    // when
    let shutdown = drain_notifies(StreamNotify::DataQueued, &mut rx);
    // then
    assert!(shutdown);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn drain_of_empty_channel_reports_no_shutdown() {
    // given: an empty channel
    let (_tx, mut rx) = mpsc::unbounded_channel();
    // when, then
    assert!(!drain_notifies(StreamNotify::DataQueued, &mut rx));
}

// ── send_step ────────────────────────────────────────────────────────────────

#[tokio::test(start_paused = true)]
async fn first_send_from_idle_arms_rto() {
    // given: one packet in the queue
    let (peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 1, addr);
    let rto = single_rto(inner.rto);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    // when
    let flow = send_step(&inner, &mut timers, false).await;
    // then
    assert!(flow.is_continue());
    assert_eq!(timers.rto.deadline(), TokioInstant::now() + rto);
    let mut buf = [0u8; 2048];
    let arrived = (0..200).any(|_| {
        peer.recv_from(&mut buf).is_ok() || {
            std::thread::sleep(Duration::from_millis(1));
            false
        }
    });
    assert!(arrived, "packet at the peer");
}

#[tokio::test(start_paused = true)]
async fn zero_window_in_idle_starts_zwp_and_holds_data() {
    // given: peer window 0, one packet in the queue
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    inner.send_rwnd = 0;
    queue_n(&mut inner, 1, addr);
    let rto = single_rto(inner.rto);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    // when
    let _ = send_step(&inner, &mut timers, false).await;
    // then
    let guard = inner.lock().unwrap();
    assert!(guard.zwp_active);
    assert!(guard.outgoing.is_empty());
    assert_eq!(guard.send_queue.len(), 1);
    let now = TokioInstant::now();
    assert_eq!(timers.zwp.deadline(), now + rto);
    assert_eq!(timers.pacing.deadline(), now + FAR_FUTURE);
}

#[tokio::test(start_paused = true)]
async fn shutdown_with_empty_queue_breaks() {
    // given: the queue is empty
    let (_peer, addr) = peer_socket();
    let inner = shared(wired(addr));
    let mut timers = LoopTimers::new();
    // when, then
    assert!(send_step(&inner, &mut timers, true).await.is_break());
}

#[tokio::test(start_paused = true)]
async fn shutdown_with_queue_left_continues() {
    // given: the window is closed by cwnd (11 packets at cwnd 10), shutdown in progress
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 11, addr);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    // when
    let flow = send_step(&inner, &mut timers, true).await;
    // then
    assert!(flow.is_continue());
    assert_eq!(inner.lock().unwrap().send_queue.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn window_closed_by_cwnd_leaves_pacing_idle() {
    // given: 11 packets at cwnd 10
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 11, addr);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    // when
    let flow = send_step(&inner, &mut timers, false).await;
    // then: an ACK will open the window, no timer needed
    assert!(flow.is_continue());
    let guard = inner.lock().unwrap();
    assert_eq!(guard.outgoing.len(), 10);
    assert_eq!(guard.send_queue.len(), 1);
    assert_eq!(timers.pacing.deadline(), TokioInstant::now() + FAR_FUTURE);
}

#[tokio::test(start_paused = true)]
async fn rate_raise_rearms_pacing_timer() {
    // given: a stream in debt at 1 byte/ms; the step stops on pacing and arms the timer far ahead
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 2, addr);
    let pacing = &mut inner.congestion.pacing;
    pacing.set_debt_mode(true);
    pacing.set_rate(1);
    pacing.try_consume(30_000, std::time::Instant::now());
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    let _ = send_step(&inner, &mut timers, false).await;
    let slow = timers.pacing.deadline();
    assert!(slow > TokioInstant::now() + Duration::from_millis(500));
    assert!(slow < TokioInstant::now() + Duration::from_secs(10));
    // when: the rate grows while the stream waits for the debt, and the next step runs
    inner.lock().unwrap().congestion.pacing.set_rate(10_000);
    let _ = send_step(&inner, &mut timers, false).await;
    // then: the timer moved to an earlier time, the old debt wait is cut short
    assert!(
        timers.pacing.deadline() < slow,
        "deadline {:?} was not moved before {slow:?}",
        timers.pacing.deadline()
    );
}

// ── notify_step ──────────────────────────────────────────────────────────────

#[tokio::test(start_paused = true)]
async fn notify_from_idle_sends_at_once() {
    // given: nothing in flight, one packet in the queue
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 1, addr);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    // when
    let flow = notify_step(&inner, &mut timers, false).await;
    // then: the packet went out at once, without a timer
    assert!(flow.is_continue());
    assert_eq!(inner.lock().unwrap().outgoing.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn notify_in_flight_defers_to_pacing_timer() {
    // given: two packets in flight, a third waits in the queue
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 2, addr);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    let _ = send_step(&inner, &mut timers, false).await;
    let third = vec![(2, build_data_packet(7, 2, 0, b"q"))];
    inner.lock().unwrap().queue_for_send(third, addr);
    // when
    let flow = notify_step(&inner, &mut timers, false).await;
    // then: the packet did not go out, the pacing timer is armed for "now"
    assert!(flow.is_continue());
    let guard = inner.lock().unwrap();
    assert_eq!(guard.outgoing.len(), 2);
    assert_eq!(guard.send_queue.len(), 1);
    assert_eq!(timers.pacing.deadline(), TokioInstant::now());
}

#[tokio::test(start_paused = true)]
async fn notify_on_shutdown_in_flight_sends_queue_and_waits_for_acks() {
    // given: two packets in flight, a third in the queue, shutdown in progress
    let (_peer, addr) = peer_socket();
    let mut inner = wired(addr);
    queue_n(&mut inner, 2, addr);
    let inner = shared(inner);
    let mut timers = LoopTimers::new();
    let _ = send_step(&inner, &mut timers, false).await;
    let third = vec![(2, build_data_packet(7, 2, 0, b"q"))];
    inner.lock().unwrap().queue_for_send(third, addr);
    // when
    let flow = notify_step(&inner, &mut timers, true).await;
    // then: the step ran at once, the whole queue went out, the loop stays until the ACKs (the old test expected a break)
    assert!(flow.is_continue());
    assert_eq!(inner.lock().unwrap().send_queue.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn kick_by_timer_arms_pacing_for_now() {
    // given: fresh timers, pacing far in the future
    let mut timers = LoopTimers::new();
    // when
    kick_by_timer(&mut timers);
    // then
    assert_eq!(timers.pacing.deadline(), TokioInstant::now());
}

// ── choice of kick kind after an ACK ────────────────────────────────────────

#[test]
fn ack_kick_none_without_kick() {
    assert_eq!(ack_kick(false, false), AckKick::None);
    assert_eq!(ack_kick(false, true), AckKick::None);
}

#[test]
fn ack_kick_timer_without_ackstep() {
    assert_eq!(ack_kick(true, false), AckKick::Timer);
}

#[test]
fn ack_kick_inline_with_ackstep() {
    assert_eq!(ack_kick(true, true), AckKick::Inline);
}
