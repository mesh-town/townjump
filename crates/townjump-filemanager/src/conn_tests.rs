use crate::limits::Limits;
use crate::opts::{FilemanagerOpts, config};
use std::time::Duration;
use townjump_jsval::JsValue;

fn opts(safe: bool) -> FilemanagerOpts {
    FilemanagerOpts {
        path: Some(JsValue::String(".".into())),
        password: Some(JsValue::String("s3cret".into())),
        safe_mode: safe,
        ..Default::default()
    }
}

#[test]
fn plain_mode_timeouts_unchanged() {
    let cfg = config(opts(false)).expect("config");
    assert_eq!(cfg.limits, Limits::plain());
    assert_eq!(cfg.limits.headers, Duration::from_secs(60));
    assert_eq!(cfg.limits.body_total, Duration::from_secs(300));
    assert_eq!(cfg.limits.idle, None);
}

#[test]
fn safe_mode_timeouts_are_short() {
    let cfg = config(opts(true)).expect("config");
    assert_eq!(cfg.limits.headers, Duration::from_secs(10));
    assert_eq!(cfg.limits.body_total, Duration::from_secs(120));
    assert_eq!(cfg.limits.idle, Some(Duration::from_secs(10)));
}
