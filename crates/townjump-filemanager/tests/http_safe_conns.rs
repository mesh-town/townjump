//! Connection ceiling of `--safe-mode`: the extra client waits until a slot frees up.
mod support;

use std::time::Duration;
use support::{Reply, SAFE_AUTH, Setup, Site, request, safe_site, setup};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use townjump_filemanager::SAFE_MAX_CONNECTIONS;

async fn idle(site: &Site, n: usize) -> Vec<TcpStream> {
    let mut held = Vec::new();
    for _ in 0..n {
        held.push(TcpStream::connect(site.addr).await.expect("connect"));
    }
    held
}

/// Sends `GET /` and reads the whole answer (the request carries `Connection: close`).
async fn ask(site: &Site, auth: (&str, &str)) -> (TcpStream, Vec<u8>) {
    let mut conn = TcpStream::connect(site.addr).await.expect("connect");
    conn.write_all(&request("GET", "/", &[auth], b""))
        .await
        .expect("write");
    (conn, Vec::new())
}

async fn answer(conn: &mut TcpStream, buf: &mut Vec<u8>, wait: Duration) -> Option<Reply> {
    timeout(wait, conn.read_to_end(buf)).await.ok()?.ok()?;
    Some(Reply::from_bytes(buf))
}

#[tokio::test]
async fn safe_mode_caps_open_connections() {
    let site = safe_site("admin", &[("a.txt", "abc")]).await;
    let mut held = idle(&site, SAFE_MAX_CONNECTIONS).await;
    let (mut extra, mut buf) = ask(&site, SAFE_AUTH).await;
    let early = timeout(Duration::from_millis(500), extra.read_u8()).await;
    assert!(
        early.is_err(),
        "the extra connection was served at the ceiling"
    );
    drop(held.remove(0));
    let reply = answer(&mut extra, &mut buf, Duration::from_secs(5)).await;
    assert_eq!(reply.expect("no answer after a slot freed up").status, 200);
}

#[tokio::test]
async fn plain_mode_has_no_connection_ceiling() {
    let site = setup(Setup {
        files: &[("a.txt", "abc")],
        ..Default::default()
    })
    .await;
    let _held = idle(&site, SAFE_MAX_CONNECTIONS).await;
    let (mut extra, mut buf) = ask(&site, support::ADMIN_AUTH).await;
    let reply = answer(&mut extra, &mut buf, Duration::from_secs(5)).await;
    assert_eq!(reply.expect("no answer in plain mode").status, 200);
}
