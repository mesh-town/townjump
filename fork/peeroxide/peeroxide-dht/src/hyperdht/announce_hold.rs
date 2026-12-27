//! Test-only stop of a server announce right after the first node accepted the record.

use std::sync::{Mutex, PoisonError};

use tokio::sync::oneshot;

/// The targets to hold, each with the channel that reports the hold.
static HOLDS: Mutex<Vec<([u8; 32], oneshot::Sender<()>)>> = Mutex::new(Vec::new());

/// Hold the next server announce of `target` for ever; the receiver fires when it stops there.
pub(crate) fn hold(target: [u8; 32]) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    let mut holds = HOLDS.lock().unwrap_or_else(PoisonError::into_inner);
    holds.push((target, tx));
    rx
}

fn take(target: &[u8; 32]) -> Option<oneshot::Sender<()>> {
    let mut holds = HOLDS.lock().unwrap_or_else(PoisonError::into_inner);
    let at = holds.iter().position(|(held, _)| held == target)?;
    Some(holds.swap_remove(at).1)
}

/// Never returns when `target` is held; the caller ends the announce by dropping it.
pub(super) async fn after_accept(target: &[u8; 32]) {
    if let Some(reached) = take(target) {
        let _ = reached.send(());
        std::future::pending::<()>().await;
    }
}
