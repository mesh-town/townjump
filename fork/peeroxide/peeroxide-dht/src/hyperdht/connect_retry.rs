// JS: hyperdht/lib/connect.js:findAndConnect (the loop over relay keys)
//! The walk over the relay keys of a `RelayThrough::List`: one whole attempt per key, the next key
//! only after our own relay aborted. One attempt is `connect_attempt` (`connect.rs`).

use libudx::UdxRuntime;

use super::connect_finish::AttemptError;
use super::relay::{RelayThrough, resolve};
use super::{ConnectOpts, HyperDhtError, HyperDhtHandle, KeyPair, PeerConnection};
use crate::messages::Ipv4Peer;

/// Index in a `RelayThrough::List` where this connect starts: random, fixed by tests.
#[cfg(test)]
fn relay_start(opts: &ConnectOpts) -> usize {
    opts.relay_start
        .unwrap_or_else(|| rand::random::<u32>() as usize)
}

#[cfg(not(test))]
fn relay_start(_opts: &ConnectOpts) -> usize {
    rand::random::<u32>() as usize
}

impl HyperDhtHandle {
    /// JS `connect.js:498-536`: the relay and token are chosen once per attempt. With several relay
    /// keys (`RelayThrough::List`) the next key gets a whole new attempt (handshake, token, pairing)
    /// only after our own relay aborted; any other failure, and the abort of the server's relay,
    /// end the connect.
    pub(super) async fn connect_candidates(
        &self,
        key_pair: &KeyPair,
        remote_public_key: [u8; 32],
        relay_addresses: &[Ipv4Peer],
        runtime: &UdxRuntime,
        opts: ConnectOpts,
    ) -> Result<PeerConnection, HyperDhtError> {
        // No keys — one attempt without a relay.
        let mut keys: Vec<Option<[u8; 32]>> = opts
            .relay_through
            .as_ref()
            .map(|rt| rt.candidates(relay_start(&opts)))
            .unwrap_or_default()
            .into_iter()
            .map(Some)
            .collect();
        if keys.is_empty() {
            keys.push(None);
        }
        let n = keys.len();
        for (i, key) in keys.into_iter().enumerate() {
            if i > 0 {
                // The node closed in the middle of the walk: `Destroyed`, not one more attempt.
                self.ensure_running()?;
            }
            let opts = ConnectOpts {
                relay_ask: key.and_then(|k| resolve(Some(&RelayThrough::Key(k)))),
                ..opts.clone()
            };
            let pk = remote_public_key;
            let attempt =
                self.connect_attempt(key_pair, pk, relay_addresses, runtime, &opts, i == 0);
            match attempt.await {
                Ok(conn) => return Ok(conn),
                Err(AttemptError::OwnRelayAborted) if i + 1 < n => {
                    let relay = key
                        .map(|k| {
                            k[..8]
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect::<String>()
                        })
                        .unwrap_or_default();
                    tracing::debug!(
                        attempt = i + 1,
                        of = n,
                        relay,
                        "connect: own relay aborted, next key"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(HyperDhtError::RelayAborted)
    }
}
