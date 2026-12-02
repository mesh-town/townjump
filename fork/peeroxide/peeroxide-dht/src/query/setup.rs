//! Query construction and node intake (`new`, `add_*`, `has_seen`).

use super::*;

impl Query {
    /// Create a new iterative query.
    ///
    /// Pass `retries = u32::MAX` to use the default (5 for queries, 3 for
    /// DOWN_HINT).  The routing table reference is used for the fallback
    /// `add_from_table` path.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: u64,
        target: NodeId,
        internal: bool,
        command: u64,
        value: Option<Vec<u8>>,
        concurrency: usize,
        commit: bool,
        result_tx: oneshot::Sender<QueryResult>,
        table: Arc<Mutex<RoutingTable>>,
        own_id: NodeId,
    ) -> Self {
        Self {
            id,
            target,
            internal,
            command,
            value,
            k: K,
            concurrency,
            commit,
            inflight: 0,
            slowdown: false,
            successes: 0,
            errors: 0,
            from_table: false,
            committing: false,
            commit_inflight: 0,
            seen: HashMap::new(),
            slow_addrs: HashSet::new(),
            pending: Vec::new(),
            closest_replies: Vec::new(),
            finished: false,
            result_tx: Some(result_tx),
            table,
            own_id,
            session: None,
            values_tx: None,
        }
    }

    /// Populate the pending list from the routing table's closest nodes.
    pub(crate) fn add_from_table(&mut self) {
        if self.pending.len() >= self.k {
            return;
        }
        self.from_table = true;
        let need = self.k.saturating_sub(self.pending.len());
        let nodes = {
            let table = match self.table.lock() {
                Ok(t) => t,
                Err(_) => return,
            };
            table
                .closest(&self.target, need)
                .into_iter()
                .map(|n| QueryNode {
                    id: n.id,
                    host: n.host.clone(),
                    port: n.port,
                })
                .collect::<Vec<_>>()
        };
        for node in nodes {
            self.add_pending_impl(node, None);
        }
    }

    /// Add explicit nodes (e.g., bootstrap or user-supplied nodes) to pending.
    pub(crate) fn add_nodes(&mut self, nodes: &[(String, u16)]) {
        for (host, port) in nodes {
            let id = peer_id(host, *port);
            if id == self.own_id {
                continue;
            }
            self.add_pending_impl(
                QueryNode {
                    id,
                    host: host.clone(),
                    port: *port,
                },
                None,
            );
        }
    }

    /// The queue holds fewer than `k` nodes (js `_open`: `_pending.length < k`).
    pub(crate) fn is_sparse(&self) -> bool {
        self.pending.len() < self.k
    }

    /// Adds `nodes` only while fewer than `k` nodes wait in the queue (js `_open`: bootstrap top-up
    /// after `_addFromTable`). Addresses already queued or seen are not queued twice.
    pub(crate) fn add_nodes_if_sparse(&mut self, nodes: &[(String, u16)]) {
        if self.is_sparse() {
            self.add_nodes(nodes);
        }
    }

    /// Test probe: the query has queued or contacted `addr` (`host:port`).
    #[cfg(test)]
    pub(crate) fn has_seen(&self, addr: &str) -> bool {
        self.seen.contains_key(addr)
    }
}
