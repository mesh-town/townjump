//! The hosts that [`crate::nat::Nat`] reports.

use super::*;

fn peer(host: &str, port: u16) -> Ipv4Peer {
    Ipv4Peer {
        host: host.into(),
        port,
    }
}

/// A firewalled NAT after one sample from each of four DHT nodes.
fn sampled(seen: [(&str, u16); 4]) -> Nat {
    let mut nat = Nat::new(true);
    for (from, (host, port)) in (1u16..).zip(seen) {
        nat.add(&peer(host, port), &peer("10.0.0.1", from));
    }
    nat
}

#[test]
fn random_nat_reports_every_host() {
    let (a, b) = ("1.2.3.4", "5.6.7.8");
    let nat = sampled([(b, 6000), (a, 5000), (a, 5001), (a, 5002)]);
    assert_eq!(nat.firewall, FIREWALL_RANDOM);
    assert_eq!(nat.addresses, Some(vec![peer(a, 0), peer(b, 0)]));

    let nat = sampled([(b, 6000), (a, 5000), (a, 5000), (a, 5000)]);
    assert_eq!(nat.firewall, FIREWALL_CONSISTENT);
    assert_eq!(nat.addresses, Some(vec![peer(a, 5000), peer(b, 6000)]));
}
