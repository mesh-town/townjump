// Port extension (absent in JS): `--safe-mode` login gate (count of logins inside, `429`).
use crate::http::response::{Body, Response};
use crate::limits::SAFE_AUTH_QUEUE;
use crate::opts::Config;
use crate::route::Outcome;
use std::sync::atomic::Ordering;

/// Counts a login in the gate; the count falls when the request ends or is dropped.
pub(crate) struct AuthSlot<'a>(&'a Config);

impl<'a> AuthSlot<'a> {
    pub(crate) fn take(cfg: &'a Config) -> Option<Self> {
        if cfg.auth_inside.fetch_add(1, Ordering::AcqRel) >= SAFE_AUTH_QUEUE {
            cfg.auth_inside.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(AuthSlot(cfg))
    }
}

impl Drop for AuthSlot<'_> {
    fn drop(&mut self) {
        self.0.auth_inside.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn too_many_logins() -> Outcome {
    let headers = vec![
        ("Retry-After".into(), "1".into()),
        ("Content-Type".into(), "text/plain".into()),
    ];
    Outcome::Reply(Response {
        status: 429,
        reason: None,
        headers,
        body: Body::Bytes(b"Too many login attempts.".to_vec()),
    })
}
