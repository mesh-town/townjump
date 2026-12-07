// Tests for the idle timeout on the write paths (timers.rs `check_timeout`): after the timeout
// has passed, a write fails with `TimedOut` although nobody reads, and without `set_timeout`
// writes are unchanged.

use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::time::Instant;

use super::test_peer::{assert_timed_out, stream_and_peer};

#[tokio::test(start_paused = true)]
async fn write_after_the_idle_timeout_fails() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    a.write(b"early").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"early");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_timed_out(a.write(b"late").await.unwrap_err());
    let err = AsyncWriteExt::write(&mut a, b"late").await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    let err = AsyncWriteExt::flush(&mut a).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
}

#[tokio::test(start_paused = true)]
async fn write_before_the_idle_timeout_still_works() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(1)).await;
    a.write(b"in time").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"in time");
}

#[tokio::test(start_paused = true)]
async fn incoming_bytes_keep_the_write_path_open() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(1)).await;
    peer.send(b"hi").await;
    assert_eq!(a.read().await.unwrap().unwrap(), b"hi");
    tokio::time::sleep(Duration::from_secs(1) + Duration::from_millis(500)).await;
    a.write(b"still open").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"still open");
}

#[tokio::test(start_paused = true)]
async fn write_without_a_timeout_never_fails_on_time() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(600)).await;
    a.write(b"much later").await.unwrap();
    // Keepalives sent while the clock ran come first; the data frame is the last non-empty one.
    loop {
        let seen = peer.next_frame(t0).await;
        if !seen.plain.is_empty() {
            assert_eq!(seen.plain, b"much later");
            break;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn write_half_sees_the_timeout_without_a_reader() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    a.set_timeout(Duration::from_secs(2));
    let t0 = Instant::now();
    let (_rd, mut wr) = a.into_split();
    wr.write(b"early").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"early");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_timed_out(wr.write(b"late").await.unwrap_err());
}
