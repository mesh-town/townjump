// JS: node/lib/_http_server (connection loop, timeouts) and livefiles/index.js:createServer/handleRequest.
use crate::http::body::{BodyRead, Framing, drain_body, framing, read_body};
use crate::http::head::{HeadRead, Reject, RequestHead, read_head};
use crate::http::response::{
    Body, CONTINUE, Response, reject_bytes, write_response, write_response_for,
};
use crate::idle::IdleRead;
use crate::limits::KEEP_ALIVE;
use crate::login_gate::{AuthSlot, too_many_logins};
use crate::opts::Config;
use crate::route::{Outcome, Step, admit, get::handle_get, post::handle_post, safe};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::{Instant as Deadline, timeout, timeout_at};

/// livefiles maxRequestSize: 10 MiB.
const MAX_BODY: usize = 10 * 1024 * 1024;

struct Conn {
    rd: OwnedReadHalf,
    wr: OwnedWriteHalf,
    buf: Vec<u8>,
    cfg: Arc<Config>,
    /// End of the drain of an unread body that failed: the long close after it shares this deadline.
    drain_by: Option<Deadline>,
}

pub(crate) async fn serve_conn(stream: TcpStream, cfg: Arc<Config>) {
    let _ = stream.set_nodelay(true);
    let (rd, wr) = stream.into_split();
    let mut conn = Conn {
        rd,
        wr,
        buf: Vec::new(),
        cfg,
        drain_by: None,
    };
    // Node: headersTimeout counts from connect — one deadline for peek and the first request's headers.
    let mut first = Some(Instant::now() + conn.cfg.limits.headers);
    while conn.next_request(first.take()).await {}
    let _ = conn.wr.shutdown().await;
    if conn.cfg.safe() {
        conn.linger().await;
    }
}

/// Decision point: a JS crash -> `on_fatal` call; under `--safe-mode` a 400 (`safe::bad_request`) instead of a crash.
pub(crate) fn on_crash(cfg: &Config, msg: String) {
    if let Some(hook) = &cfg.on_fatal {
        hook(msg);
    }
}

impl Conn {
    /// true — the connection is alive, wait for the next request.
    async fn next_request(&mut self, first: Option<Instant>) -> bool {
        let Some(head) = self.wait_head(first).await else {
            return false;
        };
        if !self.expect(&head).await {
            return false;
        }
        self.dispatch(head).await
    }

