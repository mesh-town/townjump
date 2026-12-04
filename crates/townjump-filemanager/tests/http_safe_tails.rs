//! `--safe-mode` tails: hard links, FIFOs, short idle deadlines (the plain mode keeps its deadlines).
mod support;

use std::time::{Duration, Instant};
#[cfg(unix)]
use support::{ADMIN_AUTH, start_site};
use support::{SAFE_AUTH, Setup, TempRoot, request, start_site_timed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use townjump_filemanager::SafeTimeouts;

fn setup(safe: bool) -> Setup {
    let admin = !safe;
    Setup {
        role: Some("admin"),
        username: Some("admin"),
        password: Some(if admin { "admin" } else { "s3cret" }),
        files: &[("keep.txt", "data")],
        safe_mode: safe,
    }
}

fn short() -> SafeTimeouts {
    SafeTimeouts {
        headers: Duration::from_millis(800),
        idle: Duration::from_millis(800),
        total: Duration::from_secs(8),
        ..SafeTimeouts::default()
    }
}

#[cfg(unix)]
async fn linked_site(safe: bool) -> support::Site {
    let root = TempRoot::new();
    root.write_outside("victim.txt", "V");
    root.hard_link("alias.txt", &root.outside("victim.txt"))
        .expect("hard link");
    start_site(setup(safe), root).await
}

#[cfg(unix)]
#[tokio::test]
async fn safe_hardlink_to_outside_file_refused() {
    let site = linked_site(true).await;
    let r = site.get_with("/alias.txt", &[SAFE_AUTH]).await;
    assert_eq!(r.status, 403);
    assert!(!r.text().contains('V'));
}

#[cfg(unix)]
#[tokio::test]
async fn plain_hardlink_served_without_safe_mode() {
    let site = linked_site(false).await;
    let r = site.get_with("/alias.txt", &[ADMIN_AUTH]).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.text(), "V");
}

#[cfg(unix)]
#[tokio::test]
async fn safe_fifo_in_root_does_not_hang() {
    let root = TempRoot::new();
    if !root.fifo("pipe") {
        eprintln!("skipped: mkfifo unavailable");
        return;
    }
    root.write("keep.txt", "data");
    let site = start_site(setup(true), root).await;
    let began = Instant::now();
    let r = timeout(Duration::from_secs(2), site.get_with("/pipe", &[SAFE_AUTH]))
        .await
        .expect("no answer for a FIFO within 2 s");
    assert_eq!(r.status, 403);
    assert!(began.elapsed() < Duration::from_secs(2));
    let next = site.get_with("/keep.txt", &[SAFE_AUTH]).await;
    assert_eq!((next.status, next.text()), (200, "data".to_owned()));
}

#[tokio::test]
async fn safe_headers_timeout_closes_idle_connection() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let began = Instant::now();
    let mut got = Vec::new();
    timeout(Duration::from_secs(4), conn.read_to_end(&mut got))
        .await
        .expect("idle connection stayed open")
        .ok();
    assert!(began.elapsed() >= Duration::from_millis(600));
}

#[tokio::test]
async fn safe_body_stall_closes_connection() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let req = request("POST", "/", &[SAFE_AUTH], b"item_type=file&name=stalled");
    let cut = req.len() - 8;
    conn.write_all(&req[..cut]).await.expect("write");
    let began = Instant::now();
    let mut got = Vec::new();
    timeout(Duration::from_secs(4), conn.read_to_end(&mut got))
        .await
        .expect("stalled body kept the connection open")
        .ok();
    assert!(began.elapsed() >= Duration::from_millis(600));
    assert!(!site.root.exists("stalled"));
    assert_eq!(support::Reply::from_bytes(&got).status, 408);
}

#[tokio::test]
async fn safe_slow_progressing_upload_completes() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let req = request("POST", "/", &[SAFE_AUTH], b"item_type=file&name=slowfile");
    let step = (req.len() - 24..req.len()).step_by(6).collect::<Vec<_>>();
    conn.write_all(&req[..req.len() - 24]).await.expect("write");
    let began = Instant::now();
    for from in step {
        sleep(Duration::from_millis(500)).await;
        conn.write_all(&req[from..from + 6]).await.expect("chunk");
    }
    let mut got = Vec::new();
    timeout(Duration::from_secs(4), conn.read_to_end(&mut got))
        .await
        .expect("no answer")
        .ok();
    assert!(began.elapsed() >= Duration::from_secs(2));
    let reply = support::Reply::from_bytes(&got);
    assert!(reply.status < 400, "status {}", reply.status);
    assert!(site.root.exists("slowfile"));
}

const KEEP: (&str, &str) = ("Connection", "keep-alive");

