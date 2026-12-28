//! Held ACK: which DATA packets wait for their ACK, how long, and what the peer sees on the wire.
use super::*;
use crate::native::stream::test_support::*;

const FULL: usize = 1100;

/// Feeds packets with given times to a stream without a socket; tells whether each one got its ACK at once.
struct Feed {
    inner: StreamInner,
    now: TokioInstant,
}

/// First number after the start of the flow in `Feed::in_flow`.
const N: u32 = FLOW_START;

impl Feed {
    fn new() -> Self {
        Self {
            inner: stream_inner(),
            now: TokioInstant::now(),
        }
    }

    /// A stream in a flow: packets 0..N got their own ACKs, packet N can be held.
    fn in_flow() -> Self {
        let mut feed = Self::new();
        for seq in 0..N {
            assert!(feed.data(seq), "packet {seq} starts the flow");
        }
        feed
    }

    fn wait(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
    }

    fn packet(&mut self, seq: u32, flags: u8) -> bool {
        let arrival = self.inner.note_arrival(seq, self.now);
        for event in self.inner.receive_data(seq, vec![1; FULL], flags) {
            if let StreamEvent::Data(data) = event {
                self.inner.release_read(data.len());
            }
        }
        self.inner.ack_data(&arrival, flags & FLAG_END != 0);
        !self.inner.ack_hold.held()
    }

    fn data(&mut self, seq: u32) -> bool {
        self.packet(seq, FLAG_DATA)
    }
}

#[test]
fn flow_gets_one_ack_for_two_packets() {
    let mut feed = Feed::in_flow();
    let acked: Vec<bool> = (N..N + 6).map(|seq| feed.data(seq)).collect();
    assert_eq!(acked, [false, true, false, true, false, true]);
}

#[test]
fn flow_lives_through_a_gap_in_time_below_the_hold() {
    let mut feed = Feed::in_flow();
    feed.wait(9);
    assert!(!feed.data(N));
}

#[test]
fn pause_starts_the_flow_again() {
    let mut feed = Feed::in_flow();
    feed.wait(10);
    for seq in N..2 * N {
        assert!(feed.data(seq), "packet {seq}");
    }
    assert!(!feed.data(2 * N));
}

#[test]
fn gap_is_acked_at_once_until_it_is_filled() {
    let mut feed = Feed::in_flow();
    assert!(feed.data(N + 1), "above the gap");
    assert!(feed.data(N + 2), "above the gap");
    assert!(feed.data(N), "fills the gap");
    assert!(!feed.data(N + 3), "in order again");
}

#[test]
fn part_of_a_gap_is_acked_at_once() {
    let mut feed = Feed::in_flow();
    assert!(feed.data(N + 2));
    assert!(feed.data(N), "packet N + 1 is still missing");
}

#[test]
fn gap_releases_the_held_ack() {
    let mut feed = Feed::in_flow();
    assert!(!feed.data(N));
    assert!(feed.data(N + 2));
}

#[test]
fn duplicate_is_acked_at_once() {
    let mut feed = Feed::in_flow();
    assert!(feed.data(0));
}

#[test]
fn end_is_acked_at_once() {
    let mut feed = Feed::in_flow();
    assert!(feed.packet(N, FLAG_END), "END alone");
    let mut feed = Feed::in_flow();
    assert!(feed.packet(N, FLAG_DATA | FLAG_END), "END with data");
}

#[test]
fn small_window_is_acked_at_once() {
    for (room, at_once) in [(MIN_HOLD_WINDOW - 1, true), (MIN_HOLD_WINDOW, false)] {
        let mut feed = Feed::in_flow();
        let window = feed.inner.recv_rwnd_max;
        feed.inner.unread = (window - room) as usize - FULL;
        feed.inner.last_sent_window.set(Some(room));
        let arrival = feed.inner.note_arrival(N, feed.now);
        feed.inner.receive_data(N, vec![1; FULL], FLAG_DATA);
        assert_eq!(feed.inner.advertised_window(), room);
        feed.inner.ack_data(&arrival, false);
        assert_eq!(!feed.inner.ack_hold.held(), at_once, "window {room}");
    }
}

