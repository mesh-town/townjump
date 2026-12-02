//! Free helpers: DOWN_HINT encoding and bootstrap-string parsing.

use super::*;

/// Encode an IPv4 peer as 6 bytes (4 IP + 2 port LE) for DOWN_HINT payloads.
pub(super) fn encode_ipv4_peer_6(peer: &Ipv4Peer) -> Option<Vec<u8>> {
    let addr = Ipv4Addr::from_str(&peer.host).ok()?;
    let mut out = Vec::with_capacity(6);
    out.extend_from_slice(&addr.octets());
    out.extend_from_slice(&peer.port.to_le_bytes());
    Some(out)
}

/// Build a DOWN_HINT `RequestParams` directed at `to`, encoding `down` as value.
pub(super) fn make_down_hint(to: &Ipv4Peer, down: &Ipv4Peer) -> Option<QueryRequest> {
    let value = encode_ipv4_peer_6(down)?;
    Some(QueryRequest::DownHint(RequestParams {
        to: to.clone(),
        token: None,
        internal: true,
        command: DOWN_HINT_CMD,
        target: None,
        value: Some(value),
        timeout_ms: None,
        retries: None,
        node_id: None,
    }))
}

pub(crate) fn parse_bootstrap_str(s: &str) -> Option<(String, u16)> {
    let last_colon = s.rfind(':')?;
    let host_part = &s[..last_colon];
    let port: u16 = s[last_colon + 1..].parse().ok()?;
    // Handle "suggestedIP@hostname" format — extract the IP before '@',
    // matching Node.js dht-rpc parseNode() behavior.
    let host = if let Some(at_pos) = host_part.find('@') {
        &host_part[..at_pos]
    } else {
        host_part
    };
    Some((host.to_string(), port))
}

/// Resolve bootstrap strings to `ip:port` form.
///
/// For each entry, tries the suggested IP (before `@`) first. If absent or
/// not a valid IP, falls back to async DNS resolution of the hostname.
pub(crate) async fn resolve_bootstrap_nodes(raw: &[String]) -> Vec<String> {
    let mut resolved = Vec::with_capacity(raw.len());
    for s in raw {
        if let Some((host, port)) = resolve_one_bootstrap(s).await {
            resolved.push(format!("{host}:{port}"));
        }
    }
    resolved
}

async fn resolve_one_bootstrap(s: &str) -> Option<(String, u16)> {
    let last_colon = s.rfind(':')?;
    let host_part = &s[..last_colon];
    let port: u16 = s[last_colon + 1..].parse().ok()?;

    if let Some(at_pos) = host_part.find('@') {
        let ip = &host_part[..at_pos];
        let hostname = &host_part[at_pos + 1..];

        if ip.parse::<std::net::IpAddr>().is_ok() {
            return Some((ip.to_string(), port));
        }

        dns_resolve(hostname, port).await
    } else if host_part.parse::<std::net::IpAddr>().is_ok() {
        Some((host_part.to_string(), port))
    } else {
        dns_resolve(host_part, port).await
    }
}

async fn dns_resolve(hostname: &str, port: u16) -> Option<(String, u16)> {
    match tokio::net::lookup_host(format!("{hostname}:{port}")).await {
        Ok(mut addrs) => {
            let addr = addrs.find(|a| a.is_ipv4()).or_else(|| addrs.next())?;
            tracing::debug!(%hostname, %addr, "resolved bootstrap node via DNS");
            Some((addr.ip().to_string(), addr.port()))
        }
        Err(e) => {
            tracing::warn!(%hostname, err = %e, "DNS resolution failed for bootstrap node");
            None
        }
    }
}
