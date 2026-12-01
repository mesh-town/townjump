//! The share of a node's receive budget that one stream holds. It mirrors the stream's `unread` and `recv_buf_bytes`
//! into the shared counter and gives everything back when the stream is dropped.
use crate::native::recv_budget::RecvBudget;
use std::sync::Arc;

pub(super) struct RecvShare {
    budget: Arc<RecvBudget>,
    held: usize,
}

impl RecvShare {
    pub(super) fn new(budget: Arc<RecvBudget>) -> Self {
        Self { budget, held: 0 }
    }

    pub(super) fn budget(&self) -> &Arc<RecvBudget> {
        &self.budget
    }

    /// Bytes this stream holds now.
    pub(super) fn held(&self) -> usize {
        self.held
    }

    pub(super) fn add(&mut self, n: usize) {
        if self.held == 0 && n > 0 {
            self.budget.holder_add();
        }
        self.held += n;
        self.budget.add(n);
    }

    pub(super) fn sub(&mut self, n: usize) {
        let n = n.min(self.held);
        self.held -= n;
        if self.held == 0 && n > 0 {
            self.budget.holder_sub();
        }
        self.budget.sub(n);
    }

    /// Hands the held bytes to a share of another budget.
    pub(super) fn moved_to(mut self, budget: Arc<RecvBudget>) -> Self {
        let held = std::mem::take(&mut self.held);
        if held > 0 {
            self.budget.holder_sub();
        }
        self.budget.sub(held);
        let mut next = Self::new(budget);
        next.add(held);
        next
    }
}

impl Drop for RecvShare {
    fn drop(&mut self) {
        if self.held > 0 {
            self.budget.holder_sub();
        }
        self.budget.sub(self.held);
    }
}
