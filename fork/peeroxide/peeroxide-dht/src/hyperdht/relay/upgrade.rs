//! The switch from the relay to the direct path: a detached supervisor per connection that
//! moves the stream, confirms the peer is reachable directly, then closes the relay.
// JS: hyperdht/lib/connect.js:793-838, hyperdht/lib/server.js (relay pair)
// Beyond JS: when the relay's service session ends while the stream still runs through the relay, the stream is
// aborted at once (JS lets it die by retransmission failure, connect.js:814-837).

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Mutex;

use libudx::{StreamControl, UdxSocket};
use tokio::sync::{oneshot, watch};

use super::pair::RelaySession;
use super::{AbortOnDrop, Learn, RelayLink, RelayPath};
use crate::hyperdht::connection::ConnectResult;
use crate::hyperdht::types::HyperDhtError;

/// Where the direct path comes from.
pub(crate) enum DirectSource {
    /// Client: the hole punch gave the peer's address.
    #[allow(dead_code)]
    // the client builds its source in `spawn_after_punch`; tests use this one
    Punched {
        socket: UdxSocket,
        addr: SocketAddr,
        remote_id: u32,
    },
    /// Server: the peer's first packet from a new address names it. The packet comes to `socket`,
    /// or to another socket of the punch: then `moved` names that socket.
    PathHook {
        socket: UdxSocket,
        remote_id: u32,
        moved: oneshot::Receiver<Moved>,
    },
}

/// The socket of a random punch that got the peer's first packet, and the peer's address.
pub(crate) struct Moved {
    pub(crate) socket: UdxSocket,
    pub(crate) addr: SocketAddr,
}

/// The direct target, known now or after the peer's first foreign packet.
enum Target {
    Ready(SocketAddr),
    Wait {
        hook: oneshot::Receiver<SocketAddr>,
        moved: oneshot::Receiver<Moved>,
    },
}

impl Target {
    /// The peer's address and the socket that reaches it: `socket`, or the one the peer came to.
    async fn reached(self, socket: UdxSocket) -> Option<(SocketAddr, UdxSocket)> {
        match self {
            Target::Ready(addr) => Some((addr, socket)),
            Target::Wait { hook, moved } => tokio::select! {
                Ok(addr) = hook => Some((addr, socket)),
                Ok(to) = moved => Some((to.addr, to.socket)),
                else => None,
            },
        }
    }
}

type PunchTask = AbortOnDrop<Result<(ConnectResult, UdxSocket), HyperDhtError>>;

pub(crate) struct Upgrade;

impl Upgrade {
    /// Supervise `control` with a direct path source; the relay `session` stays open until the switch
    /// is confirmed or the stream closes. The task is detached: dropping the link keeps it.
    /// With `learn`, a confirmed switch holds the direct socket and looks for a route.
    pub(crate) fn spawn(
        control: StreamControl,
        session: RelaySession,
        direct: DirectSource,
        learn: Option<Learn>,
    ) -> RelayLink {
        let (tx, rx) = watch::channel(RelayPath::Relayed);
        let (socket, remote_id, target) = target_of(&control, direct);
        let relay = relay_addr(&control);
        let relayed = Supervised {
            control,
            session,
            tx,
            relay,
        };
        let direct = Direct {
            socket,
            remote_id,
            target,
            learn,
        };
        crate::spawn_unit::spawn_unit(supervise(relayed, direct));
        RelayLink::from_path(rx)
    }

    /// As `spawn`, with the hole punch still running: its success is the direct source,
    /// its failure leaves the connection on the relay until the stream closes.
    pub(crate) fn spawn_after_punch(
        control: StreamControl,
        session: RelaySession,
        mut punch: PunchTask,
        learn: Option<Learn>,
    ) -> RelayLink {
        let (tx, rx) = watch::channel(RelayPath::Relayed);
        let relay = relay_addr(&control);
        crate::spawn_unit::spawn_unit(async move {
            let closed = control.closed();
            let punched = tokio::select! {
                _ = closed => None,
                _ = relay_gone(&control, relay, session.ended()) => None,
                joined = &mut punch.0 => joined.ok().and_then(Result::ok),
            };
            tracing::debug!(target: "peeroxide_dht::hyperdht::relay", ok = punched.is_some(), "upgrade: punch finished");
            let Some((result, socket)) = punched else {
                return stay_relayed(control, session, tx, relay).await;
            };
            let Some((remote_id, addr)) = remote_of(&result) else {
                return stay_relayed(control, session, tx, relay).await;
            };
            // The node's own socket stands in for a punch without one: never hold it.
            let learn = learn.filter(|_| result.udx_socket.is_some());
            let relayed = Supervised {
                control,
                session,
                tx,
                relay,
            };
            let direct = Direct {
                socket,
                remote_id,
                target: Target::Ready(addr),
                learn,
            };
            supervise(relayed, direct).await;
        });
        RelayLink::from_path(rx)
    }
}

fn remote_of(result: &ConnectResult) -> Option<(u32, SocketAddr)> {
    let id = u32::try_from(result.remote_udx.as_ref()?.id).ok()?;
    let host = result.server_address.host.parse().ok()?;
    Some((id, SocketAddr::new(host, result.server_address.port)))
}

fn target_of(control: &StreamControl, direct: DirectSource) -> (UdxSocket, u32, Target) {
    match direct {
        DirectSource::Punched {
            socket,
            addr,
            remote_id,
        } => (socket, remote_id, Target::Ready(addr)),
        DirectSource::PathHook {
            socket,
            remote_id,
            moved,
        } => {
            let (tx, hook) = oneshot::channel();
            let once = Mutex::new(Some(tx));
            let relay = control.remote().map(|(addr, _)| addr);
            // Always true: the leftovers the relay still delivers must reach the stream.
            control.set_path_hook(move |src| {
                if relay.is_some_and(|relay| is_relay_alias(relay, src)) {
                    return true;
                }
                tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %src, "upgrade: first foreign packet");
                let sender = once.lock().ok().and_then(|mut g| g.take());
                if let Some(sender) = sender {
                    let _ = sender.send(src);
                }
                true
            });
            (socket, remote_id, Target::Wait { hook, moved })
        }
    }
}

