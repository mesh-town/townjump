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
