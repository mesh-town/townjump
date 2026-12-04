// Tests of `udp_value`: `--tcp --udp` is the mode `both` (townjump only), other values of `--udp` pass as before.
use super::*;
use crate::cli::argv::parse_argv;

fn parse(argv: &[&str]) -> JsValue {
    parse_argv(argv.iter().map(|s| (*s).to_owned()).collect()).expect("parse")
}

fn server_udp(argv: &[&str]) -> Option<JsValue> {
    server_opts(&parse(argv)).udp
}

fn both() -> Option<JsValue> {
    Some(JsValue::String("both".into()))
}

#[test]
fn tcp_and_udp_give_both_in_either_order() {
    assert_eq!(server_udp(&["--live", "53", "--tcp", "--udp"]), both());
    assert_eq!(server_udp(&["--live", "53", "--udp", "--tcp"]), both());
    assert_eq!(server_udp(&["--tcp", "--udp", "--live", "53"]), both());
}

#[test]
fn tcp_alone_leaves_udp_unset() {
    assert_eq!(server_udp(&["--live", "53", "--tcp"]), None);
    assert_eq!(client_opts(&parse(&["KEY", "--tcp"])).udp, None);
}

#[test]
fn udp_values_pass_as_before() {
    assert_eq!(
        server_udp(&["--live", "53", "--udp"]),
        Some(JsValue::Bool(true))
    );
    assert_eq!(server_udp(&["--live", "53", "--udp", "both"]), both());
    assert_eq!(
        server_udp(&["--live", "53", "--udp", "Both"]),
        Some(JsValue::String("Both".into()))
    );
}

#[test]
fn tcp_is_truthy_by_js_rules() {
    assert_eq!(
        server_udp(&["--live", "53", "--tcp=false", "--udp"]),
        both()
    );
    assert_eq!(
        server_udp(&["--live", "53", "--no-tcp", "--udp"]),
        Some(JsValue::Bool(true))
    );
    assert_eq!(
        server_udp(&["--live", "53", "--tcp", "--no-udp"]),
        Some(JsValue::Bool(false))
    );
    assert_eq!(
        server_udp(&["--live", "53", "--tcp", "--udp=false"]),
        both()
    );
}

#[test]
fn client_takes_both_from_tcp_and_udp() {
    let opts = client_opts(&parse(&["KEY", "--tcp", "--udp"]));
    assert_eq!(opts.udp, both());
    assert_eq!(opts.key, Some(JsValue::String("KEY".into())));
}
