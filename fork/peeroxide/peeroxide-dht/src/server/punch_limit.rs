//! The limit on random punches on the passive side (JS server.js:587-611).

use super::{PunchState, Round};
use crate::hyperdht_messages::{ERROR_TRY_LATER, HolepunchPayload};
use crate::server::reply::{abort_payload, round_payload};

impl PunchState {
    /// The client of this handshake, by the public key of the Noise handshake.
    pub(in crate::server) fn punch_for(&mut self, client: [u8; 32]) {
        if let Some(puncher) = self.puncher.as_mut() {
            self.caller = puncher.punch_for(client);
        }
    }

    /// The client reached us without a relay.
    pub(in crate::server) fn path_is_direct(&self) {
        if let Some(caller) = self.caller.as_ref() {
            caller.is_direct();
        }
    }

    /// The relay paired the client (`paired`) or did not.
    pub(in crate::server) fn relay_ended(&self, paired: bool) {
        if let Some(caller) = self.caller.as_ref() {
            caller.relay_ended(paired);
        }
    }

    /// The time of the connection ran out: a puzzle that started did not connect.
    pub(in crate::server) fn expired(&self) {
        if let (Some(caller), Some(began)) = (self.caller.as_ref(), self.began) {
            caller.punch_failed(began);
        }
    }

    fn relay_serves_idle(&self) -> bool {
        let named = self.relayed;
        let caller = self.caller.as_ref();
        caller.map_or(named, |c| c.relay_serves_idle(named))
    }

    /// `false`: the client punches and the punch must not start now.
    pub(super) fn has_place(&mut self, remote_punching: bool) -> bool {
        if !remote_punching {
            return true;
        }
        let by_relay = self.relay_serves_idle();
        let Some(puncher) = self.puncher.as_mut() else {
            return true;
        };
        // A node on the beat does not spend packets on a random punch: the relay serves the client.
        if self.on_beat && by_relay && puncher.a_nat_is_random() {
            tracing::debug!(reason = "idle", "server: random punch refused");
            return false;
        }
        puncher.reserve_random_place(self.relayed)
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
