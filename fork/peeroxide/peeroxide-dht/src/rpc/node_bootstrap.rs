// JS: dht-rpc/index.js
//! `impl DhtNode`: bootstrap top-up for queries (js `query.js` `_open`: bootstrap nodes join the queue
//! when it holds fewer than k nodes). Neighbours: `node_query` (user queries), `node_tick` (refresh).

use std::future::Future;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::query::{Pinger, Query, parse_bootstrap_str, resolve_bootstrap_nodes, silent_pinger};

use super::bootstrap_names::BootstrapNames;
use super::command::DhtCommand;
use super::node::DhtNode;

/// Result of one name-resolution round: each raw bootstrap string with its `ip:port` form, if it resolved.
pub(super) type ResolvedBootstrap = Vec<(String, Option<String>)>;

/// The `ip:port` of an `ip@host:port` string whose IP is valid; the start path uses it at once.
pub(super) fn suggested_addr(s: &str) -> Option<String> {
    let (host, port) = parse_bootstrap_str(s)?;
    let hinted = s[..s.rfind(':')?].contains('@');
    (hinted && host.parse::<std::net::IpAddr>().is_ok()).then(|| format!("{host}:{port}"))
}

/// Splits `raw` into resolved `ip:port` strings, the strings that did not resolve (kept for a retry)
/// and the host names that did resolve (kept to be resolved again later).
/// Strings without a valid port can never resolve and are dropped. The IP of an `ip@host` string joins
/// the list at once (start waits for no ping and no DNS); the first round of the running node checks it.
pub(super) async fn split_bootstrap(raw: &[String]) -> (Vec<String>, Vec<String>, BootstrapNames) {
    let (mut resolved, mut unresolved) = (Vec::new(), Vec::new());
    let mut names = BootstrapNames::default();
    let mut found_all = Vec::with_capacity(raw.len());
    for s in raw {
        if let Some(addr) = suggested_addr(s) {
            found_all.push((s.clone(), Some(addr)));
        } else {
            found_all.extend(resolve_each(std::slice::from_ref(s), silent_pinger()).await);
        }
    }
    for (s, found) in found_all {
        match found {
            Some(addr) => {
                if s == addr {
                    names.record_literal(&addr);
                } else {
                    names.record(&s, &addr);
                }
                resolved.push(addr)
            }
            None if parse_bootstrap_str(&s).is_some() => unresolved.push(s),
            None => {}
        }
    }
    (resolved, unresolved, names)
}

/// Upper bound for resolving ONE name; a hung `getaddrinfo` must not pin `bootstrap_resolving` forever.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);

async fn resolve_each(raw: &[String], ping: Pinger) -> ResolvedBootstrap {
    resolve_each_with(raw, RESOLVE_TIMEOUT, |s| {
        let ping = ping.clone();
        async move { resolve_bootstrap_nodes(&[s], &ping).await.pop() }
    })
    .await
}

/// A pinger that asks the node actor (through a weak sender, so it keeps no channel open) to ping.
// JS: dht-rpc/index.js `this.ping({ host: suggestedIP, port })`
pub(super) fn actor_pinger(tx: mpsc::WeakUnboundedSender<DhtCommand>) -> Pinger {
    std::sync::Arc::new(move |host, port| {
        let tx = tx.clone();
        Box::pin(async move {
            let Some(tx) = tx.upgrade() else { return false };
            let (reply_tx, rx) = tokio::sync::oneshot::channel();
            if tx
                .send(DhtCommand::Ping {
                    host,
                    port,
                    reply_tx,
                })
                .is_err()
            {
                return false;
            }
            matches!(rx.await, Ok(Ok(_)))
        })
    })
}

/// Resolves the names one by one; a name that takes longer than `limit` counts as unresolved.
pub(super) async fn resolve_each_with<F, Fut>(
    raw: &[String],
    limit: Duration,
    resolve: F,
) -> ResolvedBootstrap
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let mut out = Vec::with_capacity(raw.len());
    for s in raw {
        let found = tokio::time::timeout(limit, resolve(s.clone()))
            .await
            .ok()
            .flatten();
        out.push((s.clone(), found));
    }
    out
}

