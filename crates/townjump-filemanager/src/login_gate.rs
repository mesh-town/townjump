// Port extension (absent in JS): `--safe-mode` login gate (count of logins inside, `429`) and the socket send buffer.
use crate::http::response::{Body, Response};
use crate::limits::{SAFE_AUTH_QUEUE, SAFE_SEND_BUFFER};
use crate::opts::Config;
use crate::route::Outcome;
use std::sync::atomic::Ordering;
use tokio::net::TcpStream;

/// Socket setup of an accepted connection. Under `--safe-mode`: a small send buffer, so a stalled reader stops the
/// write at once and `IdleWrite` can count the stall (on Linux a socket with a large buffer stays "not writable"
/// until half of it drains). Without the mode the socket is left as it is.
pub(crate) fn prepare_socket(stream: &TcpStream, cfg: &Config) {
    let _ = stream.set_nodelay(true);
    if cfg.safe() {
        small_send_buffer(stream);
    }
}

#[cfg(unix)]
fn small_send_buffer(stream: &TcpStream) {
    let _ = rustix::net::sockopt::set_socket_send_buffer_size(stream, SAFE_SEND_BUFFER);
}

#[cfg(not(unix))]
fn small_send_buffer(_stream: &TcpStream) {}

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

#[cfg(test)]
#[path = "login_gate_tests.rs"]
mod tests;
