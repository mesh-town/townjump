// One shared way to start a task whose result is `()`.
//
// Each call to `tokio::spawn` with a different future type builds its own copy of the task wrapper
// (header, vtable, state machine glue). Erasing the future type here means that wrapper is built once per crate.
// The cost is one heap allocation per task for the boxed future; tasks are long-lived, so this is not on a hot path.
// Tasks whose result is not `()` keep a plain `tokio::spawn`.

use std::future::Future;
use std::pin::Pin;

/// A future with its type erased. Its output is `()`.
pub(crate) type BoxUnit = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Erase the type of `fut`. Use it for `JoinSet::spawn` and `Handle::spawn`.
#[inline]
pub(crate) fn boxed<F>(fut: F) -> BoxUnit
where
    F: Future<Output = ()> + Send + 'static,
{
    Box::pin(fut)
}

/// Same as `tokio::spawn`, for a future whose output is `()`.
#[inline]
pub(crate) fn spawn_unit<F>(fut: F) -> tokio::task::JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(boxed(fut))
}
