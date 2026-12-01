//! Tests of `UDX_FIX` parsing.
use super::*;

fn mode_of(pace: bool, ackstep: bool) -> Mode {
    Mode { pace, ackstep }
}

#[test]
fn empty_means_pace_and_ackstep() {
    assert_eq!(parse(""), mode_of(true, true));
}

#[test]
fn pace_and_ackstep_tokens_change_nothing() {
    assert_eq!(parse("pace"), mode_of(true, true));
    assert_eq!(parse("ackstep"), mode_of(true, true));
    assert_eq!(parse("pace,ackstep"), mode_of(true, true));
}

#[test]
fn legacy_turns_pace_and_ackstep_off() {
    assert_eq!(parse("legacy"), mode_of(false, false));
    assert_eq!(parse("pace,ackstep,legacy"), mode_of(false, false));
    assert_eq!(parse("legacy,pace"), mode_of(false, false));
}

#[test]
fn rack_token_changes_nothing() {
    assert_eq!(parse("rack"), parse(""));
    assert_eq!(parse("legacy,rack"), parse("legacy"));
    assert_eq!(parse(" rack , legacy"), parse("legacy"));
}

#[test]
fn unknown_token_is_ignored() {
    assert_eq!(parse("nope"), mode_of(true, true));
    assert_eq!(parse("nope, legacy"), mode_of(false, false));
}

#[test]
fn pacer_debt_tokens() {
    assert!(parse_pacer_debt(""));
    assert!(parse_pacer_debt("pacerdebt"));
    assert!(parse_pacer_debt("pace,rack,nope"));
    assert!(!parse_pacer_debt("nodebt"));
    assert!(!parse_pacer_debt("pace, nodebt"));
    assert!(!parse_pacer_debt("legacy"));
    assert!(!parse_pacer_debt("pacerdebt,nodebt"));
    // the debt token does not touch `Mode`
    assert_eq!(parse("pacerdebt"), parse(""));
    assert_eq!(parse("nodebt"), parse(""));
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
