// JS: hyperdht/lib/nat.js (autoSample)
//! Background NAT sampling: DHT pings out the puncher socket and the bridge
//! that feeds replies on that socket back into the DHT actor.
//!
//! Difference from JS: JS sends one series of pings. A lost series leaves the NAT unknown
//! for the whole connect, so this sampler asks more nodes and then asks the silent ones again.

use crate::messages::Ipv4Peer;
use crate::rpc::DhtHandle;
use libudx::{Datagram, UdxSocket};
use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

/// Fewer pongs than this leave the NAT unclassified (`Nat::add`). This many do not always
/// classify it: with two equal ports and one other port it stays unknown, and no retry follows.
const ENOUGH_PONGS: usize = 3;
/// How long one ping waits for its pong.
const PING_TIMEOUT: Duration = Duration::from_secs(2);
/// When the first nodes have not all answered by then, the other nodes are asked too.
const HEDGE_AFTER: Duration = Duration::from_millis(700);
/// Pause before the silent nodes are asked again.
const RETRY_PAUSE: Duration = Duration::from_secs(1);
/// The sampling never runs longer than this.
const SAMPLING_LIMIT: Duration = Duration::from_secs(6);

/// Our address as a node saw it (`to`), and the address of that node (`from`).
type Pong = (Ipv4Peer, Ipv4Peer);

/// Bridge raw `dht_reply_rx` datagrams from the puncher socket into the
/// `DhtNode` actor via [`DhtHandle::forward_inbound_reply_bytes`]. Spawned
/// explicitly by the owner of the puncher and left running: replies to
/// `request_via` on the puncher socket keep flowing until the socket's route
/// task ends.
pub(crate) fn spawn_dht_reply_forwarder(
    dht: DhtHandle,
    mut rx: mpsc::UnboundedReceiver<Datagram>,
) -> tokio::task::JoinHandle<()> {
    crate::spawn_unit::spawn_unit(async move {
        while let Some(dgram) = rx.recv().await {
            dht.forward_inbound_reply_bytes(dgram.addr, dgram.data);
        }
    })
}

/// Pings `dht.recent_nodes(max_samples + 5)` out of `socket` and sends each pong's `(to, from)`
/// into the returned channel; see [`sample`] for the schedule. The channel closes when the
/// sampling ends; dropping the receiver aborts the pings at once, without waiting for a pong.
pub(crate) fn spawn_sampler(
    dht: &DhtHandle,
    socket: UdxSocket,
    max_samples: usize,
) -> mpsc::UnboundedReceiver<Pong> {
    let (tx, rx) = mpsc::unbounded_channel();
    let dht = dht.clone();
    let table = dht.clone();
    let nodes = move || table.recent_nodes(max_samples + 5);
    let ping = move |node| ping_from(dht.clone(), node, socket.clone());
    crate::spawn_unit::spawn_unit(sample(nodes, ping, max_samples, tx));
    rx
}

async fn ping_from(dht: DhtHandle, node: Ipv4Peer, socket: UdxSocket) -> Option<Pong> {
    let resp = match dht.ping_via_socket(node, socket).await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::debug!(err = ?e, "auto_sample: ping_via_socket failed");
            return None;
        }
    };
    let Some(to) = resp.to else {
        tracing::warn!(from = %format!("{}:{}", resp.from.host, resp.from.port), "auto_sample: ping reply missing reflexive `to`; skipping");
        return None;
    };
    Some((to, resp.from))
}

/// Pings `max_samples` nodes first. After [`HEDGE_AFTER`] it pings the other nodes; after that,
/// while fewer than [`ENOUGH_PONGS`] nodes answered, it takes a fresh list every
/// [`RETRY_PAUSE`] and pings its silent nodes. Ends at `max_samples` pongs, at
/// [`SAMPLING_LIMIT`], with no node to ask, or when the receiver is gone.
async fn sample<F>(
    nodes: impl Fn() -> Vec<Ipv4Peer>,
    ping: impl Fn(Ipv4Peer) -> F,
    max_samples: usize,
    tx: mpsc::UnboundedSender<Pong>,
) where
    F: Future<Output = Option<Pong>> + Send + 'static,
{
    let mut first = nodes();
    if first.is_empty() {
        return;
    }
    let mut others = first.split_off(max_samples.min(first.len()));
    let mut pings = Pings::default();
    pings.send(first, &ping);
    let enough = ENOUGH_PONGS.min(max_samples);
    let end = Instant::now() + SAMPLING_LIMIT;
    let pause = if others.is_empty() {
        RETRY_PAUSE
    } else {
        HEDGE_AFTER
    };
    let mut next = Instant::now() + pause;
    while pings.answered.len() < max_samples {
        let short = pings.answered.len() < enough;
        if !short && others.is_empty() && pings.running.is_empty() {
            return;
        }
        tokio::select! {
            // In this order: at the limit no retry starts, and a pong that has arrived is
            // counted before its node could be asked again.
            biased;
            // Receiver dropped: stop at once instead of waiting for the next pong.
            _ = tx.closed() => return,
            _ = sleep_until(end) => return,
            Some(joined) = pings.running.join_next() => {
                if let Some(pong) = pings.accept(joined)
                    && tx.send(pong).is_err()
                {
                    return;
                }
            }
            _ = sleep_until(next), if short || !others.is_empty() => {
                let mut ask = std::mem::take(&mut others);
                if ask.is_empty() {
                    ask = pings.silent(nodes());
                }
                if ask.is_empty() {
                    return;
                }
                pings.send(ask, &ping);
                next = Instant::now() + RETRY_PAUSE;
            }
        }
    }
}

/// The pings on the wire and the nodes that answered one of them.
#[derive(Default)]
struct Pings {
    running: JoinSet<(Ipv4Peer, Option<Pong>)>,
    answered: HashSet<(String, u16)>,
}

impl Pings {
    fn send<F>(&mut self, nodes: Vec<Ipv4Peer>, ping: &impl Fn(Ipv4Peer) -> F)
    where
        F: Future<Output = Option<Pong>> + Send + 'static,
    {
        for node in nodes {
            let pong = ping(node.clone());
            self.running.spawn(async move {
                let pong = timeout(PING_TIMEOUT, pong).await.ok().flatten();
                (node, pong)
            });
        }
    }

    /// The pong of a finished ping, only the first one of its node.
    fn accept(
        &mut self,
        joined: Result<(Ipv4Peer, Option<Pong>), tokio::task::JoinError>,
    ) -> Option<Pong> {
        let (node, pong) = joined
            .inspect_err(|e| tracing::warn!(err = %e, "auto_sample: join error"))
            .ok()?;
        let pong = pong?;
        self.answered.insert((node.host, node.port)).then_some(pong)
    }

    fn silent(&self, mut nodes: Vec<Ipv4Peer>) -> Vec<Ipv4Peer> {
        nodes.retain(|n| !self.answered.contains(&(n.host.clone(), n.port)));
        nodes
    }
}

#[cfg(test)]
#[path = "nat_sampler_tests.rs"]
mod tests;
