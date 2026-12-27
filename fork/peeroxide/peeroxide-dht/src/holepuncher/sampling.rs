// JS: hyperdht/lib/holepuncher.js (autoSample, analyze)
//! Background NAT sampling of a [`Holepuncher`]: pongs flow over a channel and
//! are merged into `nat` before each probe and inside `analyze`.

use super::Holepuncher;
use crate::hyperdht_messages::FIREWALL_UNKNOWN;
use crate::nat::NAT_MIN_SAMPLES;
use crate::nat_sampler::{spawn_dht_reply_forwarder, spawn_sampler};
use crate::rpc::DhtHandle;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until};

/// How long a round waits for the sampler, from the start of the sampling.
const ROUND_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How far the background sampler of a puzzle has got (seen from outside the puzzle).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SampleProgress {
    /// Pongs the sampler has produced so far.
    pub(crate) count: usize,
    /// The sampler has finished (see `nat_sampler`).
    pub(crate) done: bool,
    /// [`ROUND_WAIT`] has passed: a round answers with what there is.
    pub(crate) overdue: bool,
}

impl SampleProgress {
    /// A round need not wait: enough pongs for the NAT to settle (`Nat::try_settle`), no more
    /// to come, or the wait is over.
    pub(crate) fn settled(&self) -> bool {
        self.done || self.overdue || self.count >= NAT_MIN_SAMPLES as usize
    }
}

impl Holepuncher {
    /// Starts the reply forwarder and, if the NAT is still unclassified, the
    /// sampler; returns at once. No-op without a primary socket or when its
    /// `dht_reply_rx` was already taken.
    pub fn start_background_sampling(&mut self, dht: &DhtHandle) {
        let Some(socket_ref) = self.sockets.first_mut() else {
            return;
        };
        let Some(rx) = socket_ref.dht_reply_rx.take() else {
            return;
        };
        socket_ref.serve_dht_requests(dht);
        let socket = socket_ref.socket.clone();
        spawn_dht_reply_forwarder(dht.clone(), rx);
        if self.nat.firewall == FIREWALL_UNKNOWN {
            self.samples = Some(spawn_sampler(dht, socket, NAT_MIN_SAMPLES as usize));
        }
    }

    /// As [`Self::start_background_sampling`], and reports the progress of the sampler on the
    /// returned channel, so a caller that does not own the puzzle can wait for the samples.
    /// The pongs still reach `nat` through `absorb_samples`.
    pub(crate) fn start_watched_sampling(
        &mut self,
        dht: &DhtHandle,
    ) -> watch::Receiver<SampleProgress> {
        self.start_background_sampling(dht);
        let Some(mut rx) = self.samples.take() else {
            return watch::channel(SampleProgress {
                done: true,
                ..SampleProgress::default()
            })
            .1;
        };
        let (progress, watching) = watch::channel(SampleProgress::default());
        let (out, relayed) = mpsc::unbounded_channel();
        self.samples = Some(relayed);
        let overdue_at = Instant::now() + ROUND_WAIT;
        crate::spawn_unit::spawn_unit(async move {
            loop {
                let waiting = !progress.borrow().overdue;
                let pong = tokio::select! {
                    // The puzzle is gone: drop `rx` so that the pings stop at once.
                    _ = out.closed() => return,
                    _ = sleep_until(overdue_at), if waiting => {
                        progress.send_modify(|p| p.overdue = true);
                        continue;
                    }
                    pong = rx.recv() => pong,
                };
                let Some(pong) = pong else { break };
                let _ = out.send(pong);
                progress.send_modify(|p| p.count += 1);
            }
            progress.send_modify(|p| p.done = true);
        });
        watching
    }

    /// Merges the pongs that have already arrived into `nat`; never blocks.
    pub(crate) fn absorb_samples(&mut self) {
        loop {
            let Some(rx) = self.samples.as_mut() else {
                return;
            };
            match rx.try_recv() {
                Ok((to, from)) => self.nat.add(&to, &from),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => return self.finish_sampling(),
            }
        }
    }

    /// Merges pongs until `nat` settles or the sampler is done.
    pub(super) async fn wait_samples(&mut self) {
        while !self.nat.sampling_settled() {
            let Some(rx) = self.samples.as_mut() else {
                return;
            };
            match rx.recv().await {
                Some((to, from)) => self.nat.add(&to, &from),
                None => self.finish_sampling(),
            }
        }
    }

    fn finish_sampling(&mut self) {
        self.samples = None;
        self.nat.finish_sampling();
    }
}

#[cfg(test)]
#[path = "sampling_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dht_request_tests.rs"]
mod dht_request_tests;
