// Tests for the stream tag of `--tcp --udp`: round trip, refusal of untagged data, end of stream, timeout.
use super::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

#[tokio::test]
async fn mux_tag_roundtrip() {
    for kind in [StreamKind::Tcp, StreamKind::Udp] {
        let (mut client, mut server) = duplex(64);
        send_kind(&mut client, kind).await.unwrap();
        client.write_all(b"payload").await.unwrap();
        drop(client);
        assert_eq!(recv_kind(&mut server, TAG_TIMEOUT).await.unwrap(), kind);
        let mut rest = Vec::new();
        server.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"payload");
    }
}

#[tokio::test]
async fn mux_rejects_unknown_tag() {
    // A Holesail UDP frame starts with 0x00; a TCP protocol often starts with ASCII or 0x16 (TLS).
    for byte in [0x00, b'G', 0x16, 0xff] {
        let (mut client, mut server) = duplex(64);
        client.write_all(&[byte]).await.unwrap();
        let err = recv_kind(&mut server, TAG_TIMEOUT).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "0x{byte:02x}");
    }
}

#[tokio::test]
async fn mux_tag_timeout() {
    let (_client, mut server) = duplex(64);
    let err = recv_kind(&mut server, Duration::from_millis(20))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[tokio::test]
async fn end_of_stream_before_the_tag_is_an_error() {
    let (client, mut server) = duplex(64);
    drop(client);
    let err = recv_kind(&mut server, TAG_TIMEOUT).await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
}
