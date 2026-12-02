//! `--safe-mode` under a swapping race: a link replaces a path while the server serves it.
//! The tests are slow, so they are `#[ignore]`d. Run: `cargo test -p townjump-filemanager --test http_safe_race -- --ignored --nocapture`.
//! The number of requests is `RACE_N` (default 20000). A swap is atomic (`rename`), so no `unsafe` and no timing is needed.
#![cfg(unix)]
mod support;

use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use support::{Conn, SAFE_AUTH, Site, request, safe_site};

const DEFAULT_N: usize = 20_000;

fn requests() -> usize {
    std::env::var("RACE_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_N)
}

/// Runs `swap` in a loop on its own thread until the returned guard is stopped.
struct Swapper {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Swapper {
    fn start(swap: impl Fn() + Send + 'static) -> Swapper {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                swap();
            }
        });
        Swapper { stop, thread }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().expect("swapper thread");
    }
}

/// `n` keep-alive GETs of `target`; returns the number of `LEAK` bodies. Prints the other outcomes.
async fn count_leaks(site: &Site, target: &str, n: usize) -> usize {
    let keep = ("Connection", "keep-alive");
    let bytes = request("GET", target, &[SAFE_AUTH, keep], b"");
    let (mut leak, mut safe, mut refused, mut other) = (0, 0, 0, 0);
    let mut conn = Conn::open(site.addr).await;
    for i in 0..n {
        if i % 500 == 499 {
            conn = Conn::open(site.addr).await;
        }
        conn.send(&bytes).await;
        let reply = conn.reply().await;
        match (reply.status, reply.body.as_slice()) {
            (200, b"LEAK") => leak += 1,
            (200, b"SAFE") => safe += 1,
            (403 | 404, _) => refused += 1,
            _ => other += 1,
        }
    }
    eprintln!("{target}: requests={n} LEAK={leak} 200-SAFE={safe} 403/404={refused} other={other}");
    leak
}

fn root_path(site: &Site, rel: &str) -> PathBuf {
    PathBuf::from(site.root.path()).join(rel)
}

#[tokio::test]
#[ignore = "slow race test; run by hand with --ignored"]
async fn safe_mode_never_serves_a_file_swapped_by_a_link() {
    let site = safe_site("user", &[("f", "SAFE")]).await;
    site.root.write_outside("out/secret", "LEAK");
    let secret = site.root.outside("out/secret");
    let (f, tmp, tmp2) = (
        root_path(&site, "f"),
        root_path(&site, "f.tmp"),
        root_path(&site, "f.tmp2"),
    );
    let swapper = Swapper::start(move || {
        let _ = symlink(&secret, &tmp);
        let _ = std::fs::rename(&tmp, &f);
        let _ = std::fs::write(&tmp2, "SAFE");
        let _ = std::fs::rename(&tmp2, &f);
    });
    let leaks = count_leaks(&site, "/f", requests()).await;
    swapper.stop();
    assert_eq!(leaks, 0, "the server served a file from outside the root");
}

#[tokio::test]
#[ignore = "slow race test; run by hand with --ignored"]
async fn safe_mode_never_serves_a_file_through_a_swapped_parent() {
    let site = safe_site("user", &[("d/f", "SAFE")]).await;
    site.root.write_outside("out/f", "LEAK");
    let out = site.root.outside("out");
    let (d, real) = (root_path(&site, "d"), root_path(&site, "d.real"));
    let swapper = Swapper::start(move || {
        let _ = std::fs::rename(&d, &real);
        let _ = symlink(&out, &d);
        let _ = std::fs::remove_file(&d);
        let _ = std::fs::rename(&real, &d);
    });
    let leaks = count_leaks(&site, "/d/f", requests()).await;
    swapper.stop();
    assert_eq!(leaks, 0, "the server served a file from outside the root");
}
