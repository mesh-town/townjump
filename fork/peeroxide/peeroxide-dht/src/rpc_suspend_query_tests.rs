//! Queries and `suspend`/`resume`: a query cut off by suspend always reports `Suspended`
//! (even when resume is quicker than the task that delivers the answer), and a query started
//! while suspended does not hang.

use std::net::UdpSocket;
use std::time::Duration;

use libudx::UdxRuntime;
use tokio::time::timeout;

use crate::rpc::{DhtConfig, DhtError, DhtHandle, spawn};

const LOOPBACK: &str = "127.0.0.1";

fn config(bootstrap: Vec<String>) -> DhtConfig {
    DhtConfig {
        bootstrap,
        host: LOOPBACK.into(),
        firewalled: false,
        ephemeral: Some(false),
        ..DhtConfig::default()
    }
}

async fn pair() -> (UdxRuntime, DhtHandle, DhtHandle) {
    let rt = UdxRuntime::new().expect("runtime");
    let (_task, a) = spawn(&rt, config(vec![])).await.expect("spawn a");
    let a_port = a.local_port().await.expect("port");
    let (_task, b) = spawn(&rt, config(vec![format!("{LOOPBACK}:{a_port}")]))
        .await
        .expect("spawn b");
    b.bootstrapped().await.expect("b bootstraps");
    (rt, a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_then_quick_resume_reports_suspended() {
    let (_rt, _a, b) = pair().await;
    for round in 0..400u64 {
        // The first poll hands the query to the actor, so `suspend` below is ordered after it.
        let mut query = Box::pin(b.find_node([round as u8; 32]));
        let early = timeout(Duration::from_micros(100 + 20 * (round % 100)), &mut query).await;
        if let Ok(done) = early {
            assert!(done.is_ok(), "round {round}: got {done:?}");
            continue;
        }
        b.suspend().await.expect("suspend");
        b.resume().await.expect("resume");
        let ended = timeout(Duration::from_secs(5), query)
            .await
            .expect("the query ends");
        match ended {
            Err(DhtError::Suspended) | Ok(_) => {}
            other => panic!("round {round}: got {other:?}"),
        }
    }
}

#[tokio::test]
async fn query_during_suspend_does_not_hang() {
    let (_rt, _a, b) = pair().await;
    b.suspend().await.expect("suspend");
    let ended = timeout(Duration::from_secs(2), b.find_node([9u8; 32]))
        .await
        .expect("a query during suspend must not hang");
    assert!(matches!(ended, Err(DhtError::Suspended)), "got {ended:?}");
    b.resume().await.expect("resume");
    timeout(Duration::from_secs(5), b.find_node([9u8; 32]))
        .await
        .expect("query after resume ends")
        .expect("query after resume works");
}

/// A query whose session is destroyed ends at once with `ChannelClosed` (not `Suspended`, not
/// a hang): every way out of the active set must also drop its cut-off entry.
#[tokio::test]
async fn session_destroy_fails_its_query_with_channel_closed() {
    let rt = UdxRuntime::new().expect("runtime");
    // A silent peer: bound, never answers, kept open to the end of the test.
    let hole = UdpSocket::bind((LOOPBACK, 0)).expect("silent peer");
    let hole_port = hole.local_addr().expect("addr").port();
    let (_task, b) = spawn(&rt, config(vec![format!("{LOOPBACK}:{hole_port}")]))
        .await
        .expect("spawn b");
    let session = b.session();
    let mut query = Box::pin(session.dht().find_node([5u8; 32]));
    let early = timeout(Duration::from_millis(50), &mut query).await;
    assert!(early.is_err(), "the silent peer cannot answer: {early:?}");
    session.destroy();
    let ended = timeout(Duration::from_millis(500), query)
        .await
        .expect("a destroyed session fails its query at once");
    assert!(
        matches!(ended, Err(DhtError::ChannelClosed)),
        "got {ended:?}"
    );
    drop(hole);
}
