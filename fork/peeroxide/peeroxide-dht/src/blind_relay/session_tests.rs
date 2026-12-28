//! Tests for blind-relay sessions: end-to-end pairing, teardown and idle timeout.
// JS: blind-relay/index.js

use super::test_support::{mem_pair, noop_outbound};
use super::*;
use crate::protomux::Mux;
use tokio::sync::mpsc;

// ── BlindRelaySession end-to-end (two real BlindRelayClients vs two
//    BlindRelaySessions sharing one BlindRelayServer) ─────────────────

#[tokio::test]
async fn session_end_to_end_pair_match() {
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let (matched_tx, mut matched_rx) = mpsc::unbounded_channel::<MatchedPairing>();

    // Client A <-> relay-side session A, over one in-memory pipe.
    let (client_a_stream, session_a_stream) = mem_pair();
    let (mux_client_a, run_client_a) = Mux::new(client_a_stream);
    let (mux_session_a, run_session_a) = Mux::new(session_a_stream);
    tokio::spawn(run_client_a);
    tokio::spawn(run_session_a);

    // Client B <-> relay-side session B, over a second in-memory pipe.
    let (client_b_stream, session_b_stream) = mem_pair();
    let (mux_client_b, run_client_b) = Mux::new(client_b_stream);
    let (mux_session_b, run_session_b) = Mux::new(session_b_stream);
    tokio::spawn(run_client_b);
    tokio::spawn(run_session_b);

    let channel_a = mux_session_a
        .create_channel(PROTOCOL_NAME, None, None)
        .await
        .unwrap();
    let channel_b = mux_session_b
        .create_channel(PROTOCOL_NAME, None, None)
        .await
        .unwrap();

    let mut session_a = BlindRelaySession::new(server.clone(), channel_a).unwrap();
    let mut session_b = BlindRelaySession::new(server.clone(), channel_b).unwrap();

    let matched_tx_a = matched_tx.clone();
    let session_a_task = tokio::spawn(async move {
        session_a.run(&matched_tx_a).await;
    });
    let session_b_task = tokio::spawn(async move {
        session_b.run(&matched_tx).await;
    });

    let token = [0x77; 32];

    let mut client_a = BlindRelayClient::open(&mux_client_a, None).await.unwrap();
    let mut client_b = BlindRelayClient::open(&mux_client_b, None).await.unwrap();
    client_a.wait_opened().await.unwrap();
    client_b.wait_opened().await.unwrap();

    // Stand in for `relay_service`: once the match arrives, create the
    // (fake, in this test) data-plane streams and reply to both sides
    // with the newly-assigned local stream ids.
    let wiring_task = tokio::spawn(async move {
        let matched = matched_rx.recv().await.unwrap();
        assert_eq!(matched.token, token);

        matched
            .first
            .outbound_tx
            .send(SessionOutbound::PairMatched {
                token,
                is_initiator: matched.first.is_initiator,
                local_stream_id: 9001,
            })
            .unwrap();
        matched
            .second
            .outbound_tx
            .send(SessionOutbound::PairMatched {
                token,
                is_initiator: matched.second.is_initiator,
                local_stream_id: 9002,
            })
            .unwrap();

        matched
    });

    let (resp_a, resp_b) = tokio::join!(
        client_a.pair(true, &token, 111),
        client_b.pair(false, &token, 222),
    );
    let resp_a = resp_a.unwrap();
    let resp_b = resp_b.unwrap();
    let matched = wiring_task.await.unwrap();

    // Each client's reported remote_id is the relay-assigned local
    // stream id sent for its own session (9001 for whichever session
    // was A, 9002 for whichever was B) — assert both distinct ids were
    // actually delivered to the two clients (order depends on which
    // pair message the relay processed first).
    let ids = [resp_a.remote_id, resp_b.remote_id];
    assert!(ids.contains(&9001) && ids.contains(&9002));
    let _ = matched;

    client_a.close();
    client_b.close();
    session_a_task.abort();
    session_b_task.abort();
}

#[test]
fn session_new_respects_max_sessions() {
    let config = BlindRelayServerConfig {
        max_sessions: 0,
        ..BlindRelayServerConfig::default()
    };
    let server = BlindRelayServer::new(config);

    // We don't need a real channel to exercise the capacity check —
    // try_accept_session is what BlindRelaySession::new consults first.
    assert!(server.try_accept_session().is_none());
}

// ── Stream teardown on unpair-of-active / session-close ───────────────
// (Node precedent: blind-relay's `_onunpair` destroys an already-
// matched stream found in `this._streams`; `_onclose` destroys every
// stream in that map when the session's channel closes.)

