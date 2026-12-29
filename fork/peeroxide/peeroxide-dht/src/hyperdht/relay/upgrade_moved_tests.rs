//! The peer's first packet comes to another socket of the punch, not to the hooked one.

use super::super::super::Learn;
use super::*;
use crate::socket_pool::{SocketPool, UdxFrameSeen};
use tokio::sync::mpsc;

/// A socket that no stream uses; the receiver gets each UDX frame that comes to it.
async fn birthday_socket(p: &TestPeer) -> (UdxSocket, mpsc::UnboundedReceiver<UdxFrameSeen>) {
    let (tx, frames) = mpsc::unbounded_channel();
    let pool = SocketPool::new("127.0.0.1".into()).with_udx_frames(tx);
    let socket = pool.acquire(&p.rt).await.expect("socket").socket.clone();
    (socket, frames)
}

fn learn(p: &TestPeer) -> Option<Learn> {
    Some(Learn {
        dht: p.handle.dht().clone(),
        reuse: p.handle.reuse.clone(),
        key: [0xa1; 32],
    })
}

#[tokio::test]
async fn the_switch_takes_the_socket_that_the_peer_came_to() {
    let n = net().await;
    let (mut a, mut b) = sides(&n).await;
    let (other, mut frames) = birthday_socket(&n.b).await;
    let to = DirectSource::Punched {
        socket: a.second.clone(),
        addr: other.local_addr().await.expect("address"),
        remote_id: b.own_id,
    };
    let (tell, moved) = oneshot::channel();
    let hook = DirectSource::PathHook {
        socket: b.second.clone(),
        remote_id: a.own_id,
        moved,
    };
    let (sa, sb) = (a.session.take().unwrap(), b.session.take().unwrap());
    let lb = Upgrade::spawn(b.control.clone(), sb, hook, learn(&n.b));
    let la = Upgrade::spawn(a.control.clone(), sa, to, None);

    let seen = tokio::time::timeout(Duration::from_secs(5), frames.recv()).await;
    let seen = seen.expect("a frame in 5 s").expect("open");
    assert_eq!(seen.addr, a.second_addr);
    let news = Moved {
        socket: seen.socket,
        addr: seen.addr,
    };
    assert!(tell.send(news).is_ok(), "the switch waits for the news");

    let limit = Duration::from_secs(10);
    let direct = tokio::join!(
        tokio::time::timeout(limit, becomes_direct(la.path())),
        tokio::time::timeout(limit, becomes_direct(lb.path())),
    );
    assert!(matches!(direct, (Ok(true), Ok(true))), "{direct:?}");
    let reuse = &n.b.handle.reuse;
    assert!(reuse.is_held(&other), "the socket of the path is held");
    assert!(!reuse.is_held(&b.second));
    let (there, back) = (bytes(5), bytes(6));
    let got = transfer(&a, &mut b, &there).await;
    assert_eq!(got, Sha256::digest(&there).to_vec());
    let got = transfer(&b, &mut a, &back).await;
    assert_eq!(got, Sha256::digest(&back).to_vec());
}

#[tokio::test]
async fn the_hook_still_works_when_no_news_can_come() {
    let n = net().await;
    let (mut a, mut b) = sides(&n).await;
    let to = DirectSource::Punched {
        socket: a.second.clone(),
        addr: b.second_addr,
        remote_id: b.own_id,
    };
    let hook = DirectSource::PathHook {
        socket: b.second.clone(),
        remote_id: a.own_id,
        moved: oneshot::channel().1,
    };
    // The stream answers on the second socket only when a hook lets a stranger in.
    (b.stream)
        .set_firewall_hook(&b.second, a.own_id, |_, _, _| true)
        .ok();
    let (sa, sb) = (a.session.take().unwrap(), b.session.take().unwrap());
    let lb = Upgrade::spawn(b.control.clone(), sb, hook, None);
    let _la = Upgrade::spawn(a.control.clone(), sa, to, None);
    let limit = Duration::from_secs(10);
    let direct = tokio::time::timeout(limit, becomes_direct(lb.path())).await;
    assert!(matches!(direct, Ok(true)), "{direct:?}");
}
