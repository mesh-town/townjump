// Tests for `--tcp --udp` (townjump only): a record with `"udp":"both"` and `"tagged":true` (or the flag `--udp both`)
// makes the client listen for TCP and UDP on one port and start every DHT stream with the tag byte (0x01 TCP,
// 0x02 UDP; townjump-pipe/src/mux.rs).
use crate::ConnectArgs;
use crate::support::*;
use tokio::io::AsyncWriteExt;

fn both_record(port: u16) -> Opts {
    Opts::record(format!(
        r#"{{"host":"127.0.0.1","udp":"both","port":{port},"tagged":true}}"#
    ))
}

/// A port that is free for TCP and for UDP at the moment of the call.
fn free_both_port() -> u16 {
    loop {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 0");
        let port = tcp.local_addr().expect("local_addr").port();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

async fn started(port: u16) -> Fixture {
    let mut f = setup(both_record(port)).await;
    f.connect_ok(ConnectArgs::default()).await;
    f.wait_listening().await;
    f
}

#[tokio::test]
async fn a_tcp_connection_opens_a_stream_that_starts_with_the_tcp_tag() {
    let port = free_both_port();
    let f = started(port).await;
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let mut client = tcp_connect(port).await;
    client.write_all(b"ping").await.expect("write");
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 5).await, b"\x01ping");
    conn.stream.write_all(b"pong").await.expect("write");
    assert_eq!(read_n(&mut client, 4).await, b"pong");
}

#[tokio::test]
async fn the_tag_is_sent_before_the_local_application_writes_anything() {
    // Server-speaks-first services (SSH, SMTP) need the tag to reach the server on its own.
    let port = free_both_port();
    let f = started(port).await;
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let _client = tcp_connect(port).await;
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 1).await, b"\x01");
}

#[tokio::test]
async fn a_datagram_on_the_same_port_opens_a_stream_that_starts_with_the_udp_tag() {
    let port = free_both_port();
    let f = started(port).await;
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let socket = udp_socket().await;
    socket
        .send_to(b"hello", ("127.0.0.1", port))
        .await
        .expect("send_to");
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 10).await, b"\x02\0\0\0\x05hello");
    conn.stream
        .write_all(b"\0\0\0\x03abc")
        .await
        .expect("write");
    let mut buf = [0u8; 16];
    let (n, _) = within("reply datagram", socket.recv_from(&mut buf))
        .await
        .expect("recv_from");
    assert_eq!(&buf[..n], b"abc");
}

#[tokio::test]
async fn info_and_log_name_both_protocols() {
    let port = free_both_port();
    let f = started(port).await;
    assert_eq!(f.info().protocol, "tcp+udp");
    let want = format!("[INFO] Proxy listening on 127.0.0.1:{port} for TCP and UDP");
    assert!(f.lines().contains(&want), "{:?}", f.lines());
}

#[tokio::test]
async fn bind_both_releases_tcp_on_udp_error() {
    let port = free_both_port();
    let holder = std::net::UdpSocket::bind(("127.0.0.1", port)).expect("hold udp");
    let mut f = setup(both_record(port)).await;
    f.connect_ok(ConnectArgs::default()).await;
    let message = f.next_fatal().await.to_lowercase();
    assert!(message.contains("eaddrinuse"), "{message}");
    drop(holder);
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("TCP port is still held");
}