/// Match `token` between two sessions and return the pair, as `relay_service` gets it.
fn matched(server: &BlindRelayServer, ids: [u64; 2], token: [u8; 32]) -> MatchedPairing {
    server.try_pair(ids[0], true, token, 1, 0, noop_outbound());
    match server.try_pair(ids[1], false, token, 2, 0, noop_outbound()) {
        PairOutcome::Matched(pair) => pair,
        other => panic!("expected Matched, got {other:?}"),
    }
}

fn sessions<const N: usize>(server: &BlindRelayServer) -> [u64; N] {
    [(); N].map(|()| server.try_accept_session().unwrap())
}

#[test]
fn unpair_right_after_the_match_signals_teardown() {
    // given: a matched pair whose streams the caller has not opened yet
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let token = [0x88; 32];
    let mut pair = matched(&server, [1, 2], token);
    assert_eq!(server.stats().pairings_active, 1);

    // when: one side cancels it
    assert_eq!(server.unpair(1, token), UnpairOutcome::Destroyed);

    // then: the signal waits for the caller, and nothing is left of the pair
    assert!(pair.teardown_rx.try_recv().is_ok(), "no teardown signal");
    assert_eq!(server.stats().pairings_active, 0);
    assert_eq!(server.unpair(2, token), UnpairOutcome::NotFound);
}

#[test]
fn a_session_cannot_end_a_pair_of_others() {
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let token = [0x89; 32];
    let mut pair = matched(&server, [1, 2], token);

    assert_eq!(server.unpair(3, token), UnpairOutcome::NotFound);

    assert!(pair.teardown_rx.try_recv().is_err());
    assert_eq!(server.stats().pairings_active, 1);
    assert_eq!(server.unpair(2, token), UnpairOutcome::Destroyed);
}

#[test]
fn the_token_of_an_active_pair_is_refused_until_the_pair_ends() {
    // given: an active pair
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let token = [0x8a; 32];
    let mut pair = matched(&server, [1, 2], token);

    // when: both sides of the token come again from other sessions
    for (id, is_initiator) in [(3, true), (4, false)] {
        assert!(matches!(
            server.try_pair(id, is_initiator, token, id, 0, noop_outbound()),
            PairOutcome::AlreadyPairing
        ));
    }

    // then: the first pair is untouched, and its token is free after its end
    assert!(pair.teardown_rx.try_recv().is_err());
    let stats = server.stats();
    assert_eq!((stats.pairings_active, stats.pairings_pending), (1, 0));
    server.unpair(1, token);
    let _again = matched(&server, [3, 4], token);
    assert_eq!(server.stats().pairings_active, 1);
}

#[test]
fn a_dropped_pair_leaves_the_table_but_a_newer_one_stays() {
    // given: a pair that ended, and a newer one with the same token
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let token = [0x8b; 32];
    let old = matched(&server, [1, 2], token);
    server.unpair(1, token);
    let new = matched(&server, [3, 4], token);

    // when / then: the end of the old one does not touch the newer one
    drop(old);
    server.forget_dropped_pair(token);
    assert_eq!(server.stats().pairings_active, 1);

    // when / then: a dropped pair leaves the table
    drop(new);
    server.forget_dropped_pair(token);
    assert_eq!(server.stats().pairings_active, 0);
    assert_eq!(server.unpair(3, token), UnpairOutcome::NotFound);
}

#[test]
fn both_sessions_released_right_after_the_match_leave_nothing() {
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let ids: [u64; 2] = sessions(&server);
    let mut pair = matched(&server, ids, [0x99; 32]);

    server.release_session(ids[0]);
    server.release_session(ids[1]);

    assert!(pair.teardown_rx.try_recv().is_ok(), "no teardown signal");
    let stats = server.stats();
    assert_eq!((stats.sessions_active, stats.pairings_active), (0, 0));
}

#[test]
fn release_session_only_tears_down_its_own_active_pairings() {
    let server = BlindRelayServer::new(BlindRelayServerConfig::default());
    let [first, shared, third]: [u64; 3] = sessions(&server);
    let mut pair_a = matched(&server, [first, shared], [0xaa; 32]);
    let mut pair_b = matched(&server, [shared, third], [0xbb; 32]);
    assert_eq!(server.stats().pairings_active, 2);

    // The first session is not part of the second pair.
    server.release_session(first);

    assert!(pair_a.teardown_rx.try_recv().is_ok());
    assert!(pair_b.teardown_rx.try_recv().is_err());
    assert_eq!(server.stats().pairings_active, 1);
}

// ── Idle-session-timeout (peeroxide-only, no Node precedent) ──────────

#[test]
fn sweep_idle_sessions_closes_sessions_past_timeout() {
    let config = BlindRelayServerConfig {
        idle_session_timeout: Duration::from_millis(1),
        ..BlindRelayServerConfig::default()
    };
    let server = BlindRelayServer::new(config);
    let session_id = server.try_accept_session().unwrap();
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
    server.register_session(session_id, outbound_tx);

    std::thread::sleep(Duration::from_millis(20));

    let closed = server.sweep_idle_sessions();
    assert_eq!(closed, vec![session_id]);
    assert!(matches!(outbound_rx.try_recv(), Ok(SessionOutbound::Close)));
}

