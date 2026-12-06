//! `HyperDhtHandle::connect_to`: a direct handshake with a peer at a known address.

use libudx::UdxRuntime;

use crate::messages::Ipv4Peer;
use crate::rpc::Session;

use super::config::ConnectOpts;
use super::connection::PeerConnection;
use super::handle::HyperDhtHandle;
use super::keypair::KeyPair;
use super::types::HyperDhtError;

impl HyperDhtHandle {
    /// Connect directly to a peer at a known address, bypassing DHT routing.
    ///
    /// Sends a PEER_HANDSHAKE directly to `target_addr` for `remote_public_key`.
    /// Useful when the target's address is already known (e.g. from prior
    /// configuration or out-of-band exchange), avoiding the FIND_NODE phase
    /// that requires the target to be well-propagated in the DHT.
    pub async fn connect_to(
        &self,
        key_pair: &KeyPair,
        remote_public_key: [u8; 32],
        target_addr: std::net::SocketAddr,
        runtime: &UdxRuntime,
    ) -> Result<PeerConnection, HyperDhtError> {
        self.ensure_running()?;
        let relay = Ipv4Peer {
            host: target_addr.ip().to_string(),
            port: target_addr.port(),
        };
        let session = self.dht.session();
        self.in_session(&session)
            .connect_through_node(
                &session,
                key_pair,
                &remote_public_key,
                &relay,
                runtime,
                &ConnectOpts::default(),
            )
            .await
    }

    async fn connect_through_node(
        &self,
        session: &Session,
        key_pair: &KeyPair,
        remote_public_key: &[u8; 32],
        relay: &Ipv4Peer,
        runtime: &UdxRuntime,
        opts: &ConnectOpts,
    ) -> Result<PeerConnection, HyperDhtError> {
        let mut handshaken = self
            .handshake_through_node(key_pair, remote_public_key, relay, None, opts)
            .await?;
        handshaken.direct_dial = true;
        // JS `connect.js:547`: the session's other requests stop; it stays usable.
        session.destroy();
        self.finish_connection(handshaken, key_pair, remote_public_key, runtime, opts)
            .await
    }
}
