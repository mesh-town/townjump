//! Query driver: `read_more`, `flush` and finishing.

use super::*;

impl Query {
    // ── Private helpers ───────────────────────────────────────────────────────

    /// The search may finish: nothing is in flight, or all in-flight requests are slow
    /// and the K closest replies are already there (js `_readMore`).
    pub(super) fn can_finish(&self) -> bool {
        self.inflight == 0 || (self.slow() == self.inflight && self.closest_replies.len() >= self.k)
    }

    /// Core "read more" driver — mirrors JS `_readMore()`.
    pub(super) fn read_more(&mut self) -> Vec<QueryRequest> {
        if self.finished || self.committing {
            return vec![];
        }

        // Effective concurrency: in slowdown mode at most 3; slow
        // requests do not take slots (js `concurrency + _slow`).
        let base = if self.slowdown {
            3_usize.min(self.concurrency)
        } else {
            self.concurrency
        };
        let effective_concurrency = base + self.slow();

        let mut requests = Vec::new();

        while self.inflight < effective_concurrency && !self.pending.is_empty() {
            let next = match self.pending.pop() {
                Some(n) => n,
                None => break,
            };
            // Skip nodes that are no longer in the closer set.
            if !self.is_closer(&next.id) {
                continue;
            }
            self.inflight += 1;
            requests.push(QueryRequest::Query(RequestParams {
                to: Ipv4Peer {
                    host: next.host,
                    port: next.port,
                },
                token: None,
                internal: self.internal,
                command: self.command,
                target: Some(self.target),
                value: self.value.clone(),
                timeout_ms: None,
                retries: None,
                node_id: Some(next.id),
            }));
        }

        // Start initial slowdown: wait for some results before going broad.
        if !self.from_table && self.successes == 0 && self.errors == 0 {
            self.slowdown = true;
        }

        if !self.pending.is_empty() {
            return requests;
        }

        // All pending drained — check finish condition.
        if self.can_finish() {
            // Fallback: if we got very few successes and haven't queried the
            // routing table yet, try populating from it.
            if !self.from_table && self.successes < self.k as u32 / 4 {
                self.add_from_table();
                if !self.pending.is_empty() {
                    requests.extend(self.read_more());
                    return requests;
                }
            }
            let flush_reqs = self.flush();
            requests.extend(flush_reqs);
        }

        requests
    }

    /// Transition to the flush / commit phase.  Mirrors JS `_flush()`.
    pub(super) fn flush(&mut self) -> Vec<QueryRequest> {
        if self.committing {
            return vec![];
        }
        self.committing = true;

        if !self.commit {
            self.finish_internal();
            return vec![];
        }

        // Phase-2: re-request the closest nodes that have a valid token.
        let commit_params: Vec<RequestParams> = self
            .closest_replies
            .iter()
            .filter_map(|reply| {
                reply.token.map(|token| RequestParams {
                    to: reply.from.clone(),
                    token: Some(token),
                    internal: self.internal,
                    command: self.command,
                    target: Some(self.target),
                    value: self.value.clone(),
                    timeout_ms: None,
                    retries: None,
                    node_id: reply.from_id,
                })
            })
            .collect();

        self.commit_inflight = commit_params.len();

        if self.commit_inflight == 0 {
            // No closest nodes had tokens — finish immediately.
            self.finish_internal();
            return vec![];
        }

        commit_params
            .into_iter()
            .map(QueryRequest::Commit)
            .collect()
    }

    /// Mark the query as done and deliver the result via the oneshot channel.
    pub(super) fn finish_internal(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.values_tx = None;
        if let Some(tx) = self.result_tx.take() {
            let _ = tx.send(QueryResult {
                closest_replies: self.closest_replies.clone(),
                successes: self.successes,
                errors: self.errors,
            });
        }
    }
}
