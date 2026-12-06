//! Picks the advertised remote address on one of our own subnets (LAN dial target).
//! Used by `finish_connection` when both peers share a public host.

use std::net::Ipv4Addr;

use crate::holepuncher::match_address;
use crate::messages::Ipv4Peer;

/// All IPv4 interfaces as `(ip, prefixlen)`; empty on enumeration error.
/// Loopback is kept: a remote advertising `127.x` (loopback clusters) stays the first choice.
pub(super) fn local_v4_nets() -> Vec<(Ipv4Addr, u8)> {
    let Ok(ifs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    ifs.into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some((v4.ip, v4.prefixlen)),
            _ => None,
        })
        .collect()
}

/// JS `bogon` `isPrivate` (IPv4): 10/8, 100.64/10, 127/8, 169.254/16, 172.16/12, 192.168/16.
/// Not an IPv4 literal: false.
pub(crate) fn is_lan_host(host: &str) -> bool {
    let Ok(ip) = host.parse::<Ipv4Addr>() else {
        return false;
    };
    let o = ip.octets();
    o[0] == 10
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || o[0] == 127
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
}

/// JS `bogon` `isReserved` (IPv4): 0/8, 192.0.0/24, 192.0.2/24, 198.18/15, 198.51.100/24,
/// 203.0.113/24, 224/4, 240/4 (this includes 255.255.255.255).
fn is_reserved_host(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0
        || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 224
}

/// Public = not a JS `bogon` address (neither private nor reserved), as `getFirstRemoteAddress`
/// uses it. Not an IPv4 literal: false.
pub(crate) fn is_public_host(host: &str) -> bool {
    host.parse::<Ipv4Addr>()
        .is_ok_and(|ip| !is_reserved_host(ip) && !is_lan_host(host))
}

fn same_net(a: Ipv4Addr, ip: Ipv4Addr, prefixlen: u8) -> bool {
    if prefixlen == 0 || prefixlen > 32 {
        return false;
    }
    let mask = u32::MAX << (32 - u32::from(prefixlen));
    u32::from(a) & mask == u32::from(ip) & mask
}

/// Our own non-loopback interface address (loopback stays valid for loopback clusters).
fn is_own_address(a: Ipv4Addr, nets: &[(Ipv4Addr, u8)]) -> bool {
    !a.is_loopback() && nets.iter().any(|&(ip, _)| ip == a)
}

fn is_lan_candidate(p: &Ipv4Peer, local_nets: &[(Ipv4Addr, u8)]) -> bool {
    let Ok(a) = p.host.parse::<Ipv4Addr>() else {
        return false;
    };
    is_lan_host(&p.host)
        && !is_own_address(a, local_nets)
        && local_nets.iter().any(|&(ip, len)| same_net(a, ip, len))
}

/// First advertised private address sharing a subnet with one of `local_nets`.
/// Our own interface addresses are skipped: default bridge addresses (docker0, virtual-machine bridges,
/// libvirt) repeat on every host, so such an advertised address is our bridge, not the peer.
pub(super) fn pick_lan_addr(
    advertised: &[Ipv4Peer],
    local_nets: &[(Ipv4Addr, u8)],
) -> Option<Ipv4Peer> {
    advertised
        .iter()
        .find(|p| is_lan_candidate(p, local_nets))
        .cloned()
}

/// JS `Holepuncher.matchAddress` over our own non-loopback interface addresses and the advertised
/// LAN addresses (without our own): the address sharing the most leading octets.
pub(super) fn pick_matched_addr(
    advertised: &[Ipv4Peer],
    local_nets: &[(Ipv4Addr, u8)],
) -> Option<Ipv4Peer> {
    let own: Vec<Ipv4Peer> = local_nets
        .iter()
        .filter(|(ip, _)| !ip.is_loopback())
        .map(|&(ip, _)| Ipv4Peer {
            host: ip.to_string(),
            port: 0,
        })
        .collect();
    let cands: Vec<Ipv4Peer> = advertised
        .iter()
        .filter(|p| {
            is_lan_host(&p.host)
                && p.host
                    .parse::<Ipv4Addr>()
                    .is_ok_and(|a| !is_own_address(a, local_nets))
        })
        .cloned()
        .collect();
    match_address(&own, &cands)
}

/// Dial target of a direct connect.
/// `direct_dial` (only `connect_to`): the address that answered the handshake, `server_address`.
/// Otherwise, same host: an address on our subnet, else the `matchAddress` pick, else the first
/// private, else the first public (not bogon) advertised one; not the same host: the first public advertised one. Last resort: `server_address`.
pub(super) fn pick_direct_address(
    direct_dial: bool,
    same_host: bool,
    addresses4: &[Ipv4Peer],
    server_address: &Ipv4Peer,
    local_nets: &[(Ipv4Addr, u8)],
) -> Ipv4Peer {
    if direct_dial {
        return server_address.clone();
    }
    let public = || addresses4.iter().find(|a| is_public_host(&a.host));
    let picked = if same_host {
        pick_lan_addr(addresses4, local_nets)
            .or_else(|| pick_matched_addr(addresses4, local_nets))
            .or_else(|| addresses4.iter().find(|a| is_lan_host(&a.host)).cloned())
            .or_else(|| public().cloned())
    } else {
        public().cloned()
    };
    picked.unwrap_or_else(|| server_address.clone())
}

#[cfg(test)]
#[path = "lan_pick_tests.rs"]
mod tests;
