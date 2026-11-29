//! `Server::listen` dropped before its announce ended (the caller timed out): the server is
//! `Idle` again, a second `listen` works, and `close` still makes `listen` fail with `ServerClosed`.

use std::time::Duration;

use crate::hyperdht::HyperDhtError;
use crate::server::ServerOpts;
use crate::server::test_net::{cluster, key, node, start, within};

#[tokio::test]
async fn dropped_listen_returns_to_idle() {
    within(async {
        // given: a server whose first `listen` is dropped while its announce is still running
        let cl = cluster(3).await;
        let server = start(node(&cl, false).await, ServerOpts::default());
        let cut = tokio::time::timeout(Duration::ZERO, server.server.listen(key(1))).await;
        assert!(cut.is_err(), "the announce cannot be done at once");

        // when: it listens again
        let again = server.server.listen(key(1)).await;

        // then: it is not refused as already listening, and it is closable
        assert!(again.is_ok(), "got {again:?}");
        server.server.close().await.expect("close");
        let late = server.server.listen(key(1)).await;
        assert!(
            matches!(late, Err(HyperDhtError::ServerClosed)),
            "got {late:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn dropped_listen_after_close_still_reports_server_closed() {
    within(async {
        let cl = cluster(3).await;
        let server = start(node(&cl, false).await, ServerOpts::default());
        let cut = tokio::time::timeout(Duration::ZERO, server.server.listen(key(1))).await;
        assert!(cut.is_err(), "the announce cannot be done at once");
        server.server.close().await.expect("close");
        let late = server.server.listen(key(1)).await;
        assert!(
            matches!(late, Err(HyperDhtError::ServerClosed)),
            "got {late:?}"
        );
    })
    .await;
}
