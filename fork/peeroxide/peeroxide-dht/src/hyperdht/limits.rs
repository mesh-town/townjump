//! Node-wide limits of the UDX stream window, applied to every stream of the node.

use std::sync::Arc;

use libudx::{RecvBudget, UdxAsyncStream};

/// Limits applied to every UDX stream the node creates for a connection: outgoing, incoming and relayed.
/// `None` keeps the libudx default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamLimits {
    /// Largest receive window in bytes (`UdxAsyncStream::set_recv_window_max`; libudx floors it at 64 KiB).
    pub recv_window_max: Option<u32>,
    /// Largest send window in bytes (`UdxAsyncStream::set_send_window_max`).
    pub send_window_max: Option<u32>,
    /// Write threshold in bytes (`UdxAsyncStream::set_write_high_watermark`).
    pub write_high_watermark: Option<usize>,
    /// Receive memory of the whole node in bytes: the sum of the received and not yet read data of all its streams
    /// stays near it (`libudx::RecvBudget`). `None` — no budget. A budget turns the window rule on; the limit is soft.
    pub recv_budget: Option<u64>,
    /// Receive window rule: starts at 64 KiB; the window grows with the reader and by pressure; off by default.
    pub recv_window_auto: bool,
}

impl StreamLimits {
    /// Sets every knob that is `Some` on `stream`.
    pub fn apply(&self, stream: &UdxAsyncStream) {
        if let Some(bytes) = self.recv_window_max {
            stream.set_recv_window_max(bytes);
        }
        if let Some(bytes) = self.send_window_max {
            stream.set_send_window_max(bytes);
        }
        if let Some(bytes) = self.write_high_watermark {
            stream.set_write_high_watermark(bytes);
        }
    }
}

/// [`StreamLimits`] of a node with the node's one receive budget (`Arc`, so not `Copy`): every stream of the node
/// gets the same counter.
#[derive(Debug, Clone, Default)]
pub(crate) struct NodeLimits {
    pub(crate) limits: StreamLimits,
    budget: Option<Arc<RecvBudget>>,
}

impl NodeLimits {
    /// Creates the budget of the node when `limits.recv_budget` is set.
    pub(crate) fn new(limits: StreamLimits) -> Self {
        let budget = limits.recv_budget.map(|b| Arc::new(RecvBudget::new(b)));
        Self { limits, budget }
    }

    /// [`StreamLimits::apply`] plus the receive budget and the window rule.
    pub(crate) fn apply(&self, stream: &UdxAsyncStream) {
        self.limits.apply(stream);
        if let Some(budget) = &self.budget {
            stream.set_recv_budget(budget.clone());
        }
        if self.limits.recv_window_auto || self.limits.recv_budget.is_some() {
            stream.set_recv_window_auto(true);
        }
    }

    /// The node's budget, if any.
    #[cfg(test)]
    pub(crate) fn budget(&self) -> Option<&Arc<RecvBudget>> {
        self.budget.as_ref()
    }
}

#[cfg(test)]
#[path = "limits_tests.rs"]
mod tests;
