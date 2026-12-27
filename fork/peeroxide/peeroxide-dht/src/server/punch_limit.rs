//! The limit on random punches on the passive side (JS server.js:587-611).

use super::{PunchState, Round};
use crate::holepuncher::Holepuncher;
use crate::hyperdht_messages::{ERROR_TRY_LATER, HolepunchPayload};
use crate::server::reply::{abort_payload, round_payload};

impl PunchState {
    /// The client of this handshake, by the public key of the Noise handshake.
    pub(in crate::server) fn punch_for(&mut self, client: [u8; 32]) {
        if let Some(puncher) = self.puncher.as_mut() {
            puncher.punch_for(client);
        }
    }

    /// `false`: the client punches, the own NAT is random and other clients have all the places.
    pub(super) fn has_place(&mut self, remote_punching: bool) -> bool {
        !remote_punching
            || self
                .puncher
                .as_mut()
                .is_none_or(Holepuncher::reserve_random_place)
    }

    /// TRY_LATER, with no punch started. A client with a relay keeps the puzzle for its next try;
    /// without one the handshake is over.
    pub(super) fn try_later(
        &mut self,
        remote: &HolepunchPayload,
        token: Option<[u8; 32]>,
    ) -> Round {
        let payload = if self.relayed {
            let addresses = self.punch_addrs.clone();
            round_payload(
                ERROR_TRY_LATER,
                self.firewall,
                self.round,
                self.punching,
                addresses,
                token,
                remote.token,
            )
        } else {
            HolepunchPayload {
                error: ERROR_TRY_LATER,
                ..abort_payload(self.round)
            }
        };
        match self.seal(&payload) {
            Some(bytes) if self.relayed => Round::Reply {
                bytes,
                punching: false,
            },
            Some(bytes) => Round::Abort(bytes),
            None => Round::Silent,
        }
    }
}
