//! The relay pings of a node on the beat (`crate::pace`): the ping period plays no part, a beat makes a round, and the
//! time between two re-announces does not change.

use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::{Instant, timeout};

use super::Keepalive;
use crate::crypto::hash;
use crate::hyperdht_messages::RelayInfo;
use crate::server::actor::Command;
use crate::server::test_net::{Cluster, Node, cluster, key, node, within};

const PERIOD: Duration = Duration::from_millis(50);
/// Longer than several periods: a round without a beat would show here.
const QUIET: Duration = Duration::from_millis(400);

/// The task of `pinger` with its commands; it stops when the receiver is dropped.
fn start(pinger: &Node, rounds: u32) -> UnboundedReceiver<Command> {
    let (cmd_tx, rx) = mpsc::unbounded_channel();
    let key_pair = key(1);
    let task = Keepalive {
        dht: pinger.handle.clone(),
        cmd_tx,
        target: hash(&key_pair.public_key),
        key_pair,
        period: PERIOD,
        rounds,
    };
    tokio::spawn(task.run());
    rx
}

fn live(cl: &Cluster) -> Vec<RelayInfo> {
    let relay = |addr: &crate::messages::Ipv4Peer| RelayInfo {
        relay_address: addr.clone(),
        peer_address: addr.clone(),
    };
    cl.addrs.iter().map(relay).collect()
}

/// Answers the next question about the relays; `false` if none comes within `wait`.
async fn round(rx: &mut UnboundedReceiver<Command>, relays: &[RelayInfo], wait: Duration) -> bool {
    match timeout(wait, rx.recv()).await {
        Ok(Some(Command::Relays(reply))) => reply.send(Some(relays.to_vec())).is_ok(),
        Ok(_) => panic!("the task asks for the relays only"),
        Err(_) => false,
    }
}

#[tokio::test]
async fn a_round_waits_for_the_beat_and_not_for_the_period() {
    within(async {
        let cl = cluster(3).await;
        let pinger = node(&cl, false).await;
        let dht = pinger.handle.dht().clone();
        dht.set_on_beat(true);
        let mut rx = start(&pinger, 1000);
        assert!(!round(&mut rx, &live(&cl), QUIET).await, "no beat yet");
        for _ in 0..2 {
            dht.beat();
            assert!(round(&mut rx, &live(&cl), QUIET).await, "a beat, no round");
            assert!(
                !round(&mut rx, &live(&cl), QUIET).await,
                "one beat, one round"
            );
        }
    })
    .await
}

#[tokio::test]
async fn own_timers_come_back_after_the_beat() {
    within(async {
        let cl = cluster(3).await;
        let pinger = node(&cl, false).await;
        let dht = pinger.handle.dht().clone();
        dht.set_on_beat(true);
        let mut rx = start(&pinger, 1000);
        assert!(!round(&mut rx, &live(&cl), QUIET).await, "no beat yet");
        dht.set_on_beat(false);
        for _ in 0..3 {
            assert!(round(&mut rx, &live(&cl), QUIET).await);
        }
    })
    .await
}

/// 20 rounds of 50 ms are one second. On the beat the re-announce must come after about the same time, not after 20 beats.
#[tokio::test]
async fn a_round_on_the_beat_counts_as_the_periods_it_waited() {
    within(async {
        let cl = cluster(3).await;
        let pinger = node(&cl, false).await;
        let dht = pinger.handle.dht().clone();
        dht.set_on_beat(true);
        let mut rx = start(&pinger, 20);
        let from = Instant::now();
        let mut rounds = 0;
        let announced = loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            dht.beat();
            match timeout(QUIET, rx.recv()).await {
                Ok(Some(Command::Relays(reply))) => {
                    rounds += 1;
                    let _ = reply.send(Some(live(&cl)));
                }
                Ok(Some(Command::SetRelays(_))) => break from.elapsed(),
                Ok(_) => panic!("unexpected command"),
                Err(_) => {}
            }
            if rounds > 12 {
                panic!("no re-announce after {rounds} rounds");
            }
        };
        assert!(announced >= PERIOD * 20, "too early: {announced:?}");
    })
    .await
}
