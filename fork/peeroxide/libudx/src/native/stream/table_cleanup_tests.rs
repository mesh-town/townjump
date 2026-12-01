// JS: libudx/src/udx.c
//! The stream entry in the socket table is removed on any end of the adapter: drop, `abort`, normal close; related — `processor_task.rs`, `handle.rs`.

use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::native::async_stream::UdxAsyncStream;
use crate::native::runtime::UdxRuntime;
use crate::native::socket::UdxSocket;

async fn bound_socket(runtime: &UdxRuntime) -> (UdxSocket, SocketAddr) {
    let socket = runtime.create_socket().await.expect("create_socket");
    socket
        .bind("127.0.0.1:0".parse().expect("addr"))
        .await
        .expect("bind");
    let addr = socket.local_addr().await.expect("local_addr");
    (socket, addr)
}

fn table_len(socket: &UdxSocket) -> usize {
    let streams = socket.streams_ref();
    let guard = streams.lock().unwrap_or_else(|e| e.into_inner());
    guard.len()
}

/// Polling every 10 ms up to `limit`: after `abort()` the task's future is destroyed on the nearest tick.
async fn wait_table_len_within(socket: &UdxSocket, n: usize, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while table_len(socket) != n {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}

/// A closed stream's entry stays as a tombstone for 20 s and more (`linger.rs`); the test runs the clock past it
/// instead of waiting: pause, advance in 1 s steps (tasks get turns between them), resume real time.
async fn run_clock_past_linger() {
    tokio::time::pause();
    for _ in 0..70 {
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    tokio::time::resume();
}

const LINGER_WAIT: Duration = Duration::from_secs(3);

async fn wait_table_len(socket: &UdxSocket, n: usize) {
    run_clock_past_linger().await;
    let ok = wait_table_len_within(socket, n, LINGER_WAIT).await;
    assert!(ok, "table has {} entries, expected {n}", table_len(socket));
}

/// Two bound sockets with addresses.
struct Sockets {
    a: UdxSocket,
    addr_a: SocketAddr,
    b: UdxSocket,
    addr_b: SocketAddr,
}

/// Streams `ids_a[i]` on A and `ids_b[i]` on B, connected to each other; adapters A and B.
async fn pairs(
    runtime: &UdxRuntime,
    sockets: &Sockets,
    ids: &[(u32, u32)],
) -> Vec<(UdxAsyncStream, UdxAsyncStream)> {
    let Sockets {
        a: socket_a,
        addr_a,
        b: socket_b,
        addr_b,
    } = sockets;
    let mut out = Vec::new();
    for &(id_a, id_b) in ids {
        let a = runtime.create_stream(id_a).await.expect("stream a");
        let b = runtime.create_stream(id_b).await.expect("stream b");
        a.connect(socket_a, id_b, *addr_b).await.expect("connect a");
        b.connect(socket_b, id_a, *addr_a).await.expect("connect b");
        out.push((a.into_async_stream(), b.into_async_stream()));
    }
    out
}

async fn two_sockets(runtime: &UdxRuntime) -> Sockets {
    let (a, addr_a) = bound_socket(runtime).await;
    let (b, addr_b) = bound_socket(runtime).await;
    Sockets {
        a,
        addr_a,
        b,
        addr_b,
    }
}

#[tokio::test]
async fn dropped_stream_leaves_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    assert_eq!(table_len(&sockets.a), 1);
    let (a, _b) = set.remove(0);
    drop(a);
    wait_table_len(&sockets.a, 0).await;
}

#[tokio::test]
async fn several_dropped_streams_leave_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let set = pairs(&runtime, &sockets, &[(1, 11), (2, 12), (3, 13)]).await;
    assert_eq!(table_len(&sockets.a), 3);
    let mut keep_b = Vec::new();
    for (expected, (a, b)) in [2, 1, 0].into_iter().zip(set) {
        drop(a);
        keep_b.push(b);
        wait_table_len(&sockets.a, expected).await;
    }
}

#[tokio::test]
async fn aborted_stream_leaves_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    assert_eq!(table_len(&sockets.a), 1);
    let (a, _b) = set.remove(0);
    a.abort();
    wait_table_len(&sockets.a, 0).await;
}

#[tokio::test]
async fn dropped_stream_with_unsent_data_keeps_entry_until_processor_exits_then_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    let (mut a, _b) = set.remove(0);
    // a write without waiting for ACK: unsent data stays in the queue
    // Several rounds of the send window; under `UDX_FIX=rwa` the peer window starts at 64 KiB and nobody reads,
    // so 48 KiB (still more than the initial send window) is all that can leave.
    let n = if fix::rwa_k().is_some() {
        48 * 1024
    } else {
        512 * 1024
    };
    a.write_all(&vec![7u8; n]).await.expect("write");
    assert_eq!(table_len(&sockets.a), 1);
    drop(a);
    // without await: the processor task is still alive, so the entry is held
    assert_eq!(table_len(&sockets.a), 1);
    run_clock_past_linger().await;
    let ok = wait_table_len_within(&sockets.a, 0, Duration::from_secs(3)).await;
    assert!(ok, "entry not removed after the processor exited");
}