    /// `first` — shared deadline of the first request; later ones wait for keepalive, then a fresh 60 s.
    async fn wait_head(&mut self, first: Option<Instant>) -> Option<RequestHead> {
        let headers = self.cfg.limits.headers;
        let deadline = first.unwrap_or_else(|| Instant::now() + headers);
        if self.buf.is_empty() {
            let idle = match first {
                Some(d) => d.saturating_duration_since(Instant::now()),
                None => KEEP_ALIVE,
            };
            let mut probe = [0u8; 1];
            match timeout(idle, self.rd.peek(&mut probe)).await {
                Ok(Ok(n)) if n > 0 => {}
                _ => return None,
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let left = if first.is_some() { left } else { headers };
        let read = timeout(left, read_head(&mut self.rd, &mut self.buf)).await;
        match read {
            Err(_) => self.send_reject(Reject::Timeout).await,
            Ok(Ok(HeadRead::Head(h))) => return Some(h),
            Ok(Ok(HeadRead::Reject(r))) => self.send_reject(r).await,
            Ok(_) => {}
        }
        None
    }

    async fn send_reject(&mut self, r: Reject) {
        if r == Reject::Drop {
            return;
        }
        let bytes = safe::reject_head(&self.cfg, reject_bytes(r));
        let _ = self.wr.write_all(&bytes).await;
    }

    /// false — close the connection (other Expect -> 417).
    async fn expect(&mut self, head: &RequestHead) -> bool {
        let Some(value) = head.headers.get("expect") else {
            return true;
        };
        if value.eq_ignore_ascii_case("100-continue") {
            if head.minor == 1 {
                return self.wr.write_all(CONTINUE).await.is_ok();
            }
            return true;
        }
        let mut resp = Response {
            status: 417,
            reason: None,
            headers: Vec::new(),
            body: Body::Empty,
        };
        safe::harden(&self.cfg, &mut resp);
        let _ = write_response(&mut self.wr, resp, false, head.minor == 0).await;
        false
    }

    async fn dispatch(&mut self, head: RequestHead) -> bool {
        let fr = framing(&head.headers);
        let (outcome, drain) = match self.admit_gated(&head).await {
            Step::Done(o) => (o, true),
            Step::Get { full, url } => {
                let range = head.headers.get("range");
                (handle_get(&self.cfg, &full, &url, range).await, true)
            }
            Step::Post { url } => match self.post(&url, fr).await {
                Some(o) => (o, false),
                None => return false,
            },
        };
        let keep = wants_keep_alive(&head);
        let head_only = head.method == "HEAD";
        self.finish(
            outcome,
            keep,
            (head.minor == 0, head_only),
            drain.then_some(fr),
        )
        .await
    }

    /// `admit`; under `--safe-mode` a request with a non-empty `Authorization` goes through the server-wide login gate
    /// and the password is compared under it. A wrong password holds the gate for `auth_fail_delay` before the 401, a
    /// right one lets it go at once. When `SAFE_AUTH_QUEUE` logins are already in, the password is not compared: `429`.
    async fn admit_gated(&self, head: &RequestHead) -> Step {
        let given = head
            .headers
            .get("authorization")
            .is_some_and(|h| !h.is_empty());
        if !(self.cfg.safe() && given) {
            return admit(&self.cfg, head);
        }
        let Some(_slot) = AuthSlot::take(&self.cfg) else {
            return Step::Done(too_many_logins());
        };
        let _gate = self.cfg.auth_gate.lock().await;
        let step = admit(&self.cfg, head);
        if matches!(&step, Step::Done(Outcome::Reply(r)) if r.status == 401) {
            tokio::time::sleep(self.cfg.limits.auth_fail_delay).await;
        }
        step
    }

    /// None — the connection is closed or the response was already sent (408).
    async fn post(&mut self, url: &str, fr: Framing) -> Option<Outcome> {
        let limits = self.cfg.limits;
        let mut rd = IdleRead::new(&mut self.rd, limits.idle);
        let read = read_body(&mut rd, &mut self.buf, fr, MAX_BODY);
        match timeout(limits.body_total, read).await {
            Err(_) => {
                self.send_reject(Reject::Timeout).await;
                None
            }
            // JS: index.js:182 — req.on('error') writes 500, but a body abort/EOF means the client
            // is already gone (nobody to read the response); Node cuts malformed chunked earlier, in llhttp, with a 400.
            Ok(Err(e)) => {
                match e.kind() {
                    std::io::ErrorKind::InvalidData => self.send_reject(Reject::BadRequest).await,
                    std::io::ErrorKind::TimedOut => self.send_reject(Reject::Timeout).await,
                    _ => {}
                }
                None
            }
            Ok(Ok(BodyRead::TooLarge)) => Some(Outcome::ReplyClose(too_large())),
            Ok(Ok(BodyRead::Body(body))) => Some(handle_post(&self.cfg, url, &body).await),
        }
    }

    /// `drain` — the request body is not read yet; read the rest under keepalive.
    async fn finish(
        &mut self,
        outcome: Outcome,
        keep: bool,
        (http10, head_only): (bool, bool),
        drain: Option<Framing>,
    ) -> bool {
        match outcome {
            Outcome::Reply(r) => self.reply(r, keep, (http10, head_only), drain).await,
            // JS: 413 is written with keepalive headers, then req.destroy() tears down the socket.
            Outcome::ReplyClose(r) => {
                self.reply(r, keep, (http10, head_only), drain).await;
                false
            }
            Outcome::Hang => {
                self.hang().await;
                false
            }
            Outcome::Crash(_) if self.cfg.safe() => {
                self.reply(safe::bad_request(), false, (http10, head_only), None)
                    .await;
                false
            }
            Outcome::Crash(msg) => {
                on_crash(&self.cfg, msg);
                false
            }
        }
    }

    async fn reply(
        &mut self,
        mut r: Response,
        keep: bool,
        (http10, head_only): (bool, bool),
        drain: Option<Framing>,
    ) -> bool {
        safe::harden(&self.cfg, &mut r);
        match write_response_for(&mut self.wr, r, keep, http10, head_only).await {
            Ok(true) => {}
            _ => return false,
        }
        let Some(fr) = drain else {
            return true;
        };
        let limits = self.cfg.limits;
        let mut rd = IdleRead::new(&mut self.rd, limits.idle);
        let drained = drain_body(&mut rd, &mut self.buf, fr);
        // One deadline for the drain and, if the connection then closes, for the long close after it.
        let by = Deadline::now() + limits.body_total;
        self.drain_by = Some(by);
        let ok = matches!(timeout_at(by, drained).await, Ok(Ok(())));
        if ok {
            self.drain_by = None;
        }
        ok
    }

    /// `--safe-mode`: after the response, read and discard until the client closes (same deadlines as a body
    /// drain), so that closing with unread bytes does not reset the connection and destroy the response.
    async fn linger(&mut self) {
        self.buf.clear();
        let limits = self.cfg.limits;
        let by = self
            .drain_by
            .take()
            .unwrap_or_else(|| Deadline::now() + limits.body_total);
        let mut rd = IdleRead::new(&mut self.rd, limits.idle);
        let sink = async {
            let mut chunk = [0u8; 16384];
            while matches!(rd.read(&mut chunk).await, Ok(n) if n > 0) {}
        };
        let _ = timeout_at(by, sink).await;
    }

    /// No response: read and discard until the client closes.
    async fn hang(&mut self) {
        self.buf.clear();
        let mut chunk = [0u8; 8192];
        while matches!(self.rd.read(&mut chunk).await, Ok(n) if n > 0) {}
    }
}

fn too_large() -> Response {
    Response {
        status: 413,
        reason: None,
        headers: vec![("Content-Type".into(), "text/plain".into())],
        body: Body::Bytes(b"Request entity too large".to_vec()),
    }
}

/// Keepalive by default: HTTP/1.1 yes unless `close`; HTTP/1.0 only with `keep-alive`.
fn wants_keep_alive(head: &RequestHead) -> bool {
    let value = head.headers.get("connection").unwrap_or("");
    let has = |tok: &str| value.split(',').any(|t| t.trim().eq_ignore_ascii_case(tok));
    if head.minor == 0 {
        return has("keep-alive");
    }
    !has("close")
}

#[cfg(test)]
#[path = "conn_tests.rs"]
mod tests;
