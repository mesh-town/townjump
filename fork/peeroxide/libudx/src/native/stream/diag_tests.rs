//! `UDX_DIAG` parsing: pure `parse`, the environment is not touched.
use super::diag::{Mode, parse};

fn mode(z: bool, r: bool) -> Mode {
    Mode { z, r }
}

#[test]
fn empty_value_leaves_probes_off() {
    assert_eq!(parse(""), mode(false, false));
}

#[test]
fn single_tokens() {
    assert_eq!(parse("z"), mode(true, false));
    assert_eq!(parse("r"), mode(false, true));
}

#[test]
fn combined_tokens_and_unknown_ones() {
    assert_eq!(parse("z,r"), mode(true, true));
    assert_eq!(parse("r, z"), mode(true, true));
    assert_eq!(parse("x,zz"), mode(false, false));
}

#[test]
fn removed_f1_tokens_are_ignored() {
    assert_eq!(parse("f1"), mode(false, false));
    assert_eq!(parse("nof1"), mode(false, false));
    assert_eq!(parse("z,nof1"), mode(true, false));
    assert_eq!(parse("r, nof1"), mode(false, true));
}
