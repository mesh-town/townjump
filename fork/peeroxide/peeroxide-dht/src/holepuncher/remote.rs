//! What a [`Holepuncher`] knows about the addresses of the peer, and which of them get
//! random probes.

use super::{Holepuncher, RemoteAddress};
use crate::hyperdht::lan_pick::is_public_host;
use crate::hyperdht_messages::FIREWALL_RANDOM;
use crate::messages::Ipv4Peer;

/// The most unverified hosts that get probes. Each one gets as many as a verified host: with
/// fewer, a punch often lasts longer than its deadline.
const UNVERIFIED_HOSTS: usize = 2;
/// The most verified hosts that get probes. A relay reports the verified host, so a bad relay
/// could add one in each round.
const VERIFIED_HOSTS: usize = 2;

impl Holepuncher {
    pub fn update_remote(
        &mut self,
        punching: bool,
        firewall: u64,
        addresses: &[Ipv4Peer],
        verified_host: Option<&str>,
    ) {
        let mut remote: Vec<RemoteAddress> = addresses
            .iter()
            .map(|a| RemoteAddress {
                host: a.host.clone(),
                port: a.port,
                verified: verified_host == Some(a.host.as_str()) || self.is_verified(&a.host),
            })
            .collect();
        if firewall >= FIREWALL_RANDOM {
            self.add_unnamed_verified(&mut remote, verified_host);
        }
        self.remote_firewall = firewall;
        self.remote_addresses = remote;
        self.remote_holepunching = punching;
    }

    /// A random NAT can name a host other than the one that was verified. A random probe needs
    /// no port, so the verified host goes into the list with port 0. The host of this round
    /// comes first, then the ones known before.
    fn add_unnamed_verified(&self, remote: &mut Vec<RemoteAddress>, verified_host: Option<&str>) {
        let known = self.remote_addresses.iter().filter(|a| a.verified);
        let unnamed = verified_host
            .into_iter()
            .chain(known.map(|a| a.host.as_str()))
            .filter(|host| remote.iter().all(|a| a.host != *host));
        let added = unique_hosts(unnamed, VERIFIED_HOSTS);
        remote.extend(added.into_iter().map(|host| RemoteAddress {
            host: host.to_string(),
            port: 0,
            verified: true,
        }));
    }

    fn is_verified(&self, host: &str) -> bool {
        self.remote_addresses
            .iter()
            .any(|a| a.verified && a.host == host)
    }

    pub(super) fn first_verified_address(&self) -> Option<Ipv4Peer> {
        self.remote_addresses
            .iter()
            .find(|a| a.verified)
            .map(|a| Ipv4Peer {
                host: a.host.clone(),
                port: a.port,
            })
    }

    /// The hosts that get a random probe in each step.
    pub(super) fn probe_targets(&self) -> Vec<&str> {
        random_targets(&self.remote_addresses, |host| self.may_probe(host))
    }

    fn may_probe(&self, host: &str) -> bool {
        is_public_host(host) || self.is_test_peer(host)
    }

    #[cfg(not(test))]
    fn is_test_peer(&self, _host: &str) -> bool {
        false
    }

    #[cfg(test)]
    fn is_test_peer(&self, host: &str) -> bool {
        self.loopback_peer.is_some() && host == "127.0.0.1"
    }
}

/// At most two verified hosts, then at most two unverified ones that pass `may_probe`: the peer
/// chose these, so they must not point into a local network.
fn random_targets(addresses: &[RemoteAddress], may_probe: impl Fn(&str) -> bool) -> Vec<&str> {
    let hosts = |verified| {
        let chosen = addresses.iter().filter(move |a| a.verified == verified);
        chosen.map(|a| a.host.as_str())
    };
    let mut targets = unique_hosts(hosts(true), VERIFIED_HOSTS);
    let unverified = hosts(false).filter(|host| may_probe(host));
    targets.extend(unique_hosts(unverified, UNVERIFIED_HOSTS));
    targets
}

/// Up to `limit` different hosts, in the order given.
fn unique_hosts<'a>(hosts: impl Iterator<Item = &'a str>, limit: usize) -> Vec<&'a str> {
    let mut unique = Vec::new();
    for host in hosts {
        if unique.len() == limit {
            break;
        }
        if !unique.contains(&host) {
            unique.push(host);
        }
    }
    unique
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
