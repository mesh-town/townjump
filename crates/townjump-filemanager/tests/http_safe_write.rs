//! `--safe-mode`: headers on every response, the pause after a wrong password, the write deadline.
mod support;

use std::time::{Duration, Instant};
use support::{ADMIN_AUTH, SAFE_AUTH, Setup, TempRoot, request, start_site, start_site_timed};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use townjump_filemanager::SafeTimeouts;

const DELAY: Duration = Duration::from_millis(200);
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
        headers: Duration::from_millis(300),
        write_idle: Duration::from_millis(300),
        auth_fail_delay: DELAY,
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
    let slow = SafeTimeouts {
        auth_fail_delay: Duration::from_millis(500),
        ..seam()
    };
    let site = start_site_timed(setup(true), prepared(), Some(slow)).await;
    for headers in [&[SAFE_AUTH][..], &[][..]] {
        let began = Instant::now();
        let r = site.get_with("/", headers).await;
        assert_eq!(r.status, if headers.is_empty() { 401 } else { 200 });
        assert!(
            began.elapsed() < Duration::from_millis(500),
            "{:?}",
            began.elapsed()
        );
    }
}

/// One request on its own task: status and time of the answer.
fn spawn_get(site: &support::Site, auth: (&str, &str)) -> tokio::task::JoinHandle<(u16, Duration)> {
    let (addr, auth) = (site.addr, (auth.0.to_owned(), auth.1.to_owned()));
    tokio::spawn(async move {
        let began = Instant::now();
        let bytes = support::raw(addr, &request("GET", "/", &[(&auth.0, &auth.1)], b"")).await;
        (support::Reply::from_bytes(&bytes).status, began.elapsed())
    })
}

#[tokio::test]
async fn parallel_guess_does_not_learn_right_password_early() {
    let site = site(true).await;
    let began = Instant::now();
    let wrong: Vec<_> = (0..4).map(|_| spawn_get(&site, WRONG)).collect();
    sleep(Duration::from_millis(20)).await;
    let (status, _) = spawn_get(&site, SAFE_AUTH).await.expect("task");
    assert!(
        began.elapsed() >= DELAY,
        "the right password answered at {:?}",
        began.elapsed()
    );
    assert_eq!(status, 200);
    for w in wrong {
        assert_eq!(w.await.expect("task").0, 401);
    }
}

#[tokio::test]
async fn auth_queue_is_bounded() {
    let site = site(true).await;
    let all: Vec<_> = (0..20).map(|_| spawn_get(&site, WRONG)).collect();
    let (mut late, mut quick) = (0, 0);
    for h in all {
        let (status, took) = h.await.expect("task");
        assert!(took <= DELAY * 9 + Duration::from_millis(500), "{took:?}");
        match status {
            401 => late += 1,
            429 => {
                assert!(took < DELAY, "429 came after {took:?}");
                quick += 1;
            }
            other => panic!("status {other}"),
        }
    }
    assert_eq!((late, quick), (8, 12));
}

const BIG: usize = 24 * 1024 * 1024;

async fn big_site(safe: bool, size: usize) -> support::Site {
    big_site_with(safe, size, seam()).await
}

async fn big_site_with(safe: bool, size: usize, t: SafeTimeouts) -> support::Site {
    let root = prepared();
    root.write("big.bin", &"x".repeat(size));
    start_site_timed(setup(safe), root, Some(t)).await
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
    let site = big_site(true, BIG).await;
    let got = read_late(&site, SAFE_AUTH, Duration::from_secs(1)).await;
    assert!(got < BIG, "the whole file arrived: {got}");
}

#[tokio::test]
async fn slow_reader_is_kept_without_safe_mode() {
    let site = big_site(false, BIG).await;
    let got = read_late(&site, ADMIN_AUTH, Duration::from_millis(900)).await;
    assert!(got > BIG, "cut after {got} bytes");
}

#[tokio::test]
async fn slow_steady_reader_is_kept_in_safe_mode() {
    const SIZE: usize = 4 * 1024 * 1024;
    // The reader pauses 50 ms per read; a loaded host may stall it longer, so the deadline here is 1 s.
    let slack = SafeTimeouts {
        write_idle: Duration::from_secs(1),
        ..seam()
    };
    let site = big_site_with(true, SIZE, slack).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    conn.write_all(&request("GET", "/big.bin", &[SAFE_AUTH], b""))
        .await
        .expect("send");
    let mut got = 0;
    let mut buf = vec![0u8; 64 * 1024];
    let all = async {
        loop {
            sleep(Duration::from_millis(50)).await;
            match conn.read(&mut buf).await {
                Ok(n) if n > 0 => got += n,
                _ => break,
            }
        }
    };
    timeout(Duration::from_secs(30), all).await.expect("no end");
    assert!(got > SIZE, "cut after {got} bytes");
}

/// Raw bytes of the answer to `bytes` on a fresh connection (the server closes after the reject).
async fn exchange(site: &support::Site, bytes: &[u8]) -> Vec<u8> {
    support::raw(site.addr, bytes).await
}

#[tokio::test]
async fn safe_headers_on_rejects() {
    let site = site(true).await;
    let long = format!("X: {}\r\n", "a".repeat(80 * 1024));
    let mut too_long = request("GET", "/", &[SAFE_AUTH], b"");
    too_long.splice(too_long.len() - 2..too_long.len() - 2, long.bytes());
    let cases: [(u16, Vec<u8>); 4] = [
        (
            417,
            request("GET", "/", &[SAFE_AUTH, ("Expect", "foo")], b""),
        ),
        (431, too_long),
        (400, b"GARBAGE\r\n\r\n".to_vec()),
        (408, b"GET / HTTP/1.1\r\nHost: x\r\n".to_vec()),
    ];
    for (status, req) in cases {
        let got = exchange(&site, &req).await;
        let r = support::Reply::from_bytes(&got);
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
async fn plain_rejects_keep_their_bytes() {
    let site = site(false).await;
    let long = format!("X: {}\r\n", "a".repeat(80 * 1024));
    let mut too_long = request("GET", "/", &[ADMIN_AUTH], b"");
    too_long.splice(too_long.len() - 2..too_long.len() - 2, long.bytes());
    let got = exchange(&site, &too_long).await;
    let want = b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n";
    assert_eq!(got, want);
    let got = exchange(&site, b"GARBAGE\r\n\r\n").await;
    assert_eq!(
        got,
        b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"
    );
    let r = support::Reply::from_bytes(
        &exchange(
            &site,
            &request("GET", "/", &[ADMIN_AUTH, ("Expect", "foo")], b""),
        )
        .await,
    );
    assert_eq!(r.status, 417);
    assert!(r.header("x-frame-options").is_none());
}

#[tokio::test]
async fn auth_slots_are_returned() {
    let site = site(true).await;
    for _ in 0..12 {
        assert_eq!(site.get_with("/", &[SAFE_AUTH]).await.status, 200);
    }
    for _ in 0..3 {
        assert_eq!(site.get_with("/", &[WRONG]).await.status, 401);
    }
    assert_eq!(site.get_with("/", &[SAFE_AUTH]).await.status, 200);
}
