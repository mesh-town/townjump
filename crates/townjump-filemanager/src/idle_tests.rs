use super::*;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

#[tokio::test]
async fn idle_read_without_limit_waits() {
    let (mut rd, mut wr) = duplex(64);
    let writer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        wr.write_all(b"abc").await.unwrap();
        wr
    });
    let mut idle = IdleRead::new(&mut rd, None);
    let mut buf = [0u8; 8];
    let n = idle
        .read(&mut buf)
        .await
        .expect("no deadline without a limit");
    assert_eq!(n, 3);
    drop(writer.await.unwrap());
}

#[tokio::test]
async fn idle_read_with_limit_times_out() {
    let (mut rd, _wr) = duplex(64);
    let mut idle = IdleRead::new(&mut rd, Some(Duration::from_millis(300)));
    let began = Instant::now();
    let mut buf = [0u8; 8];
    let err = idle
        .read(&mut buf)
        .await
        .expect_err("a silent reader must time out");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(began.elapsed() < Duration::from_secs(1));
}