#[tokio::test]
async fn client_merge_both_needs_marker() {
    let flag = ConnectArgs {
        udp: Some(text("both")),
        ..ConnectArgs::default()
    };
    for (marker, args, want) in [
        ("", ConnectArgs::default(), "udp"),
        (r#","tagged":true"#, ConnectArgs::default(), "tcp+udp"),
        ("", flag, "tcp+udp"),
    ] {
        // Each case has its own port: a proxy of an earlier case may still hold the previous one.
        let port = free_both_port();
        let record = format!(r#"{{"host":"127.0.0.1","udp":"both","port":{port}{marker}}}"#);
        let mut f = setup(Opts::record(record.as_str())).await;
        f.connect_ok(args).await;
        f.wait_listening().await;
        assert_eq!(f.info().protocol, want, "{record}");
    }
}

#[tokio::test]
async fn both_warns_once() {
    let f = started(free_both_port()).await;
    let warning = format!("[WARN] {}", townjump_pipe::BOTH_WARNING);
    let count = f.lines().iter().filter(|l| **l == warning).count();
    assert_eq!(count, 1, "{:?}", f.lines());
}

#[tokio::test]
async fn client_warns_only_in_both() {
    let warning = format!("[WARN] {}", townjump_pipe::BOTH_WARNING);
    let tcp_port = free_both_port();
    let udp_port = free_both_port();
    let untagged_port = free_both_port();
    let both_port = free_both_port();
    let cases = [
        (format!(r#"{{"host":"127.0.0.1","port":{tcp_port}}}"#), 0),
        (
            format!(r#"{{"host":"127.0.0.1","udp":true,"port":{udp_port}}}"#),
            0,
        ),
        (
            format!(r#"{{"host":"127.0.0.1","udp":"both","port":{untagged_port}}}"#),
            0,
        ),
        (
            format!(r#"{{"host":"127.0.0.1","udp":"both","port":{both_port},"tagged":true}}"#),
            1,
        ),
    ];
    for (record, want) in cases {
        let mut f = setup(Opts::record(record.as_str())).await;
        f.connect_ok(ConnectArgs::default()).await;
        f.wait_listening().await;
        let count = f.lines().iter().filter(|l| **l == warning).count();
        assert_eq!(count, want, "{record}");
    }
}

#[tokio::test]
async fn bind_both_port_zero_shares_the_port() {
    let record = r#"{"host":"127.0.0.1","udp":"both","port":0,"tagged":true}"#;
    let mut f = setup(Opts::record(record)).await;
    f.connect_ok(ConnectArgs::default()).await;
    f.wait_listening().await;
    let Some(crate::connect::Proxy::Both(tcp, udp)) = &f.client.proxy else {
        panic!("not a both proxy");
    };
    let (tcp_port, udp_port) = (tcp.local_addr.port(), udp.local_addr.port());
    assert_ne!(tcp_port, 0);
    assert_eq!(tcp_port, udp_port);
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let socket = udp_socket().await;
    socket
        .send_to(b"hello", ("127.0.0.1", udp_port))
        .await
        .expect("send_to");
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 10).await, b"\x02\0\0\0\x05hello");
}

#[tokio::test]
async fn both_close_releases_tcp_and_udp() {
    let port = free_both_port();
    let mut f = started(port).await;
    f.client.destroy().await.expect("destroy");
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("TCP port is still held");
    std::net::UdpSocket::bind(("127.0.0.1", port)).expect("UDP port is still held");
}

fn flagged(flag: &str) -> ConnectArgs {
    ConnectArgs {
        udp: Some(text(flag)),
        ..ConnectArgs::default()
    }
}

fn warn_count(f: &Fixture, text: &str) -> usize {
    let warning = format!("[WARN] {text}");
    f.lines().iter().filter(|l| **l == warning).count()
}

#[tokio::test]
async fn client_with_both_flag_follows_a_tcp_record() {
    let port = free_both_port();
    let record = format!(r#"{{"host":"127.0.0.1","port":{port}}}"#);
    let mut f = setup(Opts::record(record)).await;
    f.connect_ok(flagged("both")).await;
    f.wait_listening().await;
    assert_eq!(f.info().protocol, "tcp");
    let notice = "the server forwards TCP only; the client ignores --tcp --udp";
    assert_eq!(warn_count(&f, notice), 1, "{:?}", f.lines());
    assert_eq!(warn_count(&f, townjump_pipe::BOTH_WARNING), 0);
    assert_eq!(f.client.notice(), Some(notice));
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let mut client = tcp_connect(port).await;
    client.write_all(b"ping").await.expect("write");
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 4).await, b"ping");
}

#[tokio::test]
async fn client_with_udp_flag_uses_both_for_a_tagged_record() {
    let port = free_both_port();
    let mut f = setup(both_record(port)).await;
    f.connect_ok(flagged_true()).await;
    f.wait_listening().await;
    assert_eq!(f.info().protocol, "tcp+udp");
    let notice = "the server forwards TCP and UDP; the client ignores its --udp flag and uses both";
    assert_eq!(warn_count(&f, notice), 1, "{:?}", f.lines());
    let mut server = remote(&f.factory, PUBLIC_PK).await;
    let socket = udp_socket().await;
    socket
        .send_to(b"hello", ("127.0.0.1", port))
        .await
        .expect("send_to");
    let mut conn = server.next().await;
    assert_eq!(read_n(&mut conn.stream, 10).await, b"\x02\0\0\0\x05hello");
}

fn flagged_true() -> ConnectArgs {
    ConnectArgs {
        udp: Some(townjump_jsval::JsValue::Bool(true)),
        ..ConnectArgs::default()
    }
}

#[tokio::test]
async fn client_with_both_flag_and_no_record_uses_both() {
    for record in [
        None,
        Some(r#"{"host":"127.0.0.1","udp":"both","port":PORT}"#),
    ] {
        let port = free_both_port();
        let opts = record.map_or_else(Opts::default, |r| {
            Opts::record(r.replace("PORT", &port.to_string()))
        });
        let mut f = setup(opts).await;
        let args = ConnectArgs {
            port: Some(townjump_jsval::JsValue::Number(f64::from(port))),
            ..flagged("both")
        };
        f.connect_ok(args).await;
        f.wait_listening().await;
        assert_eq!(f.info().protocol, "tcp+udp");
        assert_eq!(f.client.notice(), None);
        let lines = f.lines().join("\n");
        assert!(!lines.contains("the client ignores"), "{lines}");
    }
}
