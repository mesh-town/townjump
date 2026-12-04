// Tests for `--tcp --udp` (townjump only): one server forwards tagged DHT streams to the TCP or the UDP service
// on the same port; the record says `"udp":"both"` and `"tagged":true`, `info.protocol` is `tcp+udp`; an untagged
// stream is dropped; the server warns once that Holesail peers cannot use the mode.
use super::fixture::*;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;
use townjump_dht::DhtConnection;
use townjump_jsval::JsValue;
use townjump_pipe::{StreamKind, send_kind};

/// A TCP and a UDP service on the same port, and a `--tcp --udp` server forwarding to it.
struct Both {
    fx: Fixture,
    tcp: TcpListener,
    udp: UdpSocket,
}

async fn both() -> Both {
    // The UDP port with the same number may belong to another test: take the next free pair.
    let (tcp, udp) = loop {
        let tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind tcp");
        let port = tcp.local_addr().expect("addr").port();
        if let Ok(udp) = UdpSocket::bind(("127.0.0.1", port)).await {
            break (tcp, udp);
        }
    };
    let port = tcp.local_addr().expect("addr").port();
    let fx = Fixture::started(Setup {
        port: JsValue::Number(f64::from(port)),
        udp: Some(JsValue::String("both".into())),
        ..Setup::default()
    })
    .await;
    Both { fx, tcp, udp }
}

impl Both {
    async fn tagged(&self, kind: StreamKind) -> DhtConnection {
        let mut conn = self.fx.connect_as(server_pair()).await.expect("connect");
        send_kind(&mut conn.stream, kind).await.expect("tag");
        conn
    }

    async fn accept_tcp(&self) -> TcpStream {
        let accepted = timeout(WAIT, self.tcp.accept()).await;
        accepted.expect("no TCP connection").expect("accept").0
    }

    async fn recv_udp(&self) -> (Vec<u8>, std::net::SocketAddr) {
        let mut buf = vec![0u8; 2048];
        let got = timeout(WAIT, self.udp.recv_from(&mut buf)).await;
        let (n, from) = got.expect("no datagram").expect("recv_from");
        buf.truncate(n);
        (buf, from)
    }
}

/// Texts of the WARN lines (the logger writes them to the error stream).
fn warnings(fx: &Fixture) -> Vec<String> {
    let lines = fx.err.text();
    let parsed = lines.lines().filter_map(parse_line);
    parsed
        .filter(|(l, _)| l == "WARN")
        .map(|(_, m)| m)
        .collect()
}

fn frame(body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).expect("length");
    [len.to_be_bytes().as_slice(), body].concat()
}

#[tokio::test]
async fn a_tcp_tagged_stream_reaches_the_tcp_service_without_the_tag() {
    let b = both().await;
    let mut conn = b.tagged(StreamKind::Tcp).await;
    conn.stream.write_all(b"ping").await.expect("write");
    let mut local = b.accept_tcp().await;
    assert_eq!(read_n(&mut local, 4).await, b"ping");
    local.write_all(b"pong").await.expect("write");
    assert_eq!(read_n(&mut conn.stream, 4).await, b"pong");
}

#[tokio::test]
async fn a_udp_tagged_stream_reaches_the_udp_service_on_the_same_port() {
    let b = both().await;
    let mut conn = b.tagged(StreamKind::Udp).await;
    conn.stream
        .write_all(&frame(b"hello"))
        .await
        .expect("write");
    let (body, from) = b.recv_udp().await;
    assert_eq!(body, b"hello");
    b.udp.send_to(b"reply", from).await.expect("send_to");
    assert_eq!(read_n(&mut conn.stream, 9).await, frame(b"reply"));
}

