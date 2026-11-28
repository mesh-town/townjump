//! F1 (on by default, `UDX_DIAG=nof1` reverts it): leave recovery by the header's cumulative ACK, not by SACK number. We do not touch env.
use super::test_support::{send_more_at, stream_inner, with_queued, with_sent};
use super::*;
use std::time::Duration;

/// A controller in `Recovery` with boundary `high_seq`; one packet `seq` is acked as a "SACK" via `on_ack`.
fn on_ack_at_boundary(sack_exit: bool, high_seq: u32) -> CaState {
    let mut c = congestion::CongestionController::new(1180, 100);
    let now = Instant::now();
    let info = c.on_packet_sent(high_seq, 0, now);
    c.sack_exit = sack_exit;
    c.ca_state = CaState::Recovery;
    c.high_seq = high_seq;
    c.on_ack(&[(high_seq, info)], 0, 0, now + Duration::from_millis(10));
    c.ca_state
}

#[test]
fn sack_exit_off_keeps_recovery_at_sack_number_equal_to_high_seq() {
    assert_eq!(on_ack_at_boundary(false, 7), CaState::Recovery);
}

#[test]
fn sack_exit_on_leaves_recovery_at_sack_number_equal_to_high_seq() {
    assert_eq!(on_ack_at_boundary(true, 7), CaState::Open);
}

fn exit_state(ack: u32, high_seq: u32) -> CaState {
    let mut inner = stream_inner();
    inner.congestion.ca_state = CaState::Recovery;
    inner.congestion.high_seq = high_seq;
    inner.f1_exit_by_cum_ack(ack);
    inner.congestion.ca_state
}

#[test]
fn cum_ack_equal_to_high_seq_stays_in_recovery() {
    assert_eq!(exit_state(9, 9), CaState::Recovery);
}

#[test]
fn cum_ack_one_past_high_seq_exits() {
    assert_eq!(exit_state(10, 9), CaState::Open);
}

#[test]
fn cum_ack_boundary_holds_across_the_2_pow_32_wrap() {
    assert_eq!(exit_state(u32::MAX, u32::MAX), CaState::Recovery);
    assert_eq!(exit_state(0, u32::MAX), CaState::Open);
    assert_eq!(exit_state(u32::MAX, u32::MAX - 1), CaState::Open);
}

#[test]
fn cum_ack_exit_ignores_open_state() {
    let mut inner = stream_inner();
    inner.congestion.high_seq = 3;
    inner.f1_exit_by_cum_ack(100);
    assert_eq!(inner.congestion.ca_state, CaState::Open);
}

/// C `udx.c:1109` / `1177`: `high_seq = stream->seq`, the next number to be sent (N), not the highest sent (N-1).
/// Leaving is `ack > high_seq` (`udx.c:1681`), so at `ack = N` (everything sent is acked) recovery still holds.
#[test]
fn rack_entry_sets_high_seq_to_next_sent() {
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 10); // sent 0..9, next to send = 10
    inner.on_sack(&[SackRange { start: 5, end: 10 }]);
    assert_eq!(inner.detect_losses(), 5);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    assert_eq!(inner.congestion.high_seq, 10, "next to be sent, as C");
    inner.f1_exit_by_cum_ack(10);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    inner.f1_exit_by_cum_ack(11);
    assert_eq!(inner.congestion.ca_state, CaState::Open);
}

/// Enters `Recovery` by RACK with `0..10` sent and SACK `5..10`; returns the stream and the `cwnd` before the entry.
fn recovery_with_ten_sent() -> (StreamInner, u32) {
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 10);
    let cwnd_before_loss = inner.congestion.cwnd;
    inner.on_sack(&[SackRange { start: 5, end: 10 }]);
    assert!(inner.detect_losses() > 0);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    (inner, cwnd_before_loss)
}

