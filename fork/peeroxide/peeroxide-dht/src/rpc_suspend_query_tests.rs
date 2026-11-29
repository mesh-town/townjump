//! Queries and `suspend`/`resume`: a query cut off by suspend always reports `Suspended`
//! (even when resume is quicker than the task that delivers the answer), and a query started
//! while suspended does not hang.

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
    let mut cut_off = 0;
    for round in 0..100u64 {
        // The first poll hands the query to the actor, so `suspend` below is ordered after it.
        let mut query = Box::pin(b.find_node([round as u8; 32]));
        let early = timeout(Duration::from_micros(20 * (round % 10)), &mut query).await;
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
            Err(DhtError::Suspended) => cut_off += 1,
            Ok(_) => {}
            other => panic!("round {round}: got {other:?}"),
        }
    }
    assert!(
        cut_off > 0,
        "no round cut a query off: the test measured nothing"
    );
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