#[tokio::test]
async fn tcp_and_udp_streams_of_one_client_run_side_by_side() {
    let b = both().await;
    let mut tcp = b.tagged(StreamKind::Tcp).await;
    let mut udp = b.tagged(StreamKind::Udp).await;
    udp.stream.write_all(&frame(b"d")).await.expect("write");
    tcp.stream.write_all(b"s").await.expect("write");
    assert_eq!(b.recv_udp().await.0, b"d");
    assert_eq!(read_n(&mut b.accept_tcp().await, 1).await, b"s");
}

#[tokio::test]
async fn both_server_drops_untagged() {
    let b = both().await;
    let mut plain = b.fx.connect_as(server_pair()).await.expect("connect");
    // The first byte of a Holesail UDP frame.
    plain
        .stream
        .write_all(&frame(b"datagram"))
        .await
        .expect("write");
    assert!(
        is_closed(&mut plain.stream).await,
        "untagged stream is alive"
    );
    let reason = "Connection dropped: unknown stream tag 0x00";
    eventually(reason, || warnings(&b.fx).iter().any(|m| m == reason)).await;
    assert!(
        timeout(SILENCE, b.tcp.accept()).await.is_err(),
        "an untagged stream reached the TCP service"
    );
    let mut conn = b.tagged(StreamKind::Tcp).await;
    conn.stream.write_all(b"ok").await.expect("write");
    assert_eq!(read_n(&mut b.accept_tcp().await, 2).await, b"ok");
}

#[tokio::test]
async fn record_both_has_marker() {
    let b = both().await;
    assert_eq!(
        b.fx.put_value(),
        format!(
            r#"{{"host":"127.0.0.1","udp":"both","port":{},"tagged":true}}"#,
            b.tcp.local_addr().expect("addr").port()
        )
    );
    assert_eq!(b.fx.server.info().protocol, "tcp+udp");
    let _conn = b.tagged(StreamKind::Udp).await;
    b.fx.wait_log("DEBUG", "Handling TCP+UDP connection").await;
    b.fx.wait_log("DEBUG", "Tagged UDP connection").await;
}

#[tokio::test]
async fn both_warns_once() {
    let b = both().await;
    let _conn = b.tagged(StreamKind::Tcp).await;
    b.fx.wait_log("DEBUG", "Tagged TCP connection").await;
    assert_eq!(warnings(&b.fx), [townjump_pipe::BOTH_WARNING]);
}

#[tokio::test]
async fn tcp_and_udp_records_stay_as_they_were() {
    for (udp, want) in [
        (None, r#"{"host":"127.0.0.1","port":3000}"#),
        (
            Some(JsValue::Bool(true)),
            r#"{"host":"127.0.0.1","udp":true,"port":3000}"#,
        ),
    ] {
        let fx = Fixture::started(Setup {
            udp,
            ..Setup::default()
        })
        .await;
        assert_eq!(fx.put_value(), want);
        assert!(warnings(&fx).is_empty());
    }
}

fn disconnects(fx: &Fixture) -> usize {
    let line = format!("Disconnected from {}", z32(&server_pair().public_key));
    fx.log()
        .iter()
        .filter(|(level, msg)| level == "DEBUG" && *msg == line)
        .count()
}

#[tokio::test]
async fn both_untagged_drop_reports_disconnect() {
    let b = both().await;
    let mut plain = b.fx.connect_as(server_pair()).await.expect("connect");
    plain.stream.write_all(&frame(b"x")).await.expect("write");
    let reason = "Connection dropped: unknown stream tag 0x00";
    eventually(reason, || warnings(&b.fx).iter().any(|m| m == reason)).await;
    eventually("one disconnect", || disconnects(&b.fx) == 1).await;
    assert!(is_closed(&mut plain.stream).await);

    let mut conn = b.tagged(StreamKind::Tcp).await;
    conn.stream.write_all(b"ok").await.expect("write");
    let mut local = b.accept_tcp().await;
    assert_eq!(read_n(&mut local, 2).await, b"ok");
    drop((conn, local));
    eventually("second disconnect", || disconnects(&b.fx) == 2).await;
    assert_eq!(disconnects(&b.fx), 2);
}
