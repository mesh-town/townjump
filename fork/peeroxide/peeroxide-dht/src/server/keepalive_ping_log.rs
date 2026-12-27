//! Test-only record of the keep-alive pings, by the port of the pinged node.

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// Port, time and whether the node answered.
static PINGS: Mutex<Vec<(u16, Instant, bool)>> = Mutex::new(Vec::new());

pub(super) fn record(port: u16, answered: bool) {
    let mut pings = PINGS.lock().unwrap_or_else(PoisonError::into_inner);
    pings.push((port, Instant::now(), answered));
}

pub(in crate::server) fn to(port: u16) -> Vec<(Instant, bool)> {
    let pings = PINGS.lock().unwrap_or_else(PoisonError::into_inner);
    pings
        .iter()
        .filter(|p| p.0 == port)
        .map(|p| (p.1, p.2))
        .collect()
}
