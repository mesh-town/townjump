use std::future::Future;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::hyperdht::{HyperDhtHandle, PeerConnection};
use crate::messages::Ipv4Peer;

/// Echo server: writes back everything it reads until the peer shuts down.
pub(in crate::server) async fn echo(mut conn: PeerConnection) {
    while let Ok(Some(data)) = conn.stream.read().await {
        if conn.stream.write(&data).await.is_err() {
            return;
        }
    }
    let _ = conn.stream.shutdown().await;
}

/// Sends `bytes` in 64 KiB pieces, shuts down the write side, reads to the end
/// and returns the sha256 of everything received.
pub(in crate::server) async fn roundtrip(conn: PeerConnection, bytes: Vec<u8>) -> [u8; 32] {
    let (mut reader, mut writer) = conn.stream.into_split();
    let sender = tokio::spawn(async move {
        for chunk in bytes.chunks(64 * 1024) {
            writer.write(chunk).await.expect("client write");
        }
        writer.shutdown().await.expect("client shutdown");
    });
    let mut digest = Sha256::new();
    while let Some(data) = reader.read().await.expect("client read") {
        digest.update(&data);
    }
    sender.await.expect("sender task");
    digest.finalize().into()
}

/// sha256 of `bytes`.
pub(in crate::server) fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Port of the socket the node's DHT requests leave from (`server_socket`, the
/// address that relays see for this node).
pub(in crate::server) async fn primary_port(handle: &HyperDhtHandle) -> u16 {
    let socket = handle.server_socket().await.expect("server_socket");
    let socket = socket.expect("primary socket exists");
    socket.local_addr().await.expect("local_addr").port()
}

/// The node's own address as the relays see it (`remote_address()`), once the sample has settled
/// (polled every 50 ms for 5 s); panics otherwise.
pub(in crate::server) async fn settled_remote_address(handle: &HyperDhtHandle) -> Ipv4Peer {
    for _ in 0..100 {
        if let Ok(Some(address)) = handle.remote_address().await {
            return address;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("remote address did not settle in 5 s");
}

/// Runs a cluster test under the 60 s limit; panics on timeout.
pub(in crate::server) async fn within<F: Future>(test: F) -> F::Output {
    match tokio::time::timeout(Duration::from_secs(60), test).await {
        Ok(out) => out,
        Err(_) => panic!("cluster test timed out after 60 s"),
    }
}
