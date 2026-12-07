//! Free helpers: DOWN_HINT encoding and bootstrap-string parsing.

use std::future::Future;
use std::pin::Pin;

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

/// Pings `host:port` with the node's own request settings; true when the node answered.
pub(crate) type Pinger =
    Arc<dyn Fn(String, u16) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// A pinger for the start path, where no node runs yet: nothing answers.
pub(crate) fn silent_pinger() -> Pinger {
    Arc::new(|_, _| Box::pin(async { false }))
}

/// Resolve bootstrap strings to `ip:port` form.
///
/// For `ip@host:port`, pings `ip:port` first; a node that answers gives the `ip`, a silent one
/// sends the resolution to the host name (async DNS). Other entries are an IP or a name.
// JS: dht-rpc/index.js `_resolveBootstrapNodes`
pub(crate) async fn resolve_bootstrap_nodes(raw: &[String], ping: &Pinger) -> Vec<String> {
    let mut resolved = Vec::with_capacity(raw.len());
    for s in raw {
        if let Some((host, port)) = resolve_one_bootstrap(s, ping).await {
            resolved.push(format!("{host}:{port}"));
        }
    }
    resolved
}

async fn resolve_one_bootstrap(s: &str, ping: &Pinger) -> Option<(String, u16)> {
    let last_colon = s.rfind(':')?;
    let host_part = &s[..last_colon];
    let port: u16 = s[last_colon + 1..].parse().ok()?;

    let Some(at_pos) = host_part.find('@') else {
        if host_part.parse::<std::net::IpAddr>().is_ok() {
            return Some((host_part.to_string(), port));
        }
        return dns_resolve(host_part, port).await;
    };
    let ip = &host_part[..at_pos];
    if ip.parse::<std::net::IpAddr>().is_ok() && ping(ip.to_string(), port).await {
        return Some((ip.to_string(), port));
    }
    dns_resolve(&host_part[at_pos + 1..], port).await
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
