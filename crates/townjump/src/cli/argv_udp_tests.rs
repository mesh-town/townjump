// Tests of `cli::argv` for the value of `--udp`: `--udp both` (townjump only) reaches the options as the string `both`,
// a bare `--udp` stays `true`, as in minimist.
use super::*;
use townjump_jsval::JsValue;

fn parse(argv: &[&str]) -> JsValue {
    parse_argv(argv.iter().map(|s| (*s).to_owned()).collect()).expect("parse")
}

fn get<'a>(parsed: &'a JsValue, key: &str) -> Option<&'a JsValue> {
    let JsValue::Object(entries) = parsed else {
        panic!("an object was expected, not {parsed:?}")
    };
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

#[test]
fn udp_both_is_the_string_both_with_a_space_or_an_equals_sign() {
    for argv in [
        ["--live", "3000", "--udp", "both"],
        ["--live", "3000", "--udp=both", "--x"],
    ] {
        let parsed = parse(&argv);
        assert_eq!(get(&parsed, "udp"), Some(&JsValue::String("both".into())));
        assert_eq!(get(&parsed, "live"), Some(&JsValue::Number(3000.0)));
    }
}

#[test]
fn udp_without_a_value_is_true_as_before() {
    for argv in [["--live", "3000", "--udp"], ["--udp", "--live", "3000"]] {
        let parsed = parse(&argv);
        assert_eq!(get(&parsed, "udp"), Some(&JsValue::Bool(true)));
        assert_eq!(get(&parsed, "live"), Some(&JsValue::Number(3000.0)));
    }
}

#[test]
fn a_flag_before_the_key_takes_the_key_as_its_value() {
    let parsed = parse(&["--tcp", "--udp", "KEY"]);
    assert_eq!(get(&parsed, "udp"), Some(&JsValue::String("KEY".into())));
    assert_eq!(get(&parsed, "_"), Some(&JsValue::Array(vec![])));
}
