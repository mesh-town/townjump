// JS: hyperdht/lib/connect.js (abort)
//! Tells the peer that the client gave up on a hole punch, also when the dial future is dropped.
//! Without this message the peer punches until its own window ends.

use crate::hyperdht_messages::PEER_HOLEPUNCH;
use crate::messages::Ipv4Peer;
use crate::router::Router;
use crate::rpc::{DhtHandle, UserRequestParams};
use crate::secure_payload::SecurePayload;
use crate::server::abort_payload;

/// Whether an unfinished punch tells the peer.
#[derive(Clone, Copy)]
pub(super) enum OnDrop {
    TellPeer,
    /// A dial over the local network runs beside the punch and uses the same slot of the peer: an
    /// abort would destroy the slot under it.
    StaySilent,
}

/// Armed from the `punching=true` request until the punch has an outcome the peer knows about.
/// A drop of an armed guard sends one PEER_HOLEPUNCH with `ERROR_ABORTED`.
pub(super) struct HangUp(Option<Notice>);

struct Notice {
    dht: DhtHandle,
    relay: Ipv4Peer,
    target: [u8; 32],
    value: Vec<u8>,
}

impl HangUp {
    /// `round` must be higher than the round of the punching request.
    pub(super) fn new(
        dht: &DhtHandle,
        relay: &Ipv4Peer,
        target: &[u8; 32],
        sp: &SecurePayload,
        hp_id: u64,
        round: u64,
        on_drop: OnDrop,
    ) -> Self {
        if matches!(on_drop, OnDrop::StaySilent) {
            return Self(None);
        }
        let value = sp
            .encrypt(&abort_payload(round))
            .ok()
            .and_then(|sealed| Router::encode_client_holepunch(hp_id, sealed, None).ok());
        Self(value.map(|value| Notice {
            // The session of the dial ends together with the dial and would cancel the request.
            dht: dht.outside_session(),
            relay: relay.clone(),
            target: *target,
            value,
        }))
    }

    /// There is nothing to tell: the peer connected, or it gave up first.
    pub(super) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for HangUp {
    fn drop(&mut self) {
        let Some(notice) = self.0.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            crate::spawn_unit::spawn_unit(notice.send());
        }
    }
}

impl Notice {
    /// One request through the node socket: the punch socket is closed by now. The reply is not used.
    async fn send(self) {
        let params = UserRequestParams {
            token: None,
            command: PEER_HOLEPUNCH,
            target: Some(self.target),
            value: Some(self.value),
            timeout_ms: None,
            retries: None,
        };
        let sent = self.dht.request(params, &self.relay.host, self.relay.port);
        if let Err(e) = sent.await {
            tracing::debug!(err = %e, "hang-up of the punch not confirmed");
        }
    }
}
