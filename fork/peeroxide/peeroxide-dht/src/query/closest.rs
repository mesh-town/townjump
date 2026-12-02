//! Closest-replies set and pending-list bookkeeping.

use super::*;

impl Query {
    /// Returns `true` if `id` is closer to `target` than the farthest entry in
    /// `closest_replies`, or if the set is not yet full.
    pub(super) fn is_closer(&self, id: &NodeId) -> bool {
        if self.closest_replies.len() < self.k {
            return true;
        }
        let last = &self.closest_replies[self.closest_replies.len() - 1];
        match last.from_id {
            Some(last_id) => self.compare(id, &last_id) < 0,
            None => true,
        }
    }

    /// Signed XOR-distance comparison relative to `self.target`.
    ///
    /// Returns a negative number if `a` is closer, positive if `b` is closer,
    /// zero if equidistant.  Matches JS `_compare`.
    pub(crate) fn compare(&self, a: &NodeId, b: &NodeId) -> i32 {
        for i in 0..32 {
            if a[i] == b[i] {
                continue;
            }
            let t = self.target[i];
            return (t ^ a[i]) as i32 - (t ^ b[i]) as i32;
        }
        0
    }

    /// Insertion-sort `reply` into `closest_replies`, cap at K, dedup on
    /// distance==0.  Matches JS `_pushClosest`.
    pub(super) fn push_closest(&mut self, reply: QueryReply) {
        let m_id = match reply.from_id {
            Some(id) => id,
            None => return,
        };
        self.closest_replies.push(reply);
        let len = self.closest_replies.len();
        let mut i = len as isize - 2;
        while i >= 0 {
            let prev_id = match self.closest_replies[i as usize].from_id {
                Some(id) => id,
                None => break,
            };
            let cmp = self.compare(&prev_id, &m_id);
            if cmp < 0 {
                // prev is closer → m is already in the right position.
                break;
            }
            if cmp == 0 {
                // Duplicate distance — remove the newly appended copy.
                self.closest_replies.remove(i as usize + 1);
                return;
            }
            // prev is farther — bubble m up one more position.
            self.closest_replies.swap(i as usize, i as usize + 1);
            i -= 1;
        }
        if self.closest_replies.len() > self.k {
            self.closest_replies.pop();
        }
    }

    /// Add `node` to `pending`.
    ///
    /// Returns `(should_break, Option<DOWN_HINT request>)`.
    /// `should_break = true` means the node was not closer and the caller
    /// should stop processing more nodes from this response's closer_nodes list.
    pub(super) fn add_pending_returning(
        &mut self,
        node: QueryNode,
        referrer: Option<Ipv4Peer>,
    ) -> (bool, Option<QueryRequest>) {
        let addr = format!("{}:{}", node.host, node.port);
        let is_closer = self.is_closer(&node.id);

        match self.seen.get(&addr) {
            Some(SeenState::Done) => {
                return (!is_closer, None);
            }
            Some(SeenState::Down) => {
                let hint = if let Some(ref ref_node) = referrer {
                    make_down_hint(
                        ref_node,
                        &Ipv4Peer {
                            host: node.host,
                            port: node.port,
                        },
                    )
                } else {
                    None
                };
                return (!is_closer, hint);
            }
            Some(SeenState::Pending(_)) => {
                if let Some(ref_node) = referrer {
                    if let Some(SeenState::Pending(refs)) = self.seen.get_mut(&addr) {
                        refs.push(ref_node);
                    }
                }
                return (!is_closer, None);
            }
            None => {}
        }

        if !is_closer {
            return (true, None);
        }

        let refs = match referrer {
            Some(r) => vec![r],
            None => vec![],
        };
        self.seen.insert(addr, SeenState::Pending(refs));
        self.pending.push(node);
        (false, None)
    }

    /// Convenience wrapper that discards the `should_break` signal.
    pub(super) fn add_pending_impl(&mut self, node: QueryNode, referrer: Option<Ipv4Peer>) {
        let _ = self.add_pending_returning(node, referrer);
    }
}
