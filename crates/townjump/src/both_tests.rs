// End-to-end test of `--tcp --udp` (townjump only): a server and a client on one mock network; TCP and UDP echo
// travel through one key, the record carries the `tagged` marker. Helpers are at the bottom of facade_tests.rs.
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

/// TCP and UDP echo services on one port number.
async fn echo_services() -> u16 {
    // The UDP port with the same number may belong to another test: take the next free pair.
    let (tcp, udp) = loop {
        let tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind tcp");
        let port = tcp.local_addr().expect("addr").port();
        if let Ok(udp) = UdpSocket::bind(("127.0.0.1", port)).await {
            break (tcp, udp);
        }
    };
    let port = tcp.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = udp.recv_from(&mut buf).await {
            let _ = udp.send_to(&buf[..n], from).await;
        }
    });
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = tcp.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                while let Ok(n) = conn.read(&mut buf).await {
                    if n == 0 || conn.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

/// A free port number for both protocols.
fn free_both_port() -> u16 {
    loop {
        let port = free_port();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// The server starts as `townjump --live <port> --tcp --udp`; the client gets no flag.
fn cli_server_opts(service: u16) -> HolesailOpts {
    let argv = ["--live", &service.to_string(), "--tcp", "--udp"];
    let parsed = crate::cli::argv::parse_argv(argv.iter().map(|s| (*s).to_owned()).collect())
        .expect("parse");
    let cli = crate::cli::run::args::server_opts(&parsed);
    assert_eq!(cli.udp, Some(text("both")));
    HolesailOpts {
        port: cli.port,
        udp: cli.udp,
        ..server_opts(false, None)
    }
}

#[tokio::test]
async fn both_end_to_end_tcp_and_udp() {
    let service = echo_services().await;
    let record = format!(r#"{{"host":"127.0.0.1","udp":"both","port":{service},"tagged":true}}"#);
    let config = MockConfig::default().record(RecordFor::Any, record);
    let kit = kit_with(MockFactory::with_config(config));
    let server = cli_server_opts(service);
    let _server = started(&kit, server).await;

    let local = free_both_port();
    let client = HolesailOpts {
        port: Some(JsValue::Number(f64::from(local))),
        ..client_opts(false, RANDOM_PUBLIC_KEY)
    };
    let client = started(&kit, client).await;
    assert_eq!(client.holesail.info().protocol, "tcp+udp");

    let mut tcp = timeout(WAIT, TcpStream::connect(("127.0.0.1", local)))
        .await
        .expect("tcp connect hung")
        .expect("tcp connect");
    tcp.write_all(b"tcp echo").await.expect("tcp write");
    let mut got = [0u8; 8];
    timeout(WAIT, tcp.read_exact(&mut got))
        .await
        .expect("tcp echo hung")
        .expect("tcp read");
    assert_eq!(&got, b"tcp echo");

    let udp = UdpSocket::bind("127.0.0.1:0").await.expect("bind udp");
    udp.send_to(b"udp echo", ("127.0.0.1", local))
        .await
        .expect("udp send");
    let mut buf = [0u8; 64];
    let (n, _) = timeout(WAIT, udp.recv_from(&mut buf))
        .await
        .expect("udp echo hung")
        .expect("udp recv");
    assert_eq!(&buf[..n], b"udp echo");
}