impl DhtNode {
    /// Parsed `host:port` pairs of the configured bootstrap nodes.
    pub(super) fn bootstrap_nodes(&self) -> Vec<(String, u16)> {
        self.config
            .bootstrap
            .iter()
            .filter_map(|s| parse_bootstrap_str(s))
            .collect()
    }

    /// Call right after `Query::add_from_table`: a short queue (e.g. an empty table) gets the bootstrap nodes;
    /// a full one leaves bootstrap and DNS alone (js `_open` returns before `_resolveBootstrapNodes`).
    /// Strings that failed to resolve earlier are resolved again in the background (js re-resolves per query).
    pub(super) fn top_up_from_bootstrap(&mut self, q: &mut Query) {
        if !q.is_sparse() {
            return;
        }
        q.add_nodes_if_sparse(&self.bootstrap_nodes());
        self.retry_unresolved_bootstrap();
    }

    /// Unresolved names and resolved ones older than `RERESOLVE_INTERVAL` are resolved in the background.
    /// At most one resolution runs at a time; the actor loop never waits for DNS.
    fn retry_unresolved_bootstrap(&mut self) {
        if self.bootstrap_resolving {
            return;
        }
        let mut raw = self.bootstrap_unresolved.clone();
        raw.extend(self.bootstrap_hinted.iter().cloned());
        raw.extend(self.bootstrap_names.due());
        raw.sort();
        raw.dedup();
        if raw.is_empty() {
            return;
        }
        self.bootstrap_resolving = true;
        let tx: mpsc::UnboundedSender<ResolvedBootstrap> = self.bootstrap_resolved_tx.clone();
        let ping = actor_pinger(self.cmd_tx_weak.clone());
        crate::spawn_unit::spawn_unit(async move {
            let _ = tx.send(resolve_each(&raw, ping).await);
        });
    }

    /// Resolved addresses join `config.bootstrap` (a changed address replaces the old one); a failed
    /// resolution of a known name keeps its old address. An empty table asks a new address right away.
    pub(super) fn handle_bootstrap_resolved(&mut self, done: ResolvedBootstrap) {
        self.bootstrap_resolving = false;
        let mut any = false;
        for (raw, found) in done {
            let Some(addr) = found else { continue };
            self.bootstrap_hinted.retain(|s| *s != raw);
            self.bootstrap_unresolved.retain(|s| *s != raw);
            any |= self.apply_resolved(&raw, addr);
        }
        let empty = self.table.lock().map(|t| t.is_empty()).unwrap_or(false);
        if any && empty && self.bootstrapped && !self.is_suspended() {
            self.run_refresh();
        }
    }
}

impl DhtNode {
    /// Stores one resolved name; true when its address is new.
    fn apply_resolved(&mut self, raw: &str, addr: String) -> bool {
        let old = if raw == addr {
            None
        } else {
            self.bootstrap_names.record(raw, &addr)
        };
        if old.as_deref() == Some(addr.as_str()) {
            return false;
        }
        let held = |old: &str| self.bootstrap_names.held_by_other(raw, old);
        if let Some(old) = old.filter(|o| !held(o)) {
            self.config.bootstrap.retain(|s| *s != old);
        }
        if !self.config.bootstrap.contains(&addr) {
            self.config.bootstrap.push(addr);
        }
        true
    }
}

#[cfg(test)]
#[path = "node_bootstrap_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "node_bootstrap_resolve_tests.rs"]
mod resolve_tests;

#[cfg(test)]
#[path = "node_bootstrap_rerun_tests.rs"]
mod rerun_tests;

#[cfg(test)]
#[path = "node_bootstrap_hint_tests.rs"]
mod hint_tests;
