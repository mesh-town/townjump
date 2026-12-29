// JS: hyperdht/lib/server.js
//! The actor's side of relayed connections: the pair arrived, the connection is served
//! over the relay, the puzzle outlives the pending slot (`State.relayed`).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use super::actor::{Internal, State};
use super::conn::Pending;
use super::relay::{self, Relayed};
use super::table::{INITIAL_TIMEOUT, PUNCHING_TIMEOUT};
use crate::hyperdht::{HyperDhtError, Moved, RelayPaired};

/// The outcome of a relay pairing for the slot `id`.
pub(super) fn on_relay_paired(
    st: &mut State,
    id: u64,
    paired: Result<RelayPaired, HyperDhtError>,
    internal: &UnboundedSender<Internal>,
) {
    match paired {
        Err(e) => {
            tracing::debug!(err = %e, "server: relay aborted");
            if let Some(pending) = st.table.get_mut(id) {
                pending.relay = None;
                pending.punch.iter().for_each(|p| p.relay_ended(false));
            }
        }
        Ok(paired) => on_paired(st, id, paired, internal),
    }
}

fn on_paired(st: &mut State, id: u64, paired: RelayPaired, internal: &UnboundedSender<Internal>) {
    let Some(mut pending) = st.table.take(id) else {
        tracing::debug!("server: relay paired after the client arrived, closed");
        return;
    };
    let now = Instant::now();
    st.table.clear_later(id, now);
    pending.relay = None;
    let (moved_tx, moved) = oneshot::channel();
    if let Some(punch) = pending.punch.take() {
        punch.relay_ended(true);
        let deadline = paired_deadline(now, punch.probe_age());
        let record = Relayed {
            punch,
            deadline,
            moved: Some(moved_tx),
        };
        st.relayed.insert(id, record);
    }
    let (tx, done) = (st.incoming.clone(), internal.clone());
    let dht = st.dht.dht().clone();
    crate::spawn_unit::spawn_unit(relay::finish_relayed(
        pending, paired, moved, id, done, tx, dht,
    ));
}

/// The client of a relayed connection came to a socket of its puzzle: the switch to the direct
/// path takes that socket. A node with a random NAT punches from many of them.
pub(super) fn on_moved(st: &mut State, id: u64, addr: SocketAddr) {
    let Some(relayed) = st.relayed.get_mut(&id) else {
        return;
    };
    let Some(socket) = relayed.punch.moved_socket() else {
        return;
    };
    if let Some(switch) = relayed.moved.take() {
        tracing::debug!(%addr, "server: the client came to another socket of the punch");
        let _ = switch.send(Moved { socket, addr });
    }
}

/// The relayed connection of slot `id` went direct (`direct`) or closed.
pub(super) fn on_relay_ended(st: &mut State, id: u64, direct: bool) {
    if let Some(relayed) = st.relayed.get(&id).filter(|_| direct) {
        relayed.punch.path_is_direct();
    }
    on_relay_done(st, id);
}

/// The relayed connection is direct or closed: its puzzle is no longer needed.
pub(super) fn on_relay_done(st: &mut State, id: u64) {
    st.relayed
        .remove(&id)
        .into_iter()
        .for_each(|r| r.punch.destroy());
}

/// Destroys the puzzles of relayed connections past their deadline.
pub(super) fn expire_relayed(st: &mut State, now: Instant) {
    let due: Vec<u64> = (st.relayed.iter())
        .filter(|(_, r)| r.deadline <= now)
        .map(|(id, _)| *id)
        .collect();
    due.into_iter().for_each(|id| {
        st.relayed.get(&id).iter().for_each(|r| r.punch.expired());
        on_relay_done(st, id);
    });
}

/// Destroys every puzzle of a relayed connection.
pub(super) fn stop_relayed(st: &mut State) {
    let ids: Vec<u64> = st.relayed.keys().copied().collect();
    ids.into_iter().for_each(|id| on_relay_done(st, id));
}

/// The deadline of a puzzle whose client the relay just paired. The punching round can come
/// before the pair: then the puzzle already probes, and it keeps the rest of its probe window.
fn paired_deadline(now: Instant, probe_age: Option<Duration>) -> Instant {
    let wait = now + INITIAL_TIMEOUT;
    let rest = probe_age.map(|age| now + PUNCHING_TIMEOUT.saturating_sub(age));
    rest.map_or(wait, |end| wait.max(end))
}

/// The deadline once a round started the puzzle: the probe window, or the held relay
/// attempt's deadline when that is later.
fn punching_deadline(now: Instant, held: Option<Instant>) -> Instant {
    let until = now + PUNCHING_TIMEOUT;
    held.map_or(until, |h| until.max(h))
}

/// A round started the puzzle: the slot (or the relayed record) waits for the probe window.
pub(super) fn extend_slot(st: &mut State, id: u64, now: Instant) {
    if let Some(r) = st.relayed.get_mut(&id) {
        r.deadline = punching_deadline(now, Some(r.deadline));
        return;
    }
    let held = st
        .table
        .get_mut(id)
        .and_then(|p| p.relay.as_ref())
        .map(|r| r.deadline);
    st.table.extend(id, punching_deadline(now, held));
}

/// The client gave up: the puzzle goes; a slot that waits for the relay stays.
pub(super) fn abort_slot(st: &mut State, id: u64, now: Instant) {
    on_relay_done(st, id);
    let Some(pending) = st.table.get_mut(id) else {
        return;
    };
    if pending.relay.is_some() {
        pending.punch.take().into_iter().for_each(|p| p.destroy());
        return;
    }
    st.table.take(id).into_iter().for_each(Pending::destroy);
    st.table.clear_later(id, now);
}

#[cfg(test)]
#[path = "actor_relay_tests.rs"]
mod tests;
