//! `--safe-mode`: headers on every response, the pause after a wrong password, the write deadline.
mod support;

use std::time::{Duration, Instant};
use support::{ADMIN_AUTH, SAFE_AUTH, Setup, TempRoot, request, start_site, start_site_timed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use townjump_filemanager::SafeTimeouts;

const WRONG: (&str, &str) = ("Authorization", "Basic YWRtaW46d3Jvbmc=");

fn setup(safe: bool) -> Setup {
    Setup {
        role: Some("admin"),
        username: Some("admin"),
        password: Some(if safe { "s3cret" } else { "admin" }),
        files: &[("keep.txt", "data")],
        safe_mode: safe,
    }
}

fn seam() -> SafeTimeouts {
    SafeTimeouts {
        write_idle: Duration::from_millis(300),
        auth_fail_delay: Duration::from_millis(200),
        ..SafeTimeouts::default()
    }
}

async fn site(safe: bool) -> support::Site {
    start_site_timed(setup(safe), prepared(), Some(seam())).await
}

fn prepared() -> TempRoot {
    let root = TempRoot::new();
    root.write("keep.txt", "data");
    root
}

#[cfg(unix)]
#[tokio::test]
async fn listing_readable_uses_access_not_open() {
    for safe in [true, false] {
        let root = prepared();
        if !root.fifo("pipe") {
            eprintln!("skipped: mkfifo unavailable");
            return;
        }
        let site = start_site(setup(safe), root).await;
        let auth = if safe { SAFE_AUTH } else { ADMIN_AUTH };
        let began = Instant::now();
        let r = timeout(Duration::from_secs(2), site.get_with("/", &[auth]))
            .await
            .expect("the listing hung on a FIFO");
        assert_eq!(r.status, 200);
        assert!(r.text().contains("keep.txt"));
        assert!(began.elapsed() < Duration::from_secs(2));
    }
}

#[tokio::test]
async fn safe_headers_on_every_status() {
    let site = site(true).await;
    let cases = [
        (200, site.get_with("/keep.txt", &[SAFE_AUTH]).await),
        (200, site.get_with("/", &[SAFE_AUTH]).await),
        (404, site.get_with("/none", &[SAFE_AUTH]).await),
        (401, site.get_with("/", &[]).await),
        (401, site.get_with("/", &[WRONG]).await),
        (403, site.get_with("/%2e%2e/x", &[SAFE_AUTH]).await),
    ];
    for (status, r) in cases {
        assert_eq!(r.status, status);
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{status}"
        );
        assert_eq!(r.header("x-frame-options"), Some("DENY"), "{status}");
    }
}

#[tokio::test]
async fn plain_mode_has_no_safe_headers() {
    let site = site(false).await;
    for target in ["/keep.txt", "/", "/none"] {
        let r = site.get_with(target, &[ADMIN_AUTH]).await;
        assert!(r.header("x-content-type-options").is_none(), "{target}");
        assert!(r.header("x-frame-options").is_none(), "{target}");
    }
    assert_eq!(site.get_with("/", &[]).await.status, 401);
}

#[tokio::test]
async fn failed_auth_waits() {
    let site = site(true).await;
    let began = Instant::now();
    let r = site.get_with("/", &[WRONG]).await;
    assert_eq!(r.status, 401);
    assert!(
        began.elapsed() >= Duration::from_millis(200),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test]
async fn failed_auth_is_serialized() {
    let site = site(true).await;
    let began = Instant::now();
    let (a, b) = tokio::join!(site.get_with("/", &[WRONG]), site.get_with("/", &[WRONG]));
    assert_eq!((a.status, b.status), (401, 401));
    assert!(
        began.elapsed() >= Duration::from_millis(400),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test]
async fn good_auth_and_no_header_do_not_wait() {
    let site = site(true).await;
    for headers in [&[SAFE_AUTH][..], &[][..]] {
        let began = Instant::now();
        let r = site.get_with("/", headers).await;
        assert_eq!(r.status, if headers.is_empty() { 401 } else { 200 });
        assert!(
            began.elapsed() < Duration::from_millis(150),
            "{:?}",
            began.elapsed()
        );
    }
}

const BIG: usize = 24 * 1024 * 1024;

async fn big_site(safe: bool) -> support::Site {
    let root = prepared();
    root.write("big.bin", &"x".repeat(BIG));
    start_site_timed(setup(safe), root, Some(seam())).await
}

/// Sends a GET for the big file, reads nothing for `pause`, then reads to the end. Returns the bytes received.
async fn read_late(site: &support::Site, auth: (&str, &str), pause: Duration) -> usize {
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    conn.write_all(&request("GET", "/big.bin", &[auth], b""))
        .await
        .expect("send");
    sleep(pause).await;
    let mut got = 0;
    let mut buf = vec![0u8; 64 * 1024];
    let all = async {
        loop {
            match conn.read(&mut buf).await {
                Ok(n) if n > 0 => got += n,
                _ => break,
            }
        }
    };
    timeout(Duration::from_secs(10), all).await.expect("no end");
    got
}

#[tokio::test]
async fn slow_reader_is_cut_in_safe_mode() {
    let site = big_site(true).await;
    let got = read_late(&site, SAFE_AUTH, Duration::from_secs(1)).await;
    assert!(got < BIG, "the whole file arrived: {got}");
}

#[tokio::test]
async fn slow_reader_is_kept_without_safe_mode() {
    let site = big_site(false).await;
    let got = read_late(&site, ADMIN_AUTH, Duration::from_millis(900)).await;
    assert!(got > BIG, "cut after {got} bytes");
}
