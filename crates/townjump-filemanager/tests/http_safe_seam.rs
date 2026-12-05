//! The `Filemanager::set_safe_timeouts` seam: it changes the deadlines only in `--safe-mode`.
mod support;

use std::time::Duration;
use support::{Setup, TempRoot, start_site_timed};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::timeout;
use townjump_filemanager::SafeTimeouts;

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

/// Opens a connection, sends nothing, and reports whether the server closed it within `wait`.
async fn closed_within(safe: bool, wait: Duration) -> bool {
    let site = start_site_timed(setup(safe), TempRoot::new(), Some(short())).await;
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    let mut got = Vec::new();
    timeout(wait, conn.read_to_end(&mut got)).await.is_ok()
}

#[tokio::test]
async fn seam_shortens_deadlines_only_in_safe_mode() {
    // with the mode: the silent connection is closed by the short headers deadline
    assert!(closed_within(true, Duration::from_secs(3)).await);
    // without the mode: the seam is ignored, the plain 60 s deadline keeps the connection open
    assert!(!closed_within(false, Duration::from_millis(1500)).await);
}
