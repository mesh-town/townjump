//! Dropped adapters with unsent data must release their queues and their state.

use std::sync::{Mutex, Weak};
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use super::UdxAsyncStream;
use crate::native::runtime::UdxRuntime;
use crate::native::stream::StreamInner;
use crate::native::stream::test_support::{bound_socket, queued_bytes};

const PAIRS: u32 = 5;
const CHUNK: usize = 65_536;

fn report(label: &str, weaks: &[Weak<Mutex<StreamInner>>]) -> usize {
    let mut alive = 0;
    let mut bytes = 0;
    for weak in weaks {
        if let Some(inner) = weak.upgrade() {
            alive += 1;
            bytes += queued_bytes(&inner.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }
    println!("{label}: alive={alive} queued_bytes={bytes}");
    alive
}

#[tokio::test(start_paused = true)]
async fn dropped_streams_release_queues() {
    // given: five writers whose peers never read and advertise the smallest window
    let runtime = UdxRuntime::new().expect("runtime");
    let (sock_a, addr_a) = bound_socket(&runtime).await;
    let (sock_b, addr_b) = bound_socket(&runtime).await;
    let mut readers = Vec::new();
    let mut writers: Vec<UdxAsyncStream> = Vec::new();
    for i in 0..PAIRS {
        let a = runtime.create_stream(1 + i).await.expect("stream a");
        let b = runtime.create_stream(100 + i).await.expect("stream b");
        a.connect(&sock_a, 100 + i, addr_b)
            .await
            .expect("connect a");
        b.connect(&sock_b, 1 + i, addr_a).await.expect("connect b");
        b.set_recv_window_max(65_536);
        readers.push(b.into_async_stream());
        writers.push(a.into_async_stream());
    }
    for writer in &mut writers {
        for _ in 0..8 {
            let write = writer.write_all(&[7u8; CHUNK]);
            if tokio::time::timeout(Duration::from_millis(200), write)
                .await
                .is_err()
            {
                break;
            }
        }
    }
    let weaks: Vec<_> = writers
        .iter()
        .map(|w| std::sync::Arc::downgrade(&w.inner))
        .collect();
    // when: the writers are dropped
    drop(writers);
    // then: the queues are released by 11 s
    report("t=0s", &weaks);
    tokio::time::sleep(Duration::from_secs(5)).await;
    report("t=5s", &weaks);
    tokio::time::sleep(Duration::from_secs(6)).await;
    let alive = report("t=11s", &weaks);
    assert_eq!(alive, 0, "streams still alive at 11 s");
    drop(readers);
}

#[test]
fn drain_limit_is_four_rto_within_two_and_ten_seconds() {
    use super::super::close::drain_limit;
    let ms = Duration::from_millis;
    assert_eq!(drain_limit(ms(100)), Duration::from_secs(2));
    assert_eq!(drain_limit(ms(1000)), Duration::from_secs(4));
    assert_eq!(drain_limit(ms(30_000)), Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn drain_limit_frees_queues_while_inner_is_held() {
    // given: a writer whose peer never reads and advertises the smallest window
    let runtime = UdxRuntime::new().expect("runtime");
    let (sock_a, addr_a) = bound_socket(&runtime).await;
    let (sock_b, addr_b) = bound_socket(&runtime).await;
    let a = runtime.create_stream(1).await.expect("stream a");
    let b = runtime.create_stream(100).await.expect("stream b");
    a.connect(&sock_a, 100, addr_b).await.expect("connect a");
    b.connect(&sock_b, 1, addr_a).await.expect("connect b");
    b.set_recv_window_max(65_536);
    let reader = b.into_async_stream();
    let mut writer = a.into_async_stream();
    for _ in 0..8 {
        let write = writer.write_all(&[7u8; CHUNK]);
        if tokio::time::timeout(Duration::from_millis(200), write)
            .await
            .is_err()
        {
            break;
        }
    }
    // when: the writer is dropped while something else still holds its state
    let held = std::sync::Arc::clone(&writer.inner);
    drop(writer);
    tokio::time::sleep(Duration::from_secs(5)).await;
    // then: the drain limit freed the queues anyway
    let inner = held.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(queued_bytes(&inner), 0, "queues not released");
    assert!(inner.pending_writes.is_empty(), "pending writes remain");
    drop(inner);
    drop(reader);
}

/// Dropping with unsent data and a silent peer: the peer sees DESTROY, the stream is gone by `drain_limit(rto)`.
/// Since the processor waits for ACKs of sent packets, the exit is at `drain_limit` (the DESTROY is never acked), not at once.
#[tokio::test(start_paused = true)]
async fn drop_with_unsent_ends_within_drain_limit() {
    use super::super::close::drain_limit;
    use crate::native::header::{FLAG_DESTROY, Header};
    // given: a stream with a raw silent peer, a write that is queued
    let runtime = UdxRuntime::new().expect("runtime");
    let (sock, _addr) = bound_socket(&runtime).await;
    let raw = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stream = runtime.create_stream(1).await.expect("stream");
    stream
        .connect(&sock, 100, raw.local_addr().unwrap())
        .await
        .expect("connect");
    let mut adapter = stream.into_async_stream();
    adapter.write_all(&[7u8; 100]).await.unwrap();
    let weak = std::sync::Arc::downgrade(&adapter.inner);
    let limit = drain_limit(Duration::from_millis(u64::from(
        adapter.inner.lock().unwrap().rto,
    )));
    // when: dropped; the clock runs in 100 ms steps
    drop(adapter);
    let mut buf = [0u8; 2048];
    let mut destroy_seen = false;
    let mut gone_at = None;
    for step in 1..=130u32 {
        tokio::time::advance(Duration::from_millis(100)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        while let Ok((n, _)) = raw.try_recv_from(&mut buf) {
            destroy_seen |= Header::decode(&buf[..n]).is_ok_and(|h| h.has_flag(FLAG_DESTROY));
        }
        if weak.upgrade().is_none() {
            gone_at = Some(Duration::from_millis(u64::from(step) * 100));
            break;
        }
    }
    // then: the peer got DESTROY, the stream is gone by the limit (+ one step)
    let gone_at = gone_at.expect("stream still alive after 13 s");
    println!("gone at {gone_at:?}, limit {limit:?}");
    assert!(destroy_seen, "no DESTROY on the peer");
    assert!(
        gone_at <= limit + Duration::from_millis(100),
        "{gone_at:?} > {limit:?}"
    );
}
