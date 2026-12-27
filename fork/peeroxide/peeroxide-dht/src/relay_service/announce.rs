// JS: hyperdht/lib/server.js (`listen`)
//! The announced relay: the control-connection server listens with `Server::listen`, which announces
//! the key, pings the nodes that hold the record and announces again (`server::keepalive`).

use std::sync::Arc;
use std::time::Duration;

use crate::hyperdht::{HyperDhtError, KeyPair};
use crate::server::Server;

/// Pause before the next try when the first announce failed.
pub(super) const ANNOUNCE_RETRY: Duration = Duration::from_secs(10);

/// Stops the pings of the server when the task is dropped: the server itself lives as long as the
/// service handle, but the pings must end with the other tasks (also when the node dies).
struct StopPings(Arc<Server>);

impl Drop for StopPings {
    fn drop(&mut self) {
        self.0.stop_refresh();
    }
}

/// Make `server` listen on `key_pair`, try again every `retry` while the announce fails, then
/// hold the pings until the service stops.
pub(super) async fn announce(server: Arc<Server>, key_pair: KeyPair, retry: Duration) {
    let server = StopPings(server);
    listen_until_announced(&server.0, key_pair, retry).await;
    std::future::pending::<()>().await;
}

async fn listen_until_announced(server: &Server, key_pair: KeyPair, retry: Duration) {
    loop {
        match server.listen(key_pair.clone()).await {
            Ok(()) | Err(HyperDhtError::ServerClosed | HyperDhtError::AlreadyListening) => return,
            Err(e) => tracing::warn!(err = %e, "relay: announce failed"),
        }
        tokio::time::sleep(retry).await;
    }
}

#[cfg(test)]
#[path = "announce_tests.rs"]
mod tests;
