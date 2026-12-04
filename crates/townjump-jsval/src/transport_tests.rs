// Tests for `Transport::of` and its labels.
use super::*;

fn text(s: &str) -> JsValue {
    JsValue::String(s.to_owned())
}

#[test]
fn absent_or_falsy_udp_is_tcp() {
    for udp in [
        None,
        Some(JsValue::Null),
        Some(JsValue::Bool(false)),
        Some(JsValue::Number(0.0)),
        Some(text("")),
    ] {
        assert_eq!(Transport::of(udp.as_ref()), Transport::Tcp, "{udp:?}");
    }
}

#[test]
fn truthy_udp_is_udp_including_the_string_false() {
    for udp in [
        JsValue::Bool(true),
        JsValue::Number(1.0),
        text("false"),
        text("yes"),
    ] {
        assert_eq!(Transport::of(Some(&udp)), Transport::Udp, "{udp:?}");
    }
}

#[test]
fn transport_of_exact_both() {
    assert_eq!(Transport::of(Some(&text("both"))), Transport::Both);
    for udp in [text("Both"), text("BOTH"), text("x"), JsValue::Bool(true)] {
        assert_eq!(Transport::of(Some(&udp)), Transport::Udp, "{udp:?}");
    }
    for udp in [None, Some(JsValue::Bool(false)), Some(JsValue::Null)] {
        assert_eq!(Transport::of(udp.as_ref()), Transport::Tcp, "{udp:?}");
    }
}

#[test]
fn record_both_needs_the_marker() {
    let both = text("both");
    let yes = JsValue::Bool(true);
    assert_eq!(
        Transport::of_record(Some(&both), Some(&yes)),
        Transport::Both
    );
    for tagged in [None, Some(JsValue::Bool(false)), Some(text("true"))] {
        let got = Transport::of_record(Some(&both), tagged.as_ref());
        assert_eq!(got, Transport::Udp, "{tagged:?}");
    }
    assert_eq!(Transport::of_record(Some(&yes), Some(&yes)), Transport::Udp);
    assert_eq!(Transport::of_record(None, Some(&yes)), Transport::Tcp);
}

#[test]
fn labels_and_halves() {
    assert_eq!(
        [Transport::Tcp, Transport::Udp, Transport::Both].map(Transport::label),
        ["tcp", "udp", "tcp+udp"]
    );
    assert!(Transport::Both.has_tcp() && Transport::Both.has_udp());
    assert!(Transport::Tcp.has_tcp() && !Transport::Tcp.has_udp());
    assert!(!Transport::Udp.has_tcp() && Transport::Udp.has_udp());
}