#[test]
fn sweep_idle_sessions_keeps_recently_active_sessions() {
    let config = BlindRelayServerConfig {
        idle_session_timeout: Duration::from_secs(300),
        ..BlindRelayServerConfig::default()
    };
    let server = BlindRelayServer::new(config);
    let session_id = server.try_accept_session().unwrap();
    let (outbound_tx, _outbound_rx) = mpsc::unbounded_channel();
    server.register_session(session_id, outbound_tx);

    assert_eq!(server.sweep_idle_sessions(), Vec::<u64>::new());
}

#[test]
fn pair_and_unpair_reset_idle_clock() {
    let config = BlindRelayServerConfig {
        idle_session_timeout: Duration::from_millis(500),
        ..BlindRelayServerConfig::default()
    };
    let server = BlindRelayServer::new(config);
    let session_id = server.try_accept_session().unwrap();
    let (outbound_tx, _outbound_rx) = mpsc::unbounded_channel();
    server.register_session(session_id, outbound_tx);
    // Each sleep makes the session idle, so only the activity after it keeps the session. A slow
    // host makes a sleep longer, never shorter: there is no sleep between activity and sweep.
    let idle = Duration::from_millis(600);

    std::thread::sleep(idle);
    server.try_pair(session_id, true, [0x77; 32], 1, 0, noop_outbound());
    assert_eq!(
        server.sweep_idle_sessions(),
        Vec::<u64>::new(),
        "recent pair() activity should have reset the idle clock"
    );

    std::thread::sleep(idle);
    server.unpair(session_id, [0x77; 32]);
    assert_eq!(
        server.sweep_idle_sessions(),
        Vec::<u64>::new(),
        "recent unpair() activity should have reset the idle clock"
    );
}

const IDLE_TIMEOUT: Duration = Duration::from_millis(500);
const PAST_IDLE: Duration = Duration::from_millis(600);

/// Two registered sessions with an active pair on `token`, already idle past the timeout.
fn idle_pair(token: [u8; 32]) -> (BlindRelayServer, [u64; 2]) {
    let server = BlindRelayServer::new(BlindRelayServerConfig {
        idle_session_timeout: IDLE_TIMEOUT,
        ..BlindRelayServerConfig::default()
    });
    let ids = [(); 2].map(|()| server.try_accept_session().unwrap());
    for (id, is_initiator) in ids.into_iter().zip([true, false]) {
        server.register_session(id, noop_outbound());
        server.try_pair(id, is_initiator, token, id, 0, noop_outbound());
    }
    std::thread::sleep(PAST_IDLE);
    (server, ids)
}

fn swept(server: &BlindRelayServer) -> Vec<u64> {
    let mut closed = server.sweep_idle_sessions();
    closed.sort_unstable();
    closed
}

#[test]
fn a_session_with_an_active_pair_is_not_idle() {
    // given: two sessions with a pair, and a third with none, all without messages past the timeout
    let (server, _) = idle_pair([0x78; 32]);
    let alone = server.try_accept_session().unwrap();
    server.register_session(alone, noop_outbound());
    std::thread::sleep(PAST_IDLE);

    // when / then: only the session without a pair is closed
    assert_eq!(swept(&server), vec![alone]);
}

#[test]
fn the_idle_time_starts_again_when_the_pair_ends() {
    // given: a sweep saw the pair, then one side ended it
    let token = [0x79; 32];
    let (server, ids) = idle_pair(token);
    assert_eq!(swept(&server), Vec::<u64>::new());
    assert_eq!(server.unpair(ids[0], token), UnpairOutcome::Destroyed);

    // when / then: neither session is closed at once, both are closed after the timeout
    assert_eq!(swept(&server), Vec::<u64>::new());
    std::thread::sleep(PAST_IDLE);
    assert_eq!(swept(&server), ids.to_vec());
}

#[test]
fn a_pair_with_a_released_session_does_not_keep_the_other_one() {
    // given: an idle pair that loses one of its sessions
    let (server, ids) = idle_pair([0x7a; 32]);
    server.release_session(ids[0]);

    // when / then: the other session is idle, and the released one does not come back
    assert_eq!(swept(&server), vec![ids[1]]);
}

#[test]
fn a_sweep_in_the_middle_of_a_release_does_not_bring_the_session_back() {
    // given: an idle pair, and a release that has removed the activity of one session but not the pair yet
    let (server, ids) = idle_pair([0x7b; 32]);
    let activity = || server.inner.session_activity.lock().unwrap();
    activity().remove(&ids[0]);

    // when / then: the other session is idle, and the released one does not come back
    assert_eq!(swept(&server), vec![ids[1]]);
    assert!(!activity().contains_key(&ids[0]));
}