#[test]
fn opened_window_is_acked_at_once() {
    let mut feed = Feed::in_flow();
    let max = feed.inner.recv_rwnd_max;
    feed.inner.last_sent_window.set(Some(max / 4));
    assert!(feed.data(N));
    assert!(!feed.data(N + 1), "the peer has the new window");
}

#[test]
fn opened_window_is_counted_from_the_node_budget() {
    let mut feed = Feed::in_flow();
    let limit = feed.inner.recv_rwnd_max / 5; // below one step of the maximum
    let budget = Arc::new(RecvBudget::new(u64::from(limit)));
    feed.inner.set_recv_budget(budget);
    feed.inner.last_sent_window.set(Some(limit / 4));
    assert!(feed.data(N));
}

#[test]
fn any_ack_clears_the_held_one() {
    let mut feed = Feed::in_flow();
    assert!(!feed.data(N));
    send_ack(&feed.inner);
    assert_eq!(feed.inner.ack_hold.due_in(feed.now), None);
    assert!(!feed.data(N + 1), "a new pair starts");
}

#[test]
fn timer_waits_for_the_rest_of_the_hold() {
    let mut feed = Feed::in_flow();
    assert!(!feed.data(N));
    let at = |ms| feed.now + Duration::from_millis(ms);
    assert_eq!(
        feed.inner.on_ack_timer(at(4)),
        Some(Duration::from_millis(6))
    );
    assert!(feed.inner.ack_hold.held());
    assert_eq!(feed.inner.on_ack_timer(at(10)), None);
    assert!(!feed.inner.ack_hold.held(), "the ACK went out");
}

#[test]
fn timer_without_a_held_ack_stops() {
    let feed = Feed::in_flow();
    assert_eq!(feed.inner.on_ack_timer(feed.now), None);
}

// ── On the wire: a stream on a real socket against a raw UDP peer ────────────

/// The `ack` field of the next packet within `ms`; `None` — silence.
async fn next_ack(rig: &Rig, ms: u64) -> Option<u32> {
    let mut buf = [0u8; 2048];
    let read = rig.r1.recv_from(&mut buf);
    let got = tokio::time::timeout(Duration::from_millis(ms), read).await;
    let (n, _) = got.ok()?.unwrap();
    Some(Header::decode(&buf[..n]).unwrap().ack)
}

async fn send_data(rig: &Rig, seq: u32) {
    let packet = peer_packet(FLAG_DATA, seq, 0, b"d");
    rig.r1.send_to(&packet, rig.addr1).await.unwrap();
}

/// The next packet is in a flow however late it comes: the last arrival is set into the future.
fn put_in_flow(rig: &Rig) {
    let mut inner = rig.stream.inner.lock().unwrap();
    inner.ack_hold.last_data = Some(TokioInstant::now() + Duration::from_secs(60));
    inner.ack_hold.flow_len = FLOW_START;
}

#[tokio::test]
async fn wire_timer_sends_the_held_ack_every_time() {
    let rig = connected_pair_two_sockets().await;
    for seq in 0..3 {
        put_in_flow(&rig);
        let sent = TokioInstant::now();
        send_data(&rig, seq).await;
        assert_eq!(next_ack(&rig, 1000).await, Some(seq + 1));
        assert!(sent.elapsed() >= ACK_HOLD, "the ACK was not held");
    }
}

#[tokio::test]
async fn wire_long_flow_gets_about_half_as_many_acks() {
    const PACKETS: u32 = 2000;
    let rig = connected_pair_two_sockets().await;
    let mut buf = [0u8; 2048];
    let mut acks = Vec::new();
    for seq in 0..PACKETS {
        put_in_flow(&rig);
        send_data(&rig, seq).await;
        tokio::task::yield_now().await;
        while let Ok((n, _)) = rig.r1.try_recv_from(&mut buf) {
            acks.push(Header::decode(&buf[..n]).unwrap().ack);
        }
    }
    while !acks.contains(&PACKETS) {
        acks.push(next_ack(&rig, 1000).await.expect("the last ACK"));
    }
    let acks = acks.len() as u32;
    // on a busy machine the timer sends some held ACKs before the second packet comes
    assert!((PACKETS / 2..PACKETS * 3 / 4).contains(&acks), "{acks}");
}