/// The relay answering from another address of the same host (a relay bound to all interfaces replies
/// from loopback to a peer it was reached by its LAN address): same port, loopback on either side.
fn is_relay_alias(relay: SocketAddr, src: SocketAddr) -> bool {
    if relay.port() != src.port() {
        return false;
    }
    relay.ip() == src.ip() || relay.ip().is_loopback() || src.ip().is_loopback()
}

/// The relay's address while the stream is still on it (take it before any `change_remote`).
pub(super) fn relay_addr(control: &StreamControl) -> Option<SocketAddr> {
    control.remote().map(|(addr, _)| addr)
}

/// Resolves after the relay's service session ended on its own and the stream was still on the relay: the stream
/// is aborted then. Stays pending when the session ends after the stream moved to a direct address.
async fn relay_gone(
    control: &StreamControl,
    relay: Option<SocketAddr>,
    ended: impl Future<Output = ()>,
) {
    ended.await;
    let remote = control.remote().map(|(addr, _)| addr);
    match (relay, remote) {
        (Some(relay), Some(now)) if is_relay_alias(relay, now) => {
            tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %relay, "relay session ended: aborting the relayed stream");
            control.abort();
        }
        _ => std::future::pending::<()>().await,
    }
}

/// Keep the relay session until the stream closes, or abort the stream when the session ends first.
pub(super) async fn hold_relay(
    control: StreamControl,
    session: RelaySession,
    relay: Option<SocketAddr>,
) {
    tokio::select! {
        _ = control.closed() => {}
        _ = relay_gone(&control, relay, session.ended()) => {}
    }
    session.close().await;
}

/// No direct path: keep the relay until the stream closes.
async fn stay_relayed(
    control: StreamControl,
    session: RelaySession,
    _tx: watch::Sender<RelayPath>,
    relay: Option<SocketAddr>,
) {
    hold_relay(control, session, relay).await;
}

/// The relayed connection that a supervisor watches.
struct Supervised {
    control: StreamControl,
    session: RelaySession,
    tx: watch::Sender<RelayPath>,
    relay: Option<SocketAddr>,
}

/// The direct path that it moves the stream to.
struct Direct {
    socket: UdxSocket,
    remote_id: u32,
    target: Target,
    learn: Option<Learn>,
}

/// Every step races the stream closing; a confirmed switch closes the relay and flips the path.
async fn supervise(relayed: Supervised, direct: Direct) {
    let Supervised {
        control,
        session,
        tx,
        relay,
    } = relayed;
    let Direct {
        socket,
        remote_id,
        target,
        learn,
    } = direct;
    let closed = control.closed();
    tokio::pin!(closed);
    let switched = tokio::select! {
        _ = &mut closed => return session.close().await,
        _ = relay_gone(&control, relay, session.ended()) => return session.close().await,
        done = switch(&control, socket.clone(), remote_id, target) => done,
    };
    let Some((addr, socket)) = switched else {
        tokio::select! {
            _ = &mut closed => {}
            _ = relay_gone(&control, relay, session.ended()) => {}
        }
        return session.close().await;
    };
    // Held before the path turns direct; the lease lives as long as the stream.
    let lease = learn.as_ref().and_then(|l| l.hold(&socket));
    session.close().await;
    tx.send_replace(RelayPath::Direct);
    if let Some(learn) = learn.filter(|_| lease.is_some()) {
        tokio::select! {
            _ = &mut closed => return,
            _ = learn.route(socket.clone(), addr) => {}
        }
    }
    // The direct socket's receive loop stops with its last handle: hold it while the stream is alive.
    closed.await;
    drop(socket);
}

/// Move the stream, tell the peer, wait for its first direct packet, confirm back. The result is
/// the address the stream moved to and its socket; `None`: stay on the relay.
async fn switch(
    control: &StreamControl,
    socket: UdxSocket,
    id: u32,
    target: Target,
) -> Option<(SocketAddr, UdxSocket)> {
    let (addr, socket) = target.reached(socket).await?;
    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", %addr, id, "upgrade: moving the stream to the direct path");
    // Armed before the change: the peer's direct message can beat our own confirmation.
    let direct = control.await_direct();
    let changed = match control.change_remote(&socket, id, addr) {
        Ok(changed) => changed,
        Err(e) => {
            tracing::debug!(target: "peeroxide_dht::hyperdht::relay", "change_remote failed: {e}");
            return None;
        }
    };
    if changed.await.is_err() {
        tracing::debug!(target: "peeroxide_dht::hyperdht::relay", "upgrade: change_remote not confirmed");
        return None;
    }
    if !matches!(control.try_send_message(&[]), Ok(true)) {
        tracing::debug!(target: "peeroxide_dht::hyperdht::relay", "upgrade: MESSAGE not sent");
        return None;
    }
    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", "upgrade: MESSAGE sent, waiting for the peer");
    let ok = direct.await.is_ok();
    // The peer waits for a packet that comes after its own switch: the packet that made us
    // switch (the server's trigger) does not count for it, so answer the proof with a confirmation.
    if ok {
        let _ = control.try_send_message(&[]);
    }
    tracing::debug!(target: "peeroxide_dht::hyperdht::relay", ok, "upgrade: direct path wait finished");
    ok.then_some((addr, socket))
}

#[cfg(test)]
#[path = "upgrade_tests.rs"]
mod tests;