/// Reads until one whole response is in `buf`; returns it.
async fn read_reply(conn: &mut TcpStream, buf: &mut Vec<u8>) -> support::Reply {
    let got = timeout(Duration::from_secs(4), async {
        loop {
            if let Some((reply, _)) = support::Reply::parse(buf, false) {
                return reply;
            }
            let mut chunk = [0u8; 4096];
            let n = conn.read(&mut chunk).await.expect("read");
            assert!(n > 0, "closed before a whole response");
            buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await;
    got.expect("no whole response within 4 s")
}

/// Splits a request into the head (with the blank line) and the body.
fn split_head(req: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let at = req
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head end")
        + 4;
    (req[..at].to_vec(), req[at..].to_vec())
}

/// Sends `rest` one byte per 300 ms; stops when the server closes (read EOF or write error).
/// Returns the bytes received and the time from the start to the close; panics after 4 s.
async fn trickle(conn: TcpStream, rest: &[u8]) -> (Vec<u8>, Duration) {
    let (mut rd, mut wr) = conn.into_split();
    let began = Instant::now();
    let mut got = Vec::new();
    let mut sent = 0;
    loop {
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "still open after 4 s"
        );
        let mut chunk = [0u8; 4096];
        tokio::select! {
            r = rd.read(&mut chunk) => match r {
                Ok(n) if n > 0 => got.extend_from_slice(&chunk[..n]),
                _ => return (got, began.elapsed()),
            },
            () = sleep(Duration::from_millis(300)) => {
                let byte = rest.get(sent).copied().unwrap_or(b'x');
                sent += 1;
                if wr.write_all(&[byte]).await.is_err() {
                    return (got, began.elapsed());
                }
            }
        }
    }
}

#[tokio::test]
async fn safe_drain_stall_closes_connection() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let (head, _) = split_head(&request("POST", "/", &[KEEP], &[b'x'; 100]));
    conn.write_all(&head).await.expect("head");
    conn.write_all(&[b'x'; 10]).await.expect("body");
    let mut buf = Vec::new();
    assert_eq!(read_reply(&mut conn, &mut buf).await.status, 401);
    let began = Instant::now();
    let mut rest = Vec::new();
    timeout(Duration::from_secs(4), conn.read_to_end(&mut rest))
        .await
        .expect("a stalled drain kept the connection open")
        .ok();
    assert!(began.elapsed() >= Duration::from_millis(600));
}

fn ceiling() -> SafeTimeouts {
    SafeTimeouts {
        headers: Duration::from_millis(800),
        idle: Duration::from_millis(800),
        total: Duration::from_secs(2),
        ..SafeTimeouts::default()
    }
}

#[tokio::test]
async fn safe_drain_trickle_hits_total_ceiling() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(ceiling())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let (head, _) = split_head(&request("POST", "/", &[KEEP], &[b'x'; 1000]));
    conn.write_all(&head).await.expect("head");
    let (_, took) = trickle(conn, &[]).await;
    assert!(
        took >= Duration::from_millis(1500),
        "closed too early: {took:?}"
    );
}

#[tokio::test]
async fn safe_body_trickle_hits_total_ceiling() {
    let site = start_site_timed(setup(true), TempRoot::new(), Some(ceiling())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let body = b"item_type=file&name=trickle";
    let (head, body) = split_head(&request("POST", "/", &[SAFE_AUTH, KEEP], body));
    conn.write_all(&head).await.expect("head");
    conn.write_all(&body[..1]).await.expect("first byte");
    let (got, took) = trickle(conn, &body[1..]).await;
    assert!(
        took >= Duration::from_millis(1500),
        "closed too early: {took:?}"
    );
    assert_eq!(support::Reply::from_bytes(&got).status, 408);
    assert!(!site.root.exists("trickle"));
}

#[tokio::test]
async fn safe_headers_timeout_applies_to_next_keep_alive_request() {
    let root = TempRoot::new();
    root.write("keep.txt", "data");
    let site = start_site_timed(setup(true), root, Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    conn.write_all(&request("GET", "/keep.txt", &[SAFE_AUTH, KEEP], b""))
        .await
        .expect("write");
    let mut buf = Vec::new();
    assert_eq!(read_reply(&mut conn, &mut buf).await.status, 200);
    conn.write_all(b"GET /keep.txt HTTP/1.1\r\n")
        .await
        .expect("partial head");
    let began = Instant::now();
    let mut rest = Vec::new();
    timeout(Duration::from_secs(4), conn.read_to_end(&mut rest))
        .await
        .expect("an unfinished head kept the connection open")
        .ok();
    assert!(began.elapsed() >= Duration::from_millis(600));
}

#[cfg(unix)]
#[tokio::test]
async fn plain_fifo_still_hangs_without_safe_mode() {
    let root = TempRoot::new();
    if !root.fifo("pipe") {
        eprintln!("skipped: mkfifo unavailable");
        return;
    }
    root.write("keep.txt", "data");
    let site = start_site(setup(false), root).await;
    let hung = timeout(
        Duration::from_secs(1),
        site.get_with("/pipe", &[ADMIN_AUTH]),
    )
    .await;
    assert!(hung.is_err(), "the plain mode answered for a FIFO");
    let next = site.get_with("/keep.txt", &[ADMIN_AUTH]).await;
    assert_eq!((next.status, next.text()), (200, "data".to_owned()));
}
