// Tests for `Transport::of`, its labels and `client_transport`.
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

/// Record kinds of the client table: (`udp`, `tagged`, has `port`).
type Record = (Option<JsValue>, Option<JsValue>, bool);

fn tcp_record() -> Record {
    (None, None, true)
}

fn udp_record() -> Record {
    (Some(JsValue::Bool(true)), None, true)
}

fn tagged_record() -> Record {
    (Some(text("both")), Some(JsValue::Bool(true)), true)
}

fn untagged_record() -> Record {
    (Some(text("both")), None, true)
}

fn no_record() -> Record {
    (None, None, false)
}

fn choose(flag: Option<&JsValue>, rec: &Record) -> (Transport, Option<ClientNotice>) {
    client_transport(flag, rec.0.as_ref(), rec.1.as_ref(), rec.2)
}

#[test]
fn client_mode_follows_a_tagged_record() {
    let rec = tagged_record();
    let cases = [
        (None, None),
        (Some(text("both")), None),
        (Some(JsValue::Bool(true)), Some(ClientNotice::ServerBoth)),
        (Some(JsValue::Bool(false)), Some(ClientNotice::ServerBoth)),
    ];
    for (flag, notice) in cases {
        assert_eq!(
            choose(flag.as_ref(), &rec),
            (Transport::Both, notice),
            "{flag:?}"
        );
    }
}

#[test]
fn client_both_flag_follows_a_plain_record() {
    let flag = text("both");
    let udp_false = (Some(text("false")), None, true);
    assert_eq!(
        choose(Some(&flag), &tcp_record()),
        (Transport::Tcp, Some(ClientNotice::ServerTcpOnly))
    );
    for rec in [udp_record(), udp_false] {
        assert_eq!(
            choose(Some(&flag), &rec),
            (Transport::Udp, Some(ClientNotice::ServerUdpOnly))
        );
    }
}

#[test]
fn client_both_flag_wins_without_a_clear_record() {
    let flag = text("both");
    for rec in [untagged_record(), no_record()] {
        assert_eq!(choose(Some(&flag), &rec), (Transport::Both, None));
    }
}

#[test]
fn client_holesail_cells_do_not_change() {
    let records = [tcp_record(), udp_record(), untagged_record(), no_record()];
    for rec in &records {
        // No flag: the record decides. Flag `true`: UDP, whatever the record says.
        let by_record = Transport::of_record(rec.0.as_ref(), rec.1.as_ref());
        assert_eq!(choose(None, rec), (by_record, None), "{rec:?}");
        assert_eq!(
            choose(Some(&JsValue::Bool(true)), rec),
            (Transport::Udp, None),
            "{rec:?}"
        );
    }
}
