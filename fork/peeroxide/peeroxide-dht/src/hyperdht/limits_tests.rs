use super::*;

#[test]
fn default_limits_are_all_none() {
    assert_eq!(StreamLimits::default().recv_window_max, None);
    assert_eq!(StreamLimits::default().send_window_max, None);
    assert_eq!(StreamLimits::default().write_high_watermark, None);
}

#[test]
fn limits_default_no_budget_auto_off() {
    assert_eq!(StreamLimits::default().recv_budget, None);
    assert!(!StreamLimits::default().recv_window_auto);
    assert!(NodeLimits::new(StreamLimits::default()).budget().is_none());
}

#[tokio::test]
async fn node_limits_apply_joins_streams_to_one_budget() {
    let limits = NodeLimits::new(StreamLimits {
        recv_budget: Some(1 << 20),
        recv_window_auto: true,
        ..StreamLimits::default()
    });
    let runtime = libudx::UdxRuntime::new().expect("runtime");
    let a = runtime
        .create_stream(1)
        .await
        .expect("stream")
        .into_async_stream();
    let b = runtime
        .create_stream(2)
        .await
        .expect("stream")
        .into_async_stream();
    limits.apply(&a);
    limits.apply(&b);
    let budget = limits.budget().expect("budget");
    assert_eq!((budget.limit(), budget.used()), (1 << 20, 0));
    // The node and the two streams hold the one counter.
    assert_eq!(std::sync::Arc::strong_count(budget), 3);
    let copy = limits.clone();
    assert!(std::sync::Arc::ptr_eq(
        copy.budget().expect("budget"),
        budget
    ));
}

#[tokio::test]
async fn apply_sets_only_the_given_knobs() {
    let runtime = libudx::UdxRuntime::new().expect("runtime");
    let stream = runtime.create_stream(1).await.expect("stream");
    let raw = stream.into_async_stream();
    let before = raw.recv_window_max();

    StreamLimits::default().apply(&raw);
    assert_eq!(raw.recv_window_max(), before);

    StreamLimits {
        recv_window_max: Some(131_072),
        ..StreamLimits::default()
    }
    .apply(&raw);
    assert_eq!(raw.recv_window_max(), 131_072);
}

/// A pair of streams over loopback; the reader (second) takes the node limits, does not read, and the writer
/// sends 1 MiB. Returns the budget bytes the reader holds once the count stops growing.
async fn held_by_idle_reader(recv_window_auto: bool) -> u64 {
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    let runtime = libudx::UdxRuntime::new().expect("runtime");
    let limits = NodeLimits::new(StreamLimits {
        recv_budget: Some(8 << 20),
        recv_window_auto,
        ..StreamLimits::default()
    });
    let any: SocketAddr = "127.0.0.1:0".parse().expect("addr");
    let sa = runtime.create_socket().await.expect("socket");
    let sb = runtime.create_socket().await.expect("socket");
    sa.bind(any).await.expect("bind");
    sb.bind(any).await.expect("bind");
    let (aa, ab) = (
        sa.local_addr().await.expect("addr"),
        sb.local_addr().await.expect("addr"),
    );
    let a = runtime.create_stream(1).await.expect("stream");
    let b = runtime.create_stream(2).await.expect("stream");
    a.connect(&sa, 2, ab).await.expect("connect");
    b.connect(&sb, 1, aa).await.expect("connect");
    let (mut writer, reader) = (a.into_async_stream(), b.into_async_stream());
    limits.apply(&reader);
    let sender = tokio::spawn(async move {
        let _ = writer.write_all(&vec![7u8; 1 << 20]).await;
        writer
    });
    let budget = limits.budget().expect("budget").clone();
    let (mut last, mut steady) = (u64::MAX, 0);
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let now = budget.used();
        steady = if now == last { steady + 1 } else { 0 };
        last = now;
        if steady >= 1 && now > 0 {
            break;
        }
    }
    sender.abort();
    drop(reader);
    last
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_limits_apply_turns_window_rule_on() {
    if std::env::var("UDX_FIX").is_ok_and(|v| v.contains("rwa")) {
        return; // the token turns the rule on without the field
    }
    let with_rule = held_by_idle_reader(true).await;
    assert!(
        with_rule <= 128 * 1024,
        "rule on: the reader holds {with_rule}"
    );
    let without = held_by_idle_reader(false).await;
    assert!(
        without >= 512 * 1024,
        "rule off: the reader holds {without}"
    );
}