/// `ack == N` acks everything sent but not the next number: C (`ack > nxt`) holds recovery, `cwnd` is not restored.
/// `cwnd_before_loss` is what `save_cwnd` stored as `prior_cwnd` (private to BBR); restoring would give `>=` it.
#[test]
fn cum_ack_of_everything_sent_keeps_recovery() {
    let (mut inner, cwnd_before_loss) = recovery_with_ten_sent();
    let _ = inner.apply_acks(10, &[]);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    assert!(
        inner.congestion.cwnd < cwnd_before_loss,
        "cwnd {} must not be restored to {cwnd_before_loss}",
        inner.congestion.cwnd
    );
}

#[test]
fn cum_ack_past_boundary_exits_and_restores() {
    let (mut inner, cwnd_before_loss) = recovery_with_ten_sent();
    let _ = inner.apply_acks(10, &[]);
    with_queued_sent_10(&mut inner);
    let _ = inner.apply_acks(11, &[]);
    assert_eq!(inner.congestion.ca_state, CaState::Open);
    assert!(inner.congestion.cwnd >= cwnd_before_loss);
}

/// Sends packet 10 (the boundary number) so that `ack = 11` has something to acknowledge.
fn with_queued_sent_10(inner: &mut StreamInner) {
    send_more_at(inner, 1, Instant::now());
}

#[test]
fn high_seq_wraps_at_u32_max() {
    let mut inner = stream_inner();
    with_sent(&mut inner, u32::MAX - 2, 3); // MAX-2, MAX-1, MAX
    inner.on_sack(&[SackRange {
        start: u32::MAX,
        end: 0,
    }]);
    assert!(inner.detect_losses() > 0);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    assert_eq!(inner.congestion.high_seq, 0, "MAX + 1 wraps to 0");
    inner.f1_exit_by_cum_ack(0);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    inner.f1_exit_by_cum_ack(1);
    assert_eq!(inner.congestion.ca_state, CaState::Open);
}

/// End to end: by default (`parse("")` gives f1) `apply_acks` disables the SACK exit, and a cumulative ACK leaves.
/// Env is read once, so the default is checked via `parse("")`; the test itself runs without `UDX_DIAG=nof1`.
#[test]
fn default_mode_exits_recovery_only_by_cumulative_ack() {
    assert!(diag::parse("").f1);
    assert!(diag::mode().f1, "run the test without UDX_DIAG=nof1");
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 12);
    inner.on_sack(&[SackRange { start: 5, end: 12 }]);
    assert!(inner.detect_losses() > 0);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    assert!(
        inner.congestion.sack_exit,
        "before the first ACK the flag is on by default"
    );
    // the SACK number reached high_seq, the cumulative ACK did not (0): recovery holds, the SACK exit is disabled
    let _ = inner.apply_acks(0, &[SackRange { start: 5, end: 12 }]);
    assert!(!inner.congestion.sack_exit);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    // cumulative ACK past high_seq (= 12, next to send; C `ack > nxt`, udx.c:1681): ack 12 holds, 13 exits
    let _ = inner.apply_acks(12, &[]);
    assert_eq!(inner.congestion.ca_state, CaState::Recovery);
    send_more_at(&mut inner, 1, Instant::now());
    let _ = inner.apply_acks(13, &[]);
    assert_eq!(inner.congestion.ca_state, CaState::Open);
}

/// The port numbers a write when it is queued (`outgoing.rs:44`), C when it is sent (`udx.c:797`, `808`):
/// the boundary is the highest sent + 1, not `next_seq`.
#[test]
fn rack_entry_ignores_queued_unsent_numbers() {
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 10);
    with_queued(&mut inner, 10);
    with_queued(&mut inner, 11);
    inner.next_seq = 20; // a write up to 19 is numbered, 10 and 11 wait in send_queue
    inner.on_sack(&[SackRange { start: 5, end: 10 }]);
    assert_eq!(inner.detect_losses(), 5);
    assert_eq!(
        inner.congestion.high_seq, 10,
        "highest sent + 1, not next_seq"
    );
}
