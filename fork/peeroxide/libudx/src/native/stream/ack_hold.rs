//! Held ACK: in a flow of DATA one ACK confirms two packets, or the one that waited `ACK_HOLD`; see also `receive.rs`, `wire.rs`.
//! This is a deliberate departure from C libudx, which sends an ACK for every DATA packet (`docs/spec/deltas.md`, D8).

use std::cell::Cell;
use std::time::Duration;

use tokio::time::Instant as TokioInstant;

use super::recv_window::window_update_due;
use super::wire::send_ack;
use super::*;

/// The longest time a DATA packet waits for its ACK. Also the largest gap between two DATA packets of one flow.
/// A sender that waits for the ACK of its last packet loses this time, so it is shorter than the 25 ms of QUIC.
pub(super) const ACK_HOLD: Duration = Duration::from_millis(10);

/// So many first packets of a flow get their own ACKs. A short answer is then confirmed as in C, and a sender whose
/// rate still grows gets a rate sample for each packet.
pub(super) const FLOW_START: u32 = 32;

/// A window smaller than this can stop the peer after one packet, so no ACK is held.
const MIN_HOLD_WINDOW: u32 = 4 * MTU_MAX as u32;

#[derive(Debug, Default)]
pub(super) struct AckHold {
    /// One received DATA packet has no ACK yet. Every ACK clears it.
    held: Cell<bool>,
    /// Arrival of the last DATA or END packet.
    last_data: Option<TokioInstant>,
    /// Packets in a row without a pause of `ACK_HOLD`, the last one included.
    flow_len: u32,
}

/// What `receive_data` changes and the choice needs: taken before the packet is processed.
pub(super) struct Arrival {
    /// The packet has the next number, and no packet above it waits in the buffer.
    in_order: bool,
    /// The packet belongs to a flow that is longer than `FLOW_START`.
    in_flow: bool,
}

impl AckHold {
    pub(super) fn held(&self) -> bool {
        self.held.get()
    }

    /// An ACK goes out, or none is due any more.
    pub(super) fn clear(&self) {
        self.held.set(false);
    }

    /// Time until the held ACK is due; `None` — nothing is held.
    pub(super) fn due_in(&self, now: TokioInstant) -> Option<Duration> {
        let since = self.last_data.filter(|_| self.held())?;
        Some(ACK_HOLD.saturating_sub(now.saturating_duration_since(since)))
    }

    /// Notes the arrival; `true` — the packet belongs to a flow that is longer than `FLOW_START`.
    fn note_data(&mut self, now: TokioInstant) -> bool {
        let last = self.last_data.replace(now);
        let paused = last.is_none_or(|at| now.saturating_duration_since(at) >= ACK_HOLD);
        self.flow_len = if paused {
            1
        } else {
            self.flow_len.saturating_add(1)
        };
        self.flow_len > FLOW_START
    }
}

impl StreamInner {
    /// Call before `receive_data`.
    pub(super) fn note_arrival(&mut self, seq: u32, now: TokioInstant) -> Arrival {
        Arrival {
            in_order: seq == self.next_remote_seq && self.recv_buf.is_empty(),
            in_flow: self.ack_hold.note_data(now),
        }
    }

    /// Call after `receive_data`: holds the ACK of this packet or sends one for everything received.
    /// A gap, a duplicate, END, the start of a flow and a window change get the ACK at once.
    pub(super) fn ack_data(&mut self, arrival: &Arrival, is_end: bool) {
        let hold = arrival.in_order
            && arrival.in_flow
            && !is_end
            && !self.ack_hold.held()
            && !self.window_needs_ack();
        if hold {
            self.ack_hold.held.set(true);
        } else {
            send_ack(self);
        }
    }

    /// The window is small, or it opened by a step that is worth an ACK.
    fn window_needs_ack(&self) -> bool {
        let new = self.advertised_window();
        let old = self.last_sent_window.get().unwrap_or(new);
        new < MIN_HOLD_WINDOW || window_update_due(old, new, self.update_step_max(old))
    }

    /// The timer of the held ACK fired: sends the ACK if it is due, else returns the time left.
    pub(super) fn on_ack_timer(&self, now: TokioInstant) -> Option<Duration> {
        let left = self.ack_hold.due_in(now)?;
        if left.is_zero() {
            send_ack(self);
            return None;
        }
        Some(left)
    }

    /// The processor ends or the route changes: the peer still gets the held ACK, unless the stream was reset.
    pub(super) fn flush_held_ack(&self) {
        let due = self.ack_hold.held() && self.connected && !self.destroy_sent;
        if due && tokio::runtime::Handle::try_current().is_ok() {
            send_ack(self);
        }
    }
}

#[cfg(test)]
#[path = "ack_hold_tests.rs"]
mod tests;