#[tokio::test]
async fn finished_stream_leaves_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    let (mut a, mut b) = set.remove(0);
    a.shutdown().await.expect("shutdown a");
    b.shutdown().await.expect("shutdown b");
    let mut rest = Vec::new();
    a.read_to_end(&mut rest).await.expect("read a");
    b.read_to_end(&mut rest).await.expect("read b");
    assert_eq!(table_len(&sockets.a), 1);
    drop(a);
    wait_table_len(&sockets.a, 0).await;
}

/// Ids on one socket repeat (relay and swarm have separate counters): the guard of the old task
/// must not remove the entry of the successor that took the same id before the future was destroyed.
#[tokio::test]
async fn dropped_stream_does_not_remove_its_successors_entry() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    let (a, _b) = set.remove(0);
    drop(a);
    // create_stream does not yield to the scheduler: the old task is not destroyed yet
    let successor = runtime.create_stream(1).await.expect("successor");
    successor.register(&sockets.a).expect("register");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(table_len(&sockets.a), 1, "successor entry removed");
}

/// The closed stream's tombstone must not take the id of a live successor (`not_ours` in `linger.rs`):
/// the entry stays the successor's channel and the old peer's DATA reaches it instead of getting DESTROY.
#[tokio::test]
async fn tombstone_does_not_take_successors_id() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let mut set = pairs(&runtime, &sockets, &[(1, 2)]).await;
    let (a, _b) = set.remove(0);
    drop(a);
    let successor = runtime.create_stream(1).await.expect("successor");
    successor.register(&sockets.a).expect("register");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mine = successor.incoming_tx.as_ref().expect("successor tx");
    {
        let streams = sockets.a.streams_ref();
        let map = streams.lock().unwrap_or_else(|e| e.into_inner());
        let live = map.get(&1).expect("entry for id 1");
        assert!(
            live.same_channel(mine),
            "entry of id 1 is not the successor's"
        );
    }
    // DATA to id 1 from the old peer's own address: header `[ff 01 flags 0 id window seq ack]`, payload "x"
    let mut packet = vec![0xff, 0x01, 0x01, 0];
    packet.extend_from_slice(&1u32.to_le_bytes());
    packet.extend_from_slice(&1_000_000u32.to_le_bytes());
    packet.extend_from_slice(&[0u8; 8]);
    packet.push(b'x');
    sockets.b.send_to(&packet, sockets.addr_a).expect("send");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut rx_slot = successor
        .incoming_rx
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rx = rx_slot.as_mut().expect("successor rx");
    assert!(
        rx.try_recv().is_ok(),
        "DATA for id 1 did not reach the successor"
    );
}

#[tokio::test]
async fn registered_unconnected_stream_leaves_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let stream = runtime.create_stream(1).await.expect("stream");
    stream.register(&sockets.a).expect("register");
    assert_eq!(table_len(&sockets.a), 1);
    drop(stream.into_async_stream());
    assert!(
        wait_table_len_within(&sockets.a, 0, Duration::from_secs(2)).await,
        "no tombstone expected: entry must go within 2 s"
    );
}

#[tokio::test]
async fn firewall_hook_stream_leaves_table_empty() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let stream = runtime.create_stream(1).await.expect("stream");
    stream
        .set_firewall_hook(&sockets.a, 2, |_, _, _| true)
        .expect("set_firewall_hook");
    assert_eq!(table_len(&sockets.a), 1);
    drop(stream.into_async_stream());
    assert!(
        wait_table_len_within(&sockets.a, 0, Duration::from_secs(2)).await,
        "no tombstone expected: entry must go within 2 s"
    );
}

/// Closed streams of both kinds (END exchange and abandoned) leave tombstones that expire; the table ends empty.
#[tokio::test]
async fn hundred_closed_streams_leave_table_empty_after_linger() {
    let runtime = UdxRuntime::new().expect("runtime");
    let sockets = two_sockets(&runtime).await;
    let ids: Vec<(u32, u32)> = (1..=100).map(|i| (i, 1000 + i)).collect();
    let set = pairs(&runtime, &sockets, &ids).await;
    for (i, (mut a, mut b)) in set.into_iter().enumerate() {
        if i < 50 {
            a.shutdown().await.expect("shutdown a");
            b.shutdown().await.expect("shutdown b");
            let mut rest = Vec::new();
            a.read_to_end(&mut rest).await.expect("read a");
            b.read_to_end(&mut rest).await.expect("read b");
        }
        drop(a);
        drop(b);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(table_len(&sockets.a) > 0, "no tombstones on A");
    assert!(table_len(&sockets.b) > 0, "no tombstones on B");
    run_clock_past_linger().await;
    let limit = Duration::from_secs(3);
    assert!(
        wait_table_len_within(&sockets.a, 0, limit).await,
        "A not empty"
    );
    assert!(
        wait_table_len_within(&sockets.b, 0, limit).await,
        "B not empty"
    );
}
