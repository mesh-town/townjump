//! `--safe-mode` tails: hard links, FIFOs, short idle deadlines (the plain mode keeps its deadlines).
mod support;

use std::time::{Duration, Instant};
use support::{ADMIN_AUTH, SAFE_AUTH, Setup, TempRoot, request, start_site, start_site_timed};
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
