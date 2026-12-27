// JS: hyperdht/lib/holepuncher.js (autoSample), hyperdht/lib/server.js (_onpeerholepunch)
//! The puzzle samples its NAT in the background. A PEER_HOLEPUNCH round takes the samples
//! found so far; a round that comes early waits for the sampler outside the actor, but not
//! longer than `SampleProgress::overdue` allows. Later rounds take the later samples.

use tokio::sync::{mpsc, oneshot, watch};

use super::PunchState;
use crate::holepuncher::SampleProgress;
use crate::server::actor::{Internal, State};

impl PunchState {
    /// Merges the pongs that have arrived and takes the reflexive addresses from the NAT.
    /// Without a sampler (or without the puzzle, which then owns its NAT) nothing changes.
    pub(super) fn refresh_samples(&mut self) {
        if self.sampling.is_none() {
            return;
        }
        let Some(puncher) = self.puncher.as_mut() else {
            return;
        };
        puncher.absorb_samples();
        self.punch_addrs = puncher.punch_addresses();
    }

    /// The sampler progress to wait for, while the NAT is not settled yet.
    pub(in crate::server) fn sampling_wait(&self) -> Option<watch::Receiver<SampleProgress>> {
        let rx = self.sampling.as_ref()?;
        (!rx.borrow().settled()).then(|| rx.clone())
    }
}

/// A PEER_HOLEPUNCH request that waits for the sampler of its puzzle.
pub(in crate::server) struct Deferred {
    pub(in crate::server) msg: crate::hyperdht_messages::HolepunchMessage,
    pub(in crate::server) from: crate::messages::Ipv4Peer,
    pub(in crate::server) peer_address: crate::messages::Ipv4Peer,
    pub(in crate::server) reply_tx: oneshot::Sender<Option<Vec<u8>>>,
}

/// Waits for the sampler in its own task, then hands the request back to the actor.
pub(in crate::server) fn defer(
    mut progress: watch::Receiver<SampleProgress>,
    request: Deferred,
    internal: mpsc::UnboundedSender<Internal>,
) {
    crate::spawn_unit::spawn_unit(async move {
        // An error means the sampler task is gone: nothing more to wait for.
        let _ = progress.wait_for(SampleProgress::settled).await;
        let _ = internal.send(Internal::Round(Box::new(request)));
    });
}

/// The sampler of the puzzle in slot `id`, when a round must wait for it (JS `p.analyze`).
pub(in crate::server) fn sampler_wait(
    st: &mut State,
    id: u64,
) -> Option<watch::Receiver<SampleProgress>> {
    let punch = match st.table.get_mut(id) {
        Some(pending) => pending.punch.as_ref()?,
        None => &st.relayed.get(&id)?.punch,
    };
    punch.sampling_wait()
}

#[cfg(test)]
#[path = "punch_sampling_tests.rs"]
mod tests;
