//! Public event entry points: responses, timeouts, cycles, commit completion.

use super::*;

impl Query {
    /// Generate the initial set of requests to send.
    /// Call once after [`Query::add_from_table`] / [`Query::add_nodes`].
    pub(crate) fn poll_requests(&mut self) -> Vec<QueryRequest> {
        self.read_more()
    }

    /// Handle an IO response for a phase-1 TID belonging to this query.
    /// Returns additional requests to send (phase-1 or commit, plus DOWN_HINTs).
    pub(crate) fn on_response(&mut self, data: IoResponseData) -> Vec<QueryRequest> {
        if self.inflight > 0 {
            self.inflight -= 1;
        }

        let addr = format!("{}:{}", data.sent_to.host, data.sent_to.port);
        self.slow_addrs.remove(&addr);
        self.seen.insert(addr, SeenState::Done);

        if self.committing {
            return vec![];
        }

        if data.error == 0 {
            self.successes += 1;
        } else {
            self.errors += 1;
        }

        // Add to closest_replies if the peer proved its ID and it's closer.
        if data.error == 0 {
            if let Some(id) = data.from_id {
                if self.is_closer(&id) {
                    self.push_closest(values::reply_of(&data));
                }
            }
        }
        self.emit_value(&data);

        // Add suggested closer nodes.  Stop when one is not closer (JS break).
        let mut extra: Vec<QueryRequest> = Vec::new();
        for node in &data.closer_nodes {
            let node_id = peer_id(&node.host, node.port);
            if node_id == self.own_id {
                continue;
            }
            let qn = QueryNode {
                id: node_id,
                host: node.host.clone(),
                port: node.port,
            };
            let (should_break, hint) = self.add_pending_returning(qn, Some(data.from.clone()));
            if let Some(h) = hint {
                extra.push(h);
            }
            if should_break {
                break;
            }
        }

        // End initial slowdown once we have enough results.
        if !self.from_table && self.successes + self.errors >= self.concurrency as u32 {
            self.slowdown = false;
        }

        extra.extend(self.read_more());
        extra
    }

    /// Handle a timeout for a phase-1 TID belonging to this query.
    /// Returns DOWN_HINT requests plus next phase-1 requests.
    pub(crate) fn on_timeout(&mut self, to: &Ipv4Peer) -> Vec<QueryRequest> {
        let addr = format!("{}:{}", to.host, to.port);

        // Collect referrers before overwriting the state.
        let refs: Vec<Ipv4Peer> = match self.seen.get(&addr) {
            Some(SeenState::Pending(refs)) => refs.clone(),
            _ => vec![],
        };

        self.slow_addrs.remove(&addr);
        self.seen.insert(addr, SeenState::Down);

        // Build DOWN_HINT requests to each referrer.
        let mut requests: Vec<QueryRequest> = refs
            .iter()
            .filter_map(|referrer| make_down_hint(referrer, to))
            .collect();

        if self.inflight > 0 {
            self.inflight -= 1;
        }
        self.errors += 1;

        if !self.committing {
            requests.extend(self.read_more());
        }

        requests
    }

    /// Called when a commit-phase request completes (response or timeout).
    /// Returns `true` if the query is now fully finished.
    pub(crate) fn on_commit_done(&mut self) -> bool {
        if self.commit_inflight > 0 {
            self.commit_inflight -= 1;
        }
        if self.commit_inflight == 0 {
            self.finish_internal();
            return true;
        }
        false
    }

    /// Returns `true` if this query has completed and the result was sent.
    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    /// The first timer of a request to `to` expired: the address is considered slow, the search
    /// continues without it (js `oncycle` → `_slow++`). A retransmission or a foreign address gives `[]`.
    pub(crate) fn on_cycle(&mut self, to: &Ipv4Peer) -> Vec<QueryRequest> {
        let addr = format!("{}:{}", to.host, to.port);
        if !matches!(self.seen.get(&addr), Some(SeenState::Pending(_))) {
            return vec![];
        }
        if !self.slow_addrs.insert(addr) {
            return vec![];
        }
        self.read_more()
    }

    /// Number of slow requests among inflight.
    pub(crate) fn slow(&self) -> usize {
        self.slow_addrs.len()
    }
}
