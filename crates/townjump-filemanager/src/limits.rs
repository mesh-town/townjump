// Deadlines and limits of one server (`--safe-mode` sets are much shorter), and the seam that replaces them in tests.
use std::time::Duration;

pub(crate) const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// `--safe-mode`: headers of every request (counted from the connect for the first one).
pub(crate) const SAFE_HEADERS_TIMEOUT: Duration = Duration::from_secs(10);
/// `--safe-mode`: a request body or a drained body may stay silent this long.
pub(crate) const SAFE_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// `--safe-mode`: ceiling for a whole request body (a slow upload of 10 MiB must fit).
pub(crate) const SAFE_BODY_TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
/// `--safe-mode`: a failed login holds the server-wide login gate this long.
pub(crate) const SAFE_AUTH_FAIL_DELAY: Duration = Duration::from_secs(1);
/// `--safe-mode`: logins in the gate (the holder and the waiters) at most; the next one gets `429` at once.
pub(crate) const SAFE_AUTH_QUEUE: usize = 8;

/// `--safe-mode`: directory entries one request may read in all (a listing, folder sizes, the folder tree).
pub(crate) const SAFE_LISTING_ENTRIES: usize = 50_000;

/// Deadlines of one server. `idle` — longest silence while a body is read; `None` outside `--safe-mode`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Limits {
    pub headers: Duration,
    pub body_total: Duration,
    pub idle: Option<Duration>,
    /// Pause before a 401 for a wrong password; zero outside `--safe-mode`.
    pub auth_fail_delay: Duration,
    /// Entries one request may read from directories; `usize::MAX` (not used) outside `--safe-mode`.
    pub listing_entries: usize,
}

impl Limits {
    pub(crate) fn plain() -> Limits {
        Limits {
            headers: HEADERS_TIMEOUT,
            body_total: REQUEST_TIMEOUT,
            idle: None,
            auth_fail_delay: Duration::ZERO,
            listing_entries: usize::MAX,
        }
    }

    pub(crate) fn safe() -> Limits {
        Limits {
            headers: SAFE_HEADERS_TIMEOUT,
            body_total: SAFE_BODY_TOTAL_TIMEOUT,
            idle: Some(SAFE_BODY_IDLE_TIMEOUT),
            auth_fail_delay: SAFE_AUTH_FAIL_DELAY,
            listing_entries: SAFE_LISTING_ENTRIES,
        }
    }
}

/// Test seam: replaces the `--safe-mode` deadlines of one server (`Filemanager::set_safe_timeouts`).
#[derive(Clone, Copy, Debug)]
pub struct SafeTimeouts {
    pub headers: Duration,
    pub idle: Duration,
    pub total: Duration,
    pub auth_fail_delay: Duration,
}

impl Default for SafeTimeouts {
    fn default() -> Self {
        SafeTimeouts {
            headers: SAFE_HEADERS_TIMEOUT,
            idle: SAFE_BODY_IDLE_TIMEOUT,
            total: SAFE_BODY_TOTAL_TIMEOUT,
            auth_fail_delay: SAFE_AUTH_FAIL_DELAY,
        }
    }
}
