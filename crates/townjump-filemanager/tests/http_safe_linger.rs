//! `--safe-mode` keeps reading after a response that closes the connection, so a client that is still
//! sending its body gets the answer instead of a connection reset.
mod support;

use std::net::SocketAddr;
use std::time::{Duration, Instant};
use support::{Reply, SAFE_AUTH, Setup, TempRoot, start_site_timed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::time::{sleep, timeout};
use townjump_filemanager::SafeTimeouts;

/// More than the socket buffers of Linux and macOS together.
const BIG: usize = 32 * 1024 * 1024;

fn setup(safe: bool) -> Setup {
    Setup {
        role: Some("admin"),
        username: Some("admin"),
        password: Some(if safe { "s3cret" } else { "admin" }),
        files: &[],
        safe_mode: safe,
    }
}

fn short() -> SafeTimeouts {
    SafeTimeouts {
        headers: Duration::from_millis(300),
        idle: Duration::from_millis(300),
        total: Duration::from_secs(2),
        ..SafeTimeouts::default()
    }
}

async fn site(safe: bool, timeouts: Option<SafeTimeouts>) -> support::Site {
    start_site_timed(setup(safe), TempRoot::new(), timeouts).await
}

/// Request head of a POST with the given extra header lines.
fn post_head(target: &str, extra: &str) -> Vec<u8> {
    let (name, value) = SAFE_AUTH;
    format!(
        "POST {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{name}: {value}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n{extra}\r\n"
    )
    .into_bytes()
}

/// Writes `head`, then `total` zero bytes; true when every write succeeded.
async fn send_all(wr: &mut OwnedWriteHalf, head: &[u8], total: usize) -> bool {
    if wr.write_all(head).await.is_err() {
        return false;
    }
    let block = vec![0u8; 64 * 1024];
    let mut left = total;
    while left > 0 {
        let n = left.min(block.len());
        if wr.write_all(&block[..n]).await.is_err() {
            return false;
        }
        left -= n;
    }
    true
}

/// Sends everything, closes the sending side and reads the answer; `(all writes ok, reply)`.
async fn send_and_read(addr: SocketAddr, head: &[u8], total: usize) -> (bool, Reply) {
    let (mut rd, mut wr) = TcpStream::connect(addr)
        .await
        .expect("connect")
        .into_split();
    let ok = send_all(&mut wr, head, total).await;
    let _ = wr.shutdown().await;
    let mut got = Vec::new();
    let _ = timeout(Duration::from_secs(10), rd.read_to_end(&mut got)).await;
    (ok, Reply::from_bytes(&got))
}

#[tokio::test]
async fn crash_400_survives_a_large_body() {
    let site = site(true, None).await;
    let head = post_head("/%zz", &format!("Content-Length: {BIG}\r\n"));
    let (ok, reply) = send_and_read(site.addr, &head, BIG).await;
    assert!(ok, "a write failed: the connection was reset");
    assert_eq!(reply.status, 400);
}

#[tokio::test]
async fn header_reject_survives_trailing_bytes() {
    let site = site(true, None).await;
    let head = post_head("/", "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n");
    let (ok, reply) = send_and_read(site.addr, &head, BIG).await;
    assert!(ok, "a write failed: the connection was reset");
    assert_eq!(reply.status, 400);
}

#[tokio::test]
async fn too_large_413_survives_the_rest() {
    let site = site(true, None).await;
    let head = post_head("/", &format!("Content-Length: {BIG}\r\n"));
    let (ok, reply) = send_and_read(site.addr, &head, BIG).await;
    assert!(ok, "a write failed: the connection was reset");
    assert_eq!(reply.status, 413);
}

fn reject_head() -> Vec<u8> {
    post_head("/", "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n")
}

#[tokio::test]
async fn linger_is_cut_by_total() {
    let site = site(true, Some(short())).await;
    let (_rd, mut wr) = TcpStream::connect(site.addr).await.unwrap().into_split();
    assert!(send_all(&mut wr, &reject_head(), 0).await);
    let drip = async {
        loop {
            if wr.write_all(b"x").await.is_err() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(5), drip)
        .await
        .expect("the server kept reading past the total deadline");
}

#[tokio::test]
async fn drain_and_linger_share_one_deadline() {
    let site = site(true, Some(short())).await;
    let (_rd, mut wr) = TcpStream::connect(site.addr).await.unwrap().into_split();
    // No login: the reply (401) comes at once, the unread body is drained, then the server closes and lingers.
    let head = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100000\r\n\r\n";
    assert!(wr.write_all(head.as_bytes()).await.is_ok());
    let began = Instant::now();
    let drip = async {
        loop {
            if wr.write_all(b"x").await.is_err() {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(6), drip)
        .await
        .expect("the server kept reading past the shared deadline");
    // `total` is 2 s: one deadline for both stages, not 2 s for each (about 4 s).
    let took = began.elapsed();
    assert!(took < Duration::from_millis(3200), "{took:?}");
    assert!(took >= Duration::from_millis(1500), "{took:?}");
}

#[tokio::test]
async fn drained_body_does_not_shorten_a_later_linger() {
    let site = site(true, Some(short())).await;
    let (mut rd, mut wr) = TcpStream::connect(site.addr).await.unwrap().into_split();
    // Request 1: no login, whole body sent: 401, the drain succeeds, the connection stays.
    let req1 = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n0123456789";
    wr.write_all(req1.as_bytes()).await.unwrap();
    let mut got = vec![0u8; 4096];
    let n = timeout(Duration::from_secs(2), rd.read(&mut got))
        .await
        .expect("first reply")
        .unwrap();
    assert!(got[..n].starts_with(b"HTTP/1.1 401"));
    // The pause is longer than `total` (2 s) after the drain.
    sleep(Duration::from_millis(2500)).await;
    // Request 2 ends in the long close without a drain: a refused head (400).
    let head = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n";
    wr.write_all(head.as_bytes()).await.unwrap();
    let began = Instant::now();
    let drip = async {
        loop {
            if wr.write_all(b"x").await.is_err() {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(6), drip).await.expect("no cut");
    assert!(
        began.elapsed() >= Duration::from_millis(1500),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test]
async fn linger_is_cut_by_idle() {
    let site = site(true, Some(short())).await;
    let (_rd, mut wr) = TcpStream::connect(site.addr).await.unwrap().into_split();
    assert!(send_all(&mut wr, &reject_head(), 0).await);
    sleep(Duration::from_secs(1)).await;
    let _ = wr.write_all(b"x").await;
    sleep(Duration::from_millis(100)).await;
    assert!(
        wr.write_all(b"x").await.is_err(),
        "the server kept reading after the idle deadline"
    );
}

#[tokio::test]
async fn plain_mode_does_not_linger() {
    let site = site(false, None).await;
    let (_rd, mut wr) = TcpStream::connect(site.addr).await.unwrap().into_split();
    let head = post_head("/", "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n");
    // the plain-mode request carries admin:admin; the head is refused before the login anyway
    let all_ok = send_all(&mut wr, &head, BIG).await;
    assert!(!all_ok, "plain mode kept reading after the refusal");
}