/// Packet 0 is received and its ACK is held; the packet did not pass through the loop, so no timer runs.
async fn held_without_timer() -> Rig {
    let rig = connected_pair_two_sockets().await;
    put_in_flow(&rig);
    let mut inner = rig.stream.inner.lock().unwrap();
    let arrival = inner.note_arrival(0, TokioInstant::now());
    inner.receive_data(0, b"d".to_vec(), FLAG_DATA);
    inner.ack_data(&arrival, false);
    assert!(inner.ack_hold.held());
    drop(inner);
    rig
}

/// Takes the stream out of the rig, so that the test can end it.
async fn take_stream(rig: &mut Rig) -> UdxStream {
    let spare = rig.runtime.create_stream(2).await.unwrap();
    std::mem::replace(&mut rig.stream, spare)
}

#[tokio::test]
async fn wire_dropped_stream_sends_the_held_ack() {
    let mut rig = held_without_timer().await;
    drop(take_stream(&mut rig).await);
    assert_eq!(next_ack(&rig, 1000).await, Some(1));
}

#[tokio::test]
async fn wire_ended_loop_sends_the_held_ack() {
    let rig = held_without_timer().await;
    let tx = rig.stream.inner.lock().unwrap().notify_tx.clone().unwrap();
    tx.send(StreamNotify::Shutdown).unwrap(); // nothing to send: the loop ends
    assert_eq!(next_ack(&rig, 1000).await, Some(1));
}

#[tokio::test]
async fn wire_route_change_sends_the_held_ack_by_the_old_route() {
    let rig = held_without_timer().await;
    let control = rig.stream.control();
    let changed = control.change_remote(&rig.s2, 200, rig.raddr2);
    assert!(changed.is_ok());
    assert_eq!(next_ack(&rig, 1000).await, Some(1));
    let mut buf = [0u8; 64];
    assert!(rig.r2.try_recv_from(&mut buf).is_err(), "the new route");
}

#[tokio::test]
async fn wire_destroyed_stream_sends_no_ack_after_destroy() {
    let mut rig = held_without_timer().await;
    take_stream(&mut rig).await.destroy().await.unwrap();
    let packet = recv_raw(&rig.r1).await.expect("DESTROY").0;
    assert!(Header::decode(&packet).unwrap().has_flag(FLAG_DESTROY));
    assert_eq!(next_ack(&rig, 100).await, None);
}

#[tokio::test]
async fn wire_aborted_stream_sends_no_ack_after_destroy() {
    let rig = held_without_timer().await;
    rig.stream.inner.lock().unwrap().request_abort();
    let packet = recv_raw(&rig.r1).await.expect("DESTROY").0;
    assert!(Header::decode(&packet).unwrap().has_flag(FLAG_DESTROY));
    assert_eq!(next_ack(&rig, 100).await, None);
}

#[tokio::test]
async fn wire_stream_reset_by_the_peer_sends_no_held_ack() {
    let rig = held_without_timer().await;
    let destroy = peer_packet(FLAG_DESTROY, 1, 0, b"");
    rig.r1.send_to(&destroy, rig.addr1).await.unwrap();
    assert_eq!(next_ack(&rig, 200).await, None);
    assert!(!rig.stream.inner.lock().unwrap().connected);
}

#[tokio::test]
async fn wire_closed_reader_answers_new_data_with_destroy_only() {
    let rig = held_without_timer().await;
    rig.stream.inner.lock().unwrap().read_closed = true;
    send_data(&rig, 1).await;
    let packet = recv_raw(&rig.r1).await.expect("DESTROY").0;
    assert!(Header::decode(&packet).unwrap().has_flag(FLAG_DESTROY));
    assert_eq!(next_ack(&rig, 100).await, None);
}
