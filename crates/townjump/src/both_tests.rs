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

/// A client that gets the flags `KEY --tcp --udp` follows a server that forwards TCP only.
#[tokio::test]
async fn both_flag_against_a_tcp_server_falls_back_to_tcp() {
    let service = echo_services().await;
    let record = format!(r#"{{"host":"127.0.0.1","port":{service}}}"#);
    let config = MockConfig::default().record(RecordFor::Any, record);
    let kit = kit_with(MockFactory::with_config(config));
    let server = HolesailOpts {
        port: Some(JsValue::Number(f64::from(service))),
        ..server_opts(false, None)
    };
    let _server = started(&kit, server).await;

    let local = free_both_port().to_string();
    let argv = [RANDOM_PUBLIC_KEY, "--tcp", "--udp", "--port", &local];
    let parsed = crate::cli::argv::parse_argv(argv.iter().map(|s| (*s).to_owned()).collect())
        .expect("parse");
    let client = started(&kit, crate::cli::run::args::client_opts(&parsed)).await;
    assert_eq!(client.holesail.info().protocol, "tcp");
    assert!(client.holesail.client_notice().is_some());

    let mut tcp = timeout(
        WAIT,
        TcpStream::connect(("127.0.0.1", local.parse::<u16>().unwrap())),
    )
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
}

/// Runs the CLI on the mock network until it is quiet; the output of both streams.
fn cli_output(argv: &[&str], config: MockConfig) -> String {
    use crate::cli::run::{CliIo, run};
    use townjump_testkit::{QUIET, run_until_quiet};
    let (stdout, stderr) = (Capture::new(), Capture::new());
    let io = CliIo {
        stdout: stdout.shared(),
        stderr: stderr.shared(),
        random: Box::new(fixed_random()),
        interrupt: Box::new(|| tokio::sync::mpsc::unbounded_channel().1),
    };
    let argv = argv.iter().map(|s| (*s).to_owned()).collect();
    let factory = MockFactory::with_config(config);
    let _ = run_until_quiet(run(argv, io, factory), &[&stdout, &stderr], QUIET);
    format!("{}{}", stdout.text(), stderr.text())
}

#[test]
fn the_terminal_shows_each_warning_once_without_log() {
    let port = free_both_port().to_string();
    let server = cli_output(&["--live", &port, "--tcp", "--udp"], MockConfig::default());
    let both = townjump_client::connect::BOTH_WARNING;
    assert_eq!(server.matches(both).count(), 1, "{server}");
    assert!(
        server.contains(&format!("\x1b[33m{both}\x1b[0m\n")),
        "{server}"
    );

    let record = format!(r#"{{"host":"127.0.0.1","port":{port}}}"#);
    let config = MockConfig::default().record(RecordFor::Any, record);
    let client = cli_output(
        &[RANDOM_PUBLIC_KEY, "--tcp", "--udp", "--port", &port],
        config,
    );
    let notice = "the server forwards TCP only; the client ignores --tcp --udp";
    assert_eq!(client.matches(notice).count(), 1, "{client}");
    assert!(!client.contains(both), "{client}");
}

const NOTICE_UDP_ONLY: &str = "the server forwards UDP only; the client ignores --tcp --udp";
const NOTICE_BOTH: &str =
    "the server forwards TCP and UDP; the client ignores its --udp flag and uses both";

/// A client whose local TCP port is taken still shows the notice, before the error.
#[test]
fn the_terminal_shows_the_notice_before_a_bind_error() {
    let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("hold the port");
    let port = holder.local_addr().expect("addr").port().to_string();
    let record = format!(r#"{{"host":"127.0.0.1","udp":"both","port":{port},"tagged":true}}"#);
    let config = MockConfig::default().record(RecordFor::Any, record);
    let out = cli_output(&[RANDOM_PUBLIC_KEY, "--udp", "--port", &port], config);
    assert_eq!(out.matches(NOTICE_BOTH).count(), 1, "{out}");
    let error = out.to_lowercase().find("eaddrinuse").expect("bind error");
    assert!(out.find(NOTICE_BOTH).expect("notice") < error, "{out}");
}

#[test]
fn the_terminal_shows_a_notice_once_with_log() {
    for level in ["2", "3"] {
        let port = free_both_port().to_string();
        let record = format!(r#"{{"host":"127.0.0.1","udp":true,"port":{port}}}"#);
        let config = MockConfig::default().record(RecordFor::Any, record);
        let argv = [
            RANDOM_PUBLIC_KEY,
            "--tcp",
            "--udp",
            "--port",
            &port,
            "--log",
            level,
        ];
        let out = cli_output(&argv, config);
        assert_eq!(
            out.matches(NOTICE_UDP_ONLY).count(),
            1,
            "--log {level}: {out}"
        );
    }
}

/// `ready` fails (the record has a port that is out of range): the notice comes first, then the error line.
#[test]
fn the_terminal_shows_the_notice_before_a_ready_error() {
    let record = r#"{"host":"127.0.0.1","udp":"both","port":99999,"tagged":true}"#;
    let config = MockConfig::default().record(RecordFor::Any, record);
    let out = cli_output(&[RANDOM_PUBLIC_KEY, "--udp"], config);
    assert_eq!(out.matches(NOTICE_BOTH).count(), 1, "{out}");
    let error = out.find("Port should be").expect("ready error");
    assert!(out.find(NOTICE_BOTH).expect("notice") < error, "{out}");
}
