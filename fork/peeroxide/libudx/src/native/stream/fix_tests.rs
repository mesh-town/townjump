//! Tests of `UDX_FIX` parsing.
use super::*;

#[test]
fn pacer_debt_tokens() {
    assert!(parse_pacer_debt(""));
    assert!(parse_pacer_debt("pacerdebt"));
    assert!(parse_pacer_debt("pace,rack,nope"));
    assert!(!parse_pacer_debt("nodebt"));
    assert!(!parse_pacer_debt("pace, nodebt"));
    assert!(parse_pacer_debt("legacy"), "legacy is ignored");
    assert!(!parse_pacer_debt("pacerdebt,nodebt"));
}

#[test]
fn fix_parses_rwa_tokens() {
    assert_eq!(parse_rwa("rwa"), Some(2));
    assert_eq!(parse_rwa("rwa2"), Some(2));
    assert_eq!(parse_rwa("rwa4"), Some(4));
    assert_eq!(parse_rwa("rwa8"), Some(8));
    assert_eq!(parse_rwa("legacy, rwa3"), Some(3));
    assert_eq!(parse_rwa(""), None);
    assert_eq!(parse_rwa("rwa1"), None);
    assert_eq!(parse_rwa("rwa9"), None);
    assert_eq!(parse_rwa("rwa02"), None);
    assert_eq!(parse_rwa("nodebt"), None);
}

/// Child half of `debt_mode_line_logged_once`: runs only when the parent sets the marker variable.
#[test]
fn debt_mode_line_child() {
    if std::env::var_os("UDX_TEST_DEBT_CHILD").is_none() {
        return;
    }
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    let first = pacer_debt();
    // later reads, also through new buckets, must not log again
    assert_eq!(pacer_debt(), first);
    let _bucket = crate::native::congestion::pacing::TokenBucket::new();
    assert_eq!(pacer_debt(), first);
}

/// Runs this test binary again with `UDX_FIX = fix` and returns the lines of its log that mention the pacer debt.
fn debt_lines_with(fix: &str) -> Vec<String> {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native::stream::fix::tests::debt_mode_line_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("UDX_TEST_DEBT_CHILD", "1")
        .env("UDX_FIX", fix)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "child failed: {text}");
    assert!(text.contains("1 passed"), "child did not run: {text}");
    text.lines()
        .filter(|l| l.contains("pacer debt"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn debt_mode_line_logged_once() {
    // default: one debug line "on"
    let on = debt_lines_with("");
    assert_eq!(on.len(), 1, "{on:?}");
    assert!(
        on[0].contains("DEBUG") && on[0].contains("pacer debt on"),
        "{on:?}"
    );
    // `nodebt`: one info line "off"
    let off = debt_lines_with("nodebt");
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(
        off[0].contains("INFO") && off[0].contains("pacer debt off"),
        "{off:?}"
    );
}
