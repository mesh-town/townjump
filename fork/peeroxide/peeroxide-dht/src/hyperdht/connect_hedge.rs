//! The race between the route of an earlier connection and a fresh dial: the route gets a head
//! start of one second. No network here; `connect.rs` passes in both sides.

use std::future::Future;
use std::pin::{Pin, pin};
use std::time::Duration;

use crate::spawn_unit::spawn_unit;

/// How long a route runs alone; its request is sent again for the first time at the same moment.
const HEAD_START: Duration = Duration::from_secs(1);

/// A retry over a route; `None` means it made no connection.
pub(super) type Route<T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'static>>;

/// The first success of `route` and `dial`; `dial` is not polled until the route answers `None`
/// or `HEAD_START` passes. If both fail, the error of `dial` is returned.
///
/// A route that loses runs to its end in the background: it counts its own failure, and a late
/// success is dropped, which closes the connection at the peer. A request abandoned half way
/// would leave the peer with a connection that has no other side. Dropping this future drops the
/// route with it.
pub(super) async fn hedged<T: Send + 'static, E>(
    mut route: Route<T>,
    dial: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    if let Ok(answer) = tokio::time::timeout(HEAD_START, &mut route).await {
        return match answer {
            Some(won) => Ok(won),
            None => dial.await,
        };
    }
    let mut dial = pin!(dial);
    tokio::select! {
        biased;
        answer = &mut route => match answer {
            Some(won) => Ok(won),
            None => dial.await,
        },
        result = &mut dial => match result {
            Ok(won) => {
                spawn_unit(async move { drop(route.await) });
                Ok(won)
            }
            Err(e) => route.await.ok_or(e),
        },
    }
}

#[cfg(test)]
#[path = "connect_hedge_tests.rs"]
mod tests;
