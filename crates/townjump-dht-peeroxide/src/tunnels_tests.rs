// Tests of `Tunnels`: the registry of issued tunnels — `close_all` tears them all down (like JS `rawStreams.clear()`), dropping a stream
// frees its entry, after an abort a new one opens. UDX pairs on 127.0.0.1 (pair_support_tests.rs), no DHT or JS.
use super::*;
use libudx::UdxRuntime;
use std::io::ErrorKind;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use townjump_dht::DhtConnection;
use townjump_testkit::conformance::wait::{STREAM_WAIT, within};

// One helper file is included in three test files: a separate copy in each would be pointless.
#[allow(clippy::duplicate_mod)]
#[path = "pair_support_tests.rs"]
mod pair;

/// How long after `close_all` we wait for a waiter to wake: it must wake by itself, without outside polling.
const WAKE_WAIT: Duration = Duration::from_secs(2);

mod register {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keeps_the_public_key_of_the_peer() {
        let tunnels = Tunnels::default();
        let ends = tunnel(&tunnels).await;
        assert_eq!(ends.local.remote_public_key, pair::KEY_B);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn counts_every_tunnel_as_open() {
        let tunnels = Tunnels::default();
        assert_eq!(tunnels.open(), 0, "empty registry");
        let _first = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 1);
        let _second = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gives_a_working_tunnel_both_ways() {
        let tunnels = Tunnels::default();
        let mut ends = tunnel(&tunnels).await;
        let (local, remote) = (&mut ends.local.stream, &mut ends.remote.stream);
        assert_eq!(pair::carry(local, remote, b"ping").await, b"ping");
        assert_eq!(pair::carry(remote, local, b"pong").await, b"pong");
    }
}

mod close_all {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn empties_the_registry() {
        let tunnels = Tunnels::default();
        let _first = tunnel(&tunnels).await;
        let _second = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 2);
        tunnels.close_all();
        assert_eq!(tunnels.open(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gives_every_peer_an_error_not_a_clean_eof() {
        let tunnels = Tunnels::default();
        let mut first = tunnel(&tunnels).await;
        let mut second = tunnel(&tunnels).await;
        tunnels.close_all();
        for (name, ends) in [("first", &mut first), ("second", &mut second)] {
            let what = format!("remote peer: {name} tunnel after close_all");
            let read = pair::read_to_end_within(&mut ends.remote.stream, &what).await;
            assert!(read.is_err(), "{what}: an abort must not look like EOF");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aborts_the_local_streams_with_connection_aborted() {
        let tunnels = Tunnels::default();
        let mut first = tunnel(&tunnels).await;
        let mut second = tunnel(&tunnels).await;
        tunnels.close_all();
        for ends in [&mut first, &mut second] {
            let read = within(STREAM_WAIT, "read", ends.local.stream.read(&mut [0u8; 8])).await;
            let write = within(STREAM_WAIT, "write", ends.local.stream.write(b"late")).await;
            let kinds = (read.map_err(|e| e.kind()), write.map_err(|e| e.kind()));
            assert_eq!(
                kinds,
                (
                    Err(ErrorKind::ConnectionAborted),
                    Err(ErrorKind::ConnectionAborted)
                )
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wakes_a_reader_of_a_split_stream_parked_in_a_task() {
        let tunnels = Tunnels::default();
        let ends = tunnel(&tunnels).await;
        let (reader, _writer) = tokio::io::split(ends.local.stream);
        let (parked_tx, parked_rx) = oneshot::channel();
        let task = tokio::spawn(pair::read_until_parked(reader, parked_tx));
        within(STREAM_WAIT, "reader parked in pending", parked_rx)
            .await
            .expect("reader finished without parking in pending");
        tunnels.close_all();
        let read = within(WAKE_WAIT, "reader after close_all", task).await;
        let error = read.expect("reader task").expect_err("error");
        assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn on_an_empty_registry_is_harmless() {
        let tunnels = Tunnels::default();
        tunnels.close_all();
        tunnels.close_all();
        assert_eq!(tunnels.open(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn twice_in_a_row_is_harmless() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        tunnels.close_all();
        tunnels.close_all();
        assert_eq!(tunnels.open(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn skips_the_tunnels_already_dropped() {
        let tunnels = Tunnels::default();
        drop(tunnel(&tunnels).await);
        let mut alive = tunnel(&tunnels).await;
        tunnels.close_all();
        let read = within(STREAM_WAIT, "read", alive.local.stream.read(&mut [0u8; 8])).await;
        assert_eq!(
            read.map_err(|e| e.kind()),
            Err(ErrorKind::ConnectionAborted)
        );
    }
}

mod a_dropped_stream {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn is_no_longer_open() {
        let tunnels = Tunnels::default();
        let ends = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 1);
        drop(ends.local);
        assert_eq!(tunnels.open(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn is_forgotten_by_the_next_register() {
        let tunnels = Tunnels::default();
        drop(tunnel(&tunnels).await);
        assert_eq!(tunnels.open(), 0);
        let _next = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 1);
        assert_eq!(
            registry_len(&tunnels),
            1,
            "dead entry stayed in the registry"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gives_the_peer_an_error_not_a_clean_eof() {
        let tunnels = Tunnels::default();
        let mut ends = tunnel(&tunnels).await;
        drop(ends.local);
        let read = pair::read_to_end_within(&mut ends.remote.stream, "peer after drop").await;
        assert!(
            read.is_err(),
            "drop before shutdown (DESTROY) must not look like EOF"
        );
    }
}

mod after_close_all {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_tunnel_carries_bytes_both_ways() {
        let tunnels = Tunnels::default();
        let _old = tunnel(&tunnels).await;
        tunnels.close_all();
        let mut fresh = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 1, "the new tunnel is not in the registry");
        let (local, remote) = (&mut fresh.local.stream, &mut fresh.remote.stream);
        assert_eq!(pair::carry(local, remote, b"again").await, b"again");
        assert_eq!(pair::carry(remote, local, b"back").await, b"back");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_next_close_all_breaks_only_the_new_tunnel_still_open() {
        let tunnels = Tunnels::default();
        let _old = tunnel(&tunnels).await;
        tunnels.close_all();
        let _fresh = tunnel(&tunnels).await;
        assert_eq!(tunnels.open(), 1);
        tunnels.close_all();
        assert_eq!(tunnels.open(), 0);
    }
}

/// A tunnel from the registry (`local`) and the remote peer on the other side of the pair (`remote`, no registry); `_rt` keeps UDX alive.
struct Tunnel {
    local: DhtConnection,
    remote: DhtConnection,
    _rt: [UdxRuntime; 2],
}

/// A new connection pair: side A is recorded in the registry, side B is just a stream.
async fn tunnel(tunnels: &Tunnels) -> Tunnel {
    let (a, b, rt) = pair::pair_within().await;
    Tunnel {
        local: tunnels.register(a),
        remote: crate::stream::wrap_connection(b),
        _rt: rt,
    }
}

/// How many entries are in the registry, live and dead.
fn registry_len(tunnels: &Tunnels) -> usize {
    tunnels.lock().slots.len()
}

mod silence_limit {
    use super::*;

    const LIMIT: Option<Duration> = Some(Duration::from_secs(75));

    fn limits(tunnels: &Tunnels) -> Vec<Option<Duration>> {
        let live = tunnels.live();
        live.iter()
            .filter_map(|slot| slot.silence_limit())
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reaches_every_tunnel_of_the_peer() {
        let tunnels = Tunnels::default();
        let _first = tunnel(&tunnels).await;
        let _second = tunnel(&tunnels).await;
        tunnels.set_silence_limit(pair::KEY_B, LIMIT);
        assert_eq!(limits(&tunnels), [LIMIT, LIMIT]);
        assert_eq!(tunnels.silence_limit(pair::KEY_B), LIMIT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaves_another_peer_alone() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        tunnels.set_silence_limit(pair::KEY_A, LIMIT);
        assert_eq!(limits(&tunnels), [None]);
        assert_eq!(tunnels.silence_limit(pair::KEY_B), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn is_given_to_a_new_tunnel() {
        let tunnels = Tunnels::default();
        tunnels.set_silence_limit(pair::KEY_B, LIMIT);
        let _ends = tunnel(&tunnels).await;
        assert_eq!(limits(&tunnels), [LIMIT]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn none_forgets_the_peer() {
        let tunnels = Tunnels::default();
        let _first = tunnel(&tunnels).await;
        tunnels.set_silence_limit(pair::KEY_B, LIMIT);
        tunnels.set_silence_limit(pair::KEY_B, None);
        let _second = tunnel(&tunnels).await;
        assert_eq!(limits(&tunnels), [None, None]);
        assert_eq!(tunnels.silence_limit(pair::KEY_B), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn skips_an_aborted_tunnel() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        let slot = tunnels.live().remove(0);
        slot.kill();
        tunnels.set_silence_limit(pair::KEY_B, LIMIT);
        assert_eq!(slot.silence_limit(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn survives_close_all() {
        let tunnels = Tunnels::default();
        tunnels.set_silence_limit(pair::KEY_B, LIMIT);
        let _old = tunnel(&tunnels).await;
        tunnels.close_all();
        assert_eq!(tunnels.silence_limit(pair::KEY_B), LIMIT);
        let _fresh = tunnel(&tunnels).await;
        assert_eq!(limits(&tunnels), [LIMIT]);
    }
}

mod keepalive_period {
    use super::*;

    /// Time left to the next keepalive of each live tunnel in whole seconds, rounded up; `None` — off.
    fn left(tunnels: &Tunnels) -> Vec<Option<u64>> {
        let live = tunnels.live();
        let round_up = |left: Duration| left.as_millis().div_ceil(1000) as u64;
        live.iter()
            .filter_map(|slot| slot.keep_alive_in())
            .map(|left| left.map(round_up))
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follows_the_beat_mode_in_live_and_new_tunnels() {
        let tunnels = Tunnels::default();
        let _first = tunnel(&tunnels).await;
        assert_eq!(left(&tunnels), [Some(5)]);
        tunnels.set_on_beat(true);
        let _second = tunnel(&tunnels).await;
        assert_eq!(left(&tunnels), [Some(25), Some(25)]);
        tunnels.set_on_beat(false);
        let _third = tunnel(&tunnels).await;
        assert_eq!(left(&tunnels), [Some(5), Some(5), Some(5)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_quiet_peer_has_the_long_period_and_others_do_not() {
        let tunnels = Tunnels::default();
        let _first = tunnel(&tunnels).await;
        tunnels.set_quiet(pair::KEY_A, true);
        assert_eq!(left(&tunnels), [Some(5)]);
        tunnels.set_quiet(pair::KEY_B, true);
        let _second = tunnel(&tunnels).await;
        assert_eq!(left(&tunnels), [Some(25), Some(25)]);
        tunnels.set_quiet(pair::KEY_B, false);
        assert_eq!(left(&tunnels), [Some(5), Some(5)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_beat_has_priority_over_a_quiet_peer() {
        let tunnels = Tunnels::default();
        let mut ends = tunnel(&tunnels).await;
        tunnels.set_quiet(pair::KEY_B, true);
        tunnels.set_on_beat(true);
        assert_eq!(left(&tunnels), [Some(25)]);
        tunnels.set_quiet(pair::KEY_B, false);
        tunnels.set_quiet(pair::KEY_B, true);
        assert_eq!(left(&tunnels), [Some(25)]);
        assert!(!packets_move_the_period(&tunnels, &mut ends).await);
        tunnels.set_on_beat(false);
        assert!(packets_move_the_period(&tunnels, &mut ends).await);
    }

    /// Whether a packet from the peer starts the 25 s again.
    async fn packets_move_the_period(tunnels: &Tunnels, ends: &mut Tunnel) -> bool {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(left(tunnels), [Some(24)]);
        let (local, remote) = (&mut ends.local.stream, &mut ends.remote.stream);
        assert_eq!(pair::carry(remote, local, b"beat").await, b"beat");
        left(tunnels) == [Some(25)]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_same_mode_again_does_not_start_the_period_again() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        tokio::time::sleep(Duration::from_millis(1100)).await;
        tunnels.set_on_beat(false);
        tunnels.set_quiet(pair::KEY_B, false);
        assert_eq!(left(&tunnels), [Some(4)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_beat_brings_the_keepalive_forward_only_on_the_beat() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        tunnels.beat();
        assert_eq!(left(&tunnels), [Some(5)]);
        tunnels.set_on_beat(true);
        tunnels.beat();
        assert_eq!(left(&tunnels), [Some(1)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_write_just_before_the_beat_makes_the_keepalive_needless() {
        let tunnels = Tunnels::default();
        let mut ends = tunnel(&tunnels).await;
        tunnels.set_on_beat(true);
        let (local, remote) = (&mut ends.local.stream, &mut ends.remote.stream);
        assert_eq!(pair::carry(local, remote, b"ping").await, b"ping");
        tunnels.beat();
        assert_eq!(left(&tunnels), [Some(25)]);
    }

    /// The reader is parked before the change, so the change itself must wake it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parked_reader_sends_the_keepalive_of_the_beat() {
        let tunnels = Tunnels::default();
        let ends = tunnel(&tunnels).await;
        let (reader, _writer) = tokio::io::split(ends.local.stream);
        let (parked_tx, parked_rx) = oneshot::channel();
        let _task = tokio::spawn(pair::read_until_parked(reader, parked_tx));
        within(STREAM_WAIT, "reader parked in pending", parked_rx)
            .await
            .expect("reader finished without parking in pending");
        tunnels.set_on_beat(true);
        tunnels.beat();
        tokio::time::sleep(BEAT_GRACE * 2).await;
        // The keepalive went out: the timer counts the whole period again.
        assert_eq!(left(&tunnels), [Some(25)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_aborted_tunnel_is_skipped() {
        let tunnels = Tunnels::default();
        let _ends = tunnel(&tunnels).await;
        let slot = tunnels.live().remove(0);
        slot.kill();
        tunnels.set_on_beat(true);
        tunnels.beat();
        tunnels.set_quiet(pair::KEY_B, true);
        assert_eq!(slot.keep_alive_in(), None);
    }
}
