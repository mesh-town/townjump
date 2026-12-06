//! Whole server: a chunk-size line with a space is refused in both modes (Node answers 400).
mod support;

use support::{ADMIN_AUTH, Reply, SAFE_AUTH, Setup, raw, setup};

async fn post_with_space(safe: bool) -> Reply {
    let site = setup(Setup {
        role: Some("admin"),
        username: Some("admin"),
        password: Some(if safe { "s3cret" } else { "admin" }),
        files: &[],
        safe_mode: safe,
    })
    .await;
    let auth = if safe { SAFE_AUTH } else { ADMIN_AUTH };
    let req = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{}: {}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nTransfer-Encoding: chunked\r\n\r\n\
         1 \r\nX\r\n0\r\n\r\n",
        auth.0, auth.1
    );
    Reply::from_bytes(&raw(site.addr, req.as_bytes()).await)
}

#[tokio::test]
async fn space_after_size_is_400_without_flag() {
    assert_eq!(post_with_space(false).await.status, 400);
}

#[tokio::test]
async fn space_after_size_is_400_with_flag() {
    assert_eq!(post_with_space(true).await.status, 400);
}
