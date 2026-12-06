use super::*;
use crate::http::body::{BodyRead, Framing, read_body};
use tokio::io::{AsyncWriteExt, duplex};

const T: &str = "X\r\n0\r\n\r\n";

#[derive(Debug)]
enum Want {
    Accept(usize),
    Reject,
    Eof,
}

async fn run(input: &[u8]) -> io::Result<BodyRead> {
    let (mut a, mut b) = duplex(1 << 16);
    a.write_all(input).await.unwrap();
    drop(a);
    read_body(&mut b, &mut Vec::new(), Framing::Chunked, 1 << 20).await
}

/// Expectations come from Node 24.4.0, `http.createServer` without options: 200 means accept,
/// 400 means reject, a size without data means the server waits.
fn table() -> Vec<(u32, Vec<u8>, Want)> {
    let mut rows = rows_1_to_20();
    rows.extend(rows_21_to_38());
    rows.into_iter()
        .map(|(n, s, w)| (n, s.chars().map(|c| c as u8).collect(), w))
        .collect()
}

fn rows_1_to_20() -> Vec<(u32, String, Want)> {
    use Want::*;
    vec![
        (1, "1\r\n".to_string() + T, Accept(1)),
        (2, "A\r\n0123456789\r\n0\r\n\r\n".to_string(), Accept(10)),
        (3, "a\r\n0123456789\r\n0\r\n\r\n".to_string(), Accept(10)),
        (4, " 1\r\n".to_string() + T, Reject),
        (5, "1 \r\n".to_string() + T, Reject),
        (6, "1\t\r\n".to_string() + T, Reject),
        (7, "1 ;x\r\n".to_string() + T, Reject),
        (8, "1;ext=1\r\n".to_string() + T, Accept(1)),
        (9, "1;ext\r\n".to_string() + T, Accept(1)),
        (10, "1;\r\n".to_string() + T, Reject),
        (11, "1;=x\r\n".to_string() + T, Accept(1)),
        (12, "1;ext=\"q\"\r\n".to_string() + T, Accept(1)),
        (13, "1;ext=x y\r\n".to_string() + T, Reject),
        (14, "1;e\x01xt\r\n".to_string() + T, Reject),
        (15, "1\n".to_string() + T, Reject),
        (16, "1\r\nX\n0\r\n\r\n".to_string(), Reject),
        (17, "1\r\nX\r\n0\n\n".to_string(), Reject),
        (18, "\r\n1\r\n".to_string() + T, Reject),
        (19, "0x1\r\n".to_string() + T, Reject),
        (20, "+1\r\n".to_string() + T, Reject),
    ]
}

fn rows_21_to_38() -> Vec<(u32, String, Want)> {
    use Want::*;
    vec![
        (21, "-1\r\n".to_string() + T, Reject),
        (22, "FFFFFFFFFFFFFFFF\r\n".to_string(), Eof),
        (23, "10000000000000000\r\n".to_string(), Reject),
        (24, "0000000000000001\r\n".to_string() + T, Accept(1)),
        (25, "1\r\nXYZ\r\n0\r\n\r\n".to_string(), Reject),
        (26, "1\r\nX0\r\n\r\n".to_string(), Reject),
        (27, "0\r\nX-T: 1\r\n\r\n".to_string(), Accept(0)),
        (28, "0\r\nbad trailer\r\n\r\n".to_string(), Reject),
        (29, "0\r\nX-T: 1\n\r\n".to_string(), Reject),
        (30, "0\r\n X-T: 1\r\n\r\n".to_string(), Reject),
        (31, " 0\r\n\r\n".to_string(), Reject),
        (32, "0 ;x\r\n\r\n".to_string(), Reject),
        (33, "00\r\n\r\n".to_string(), Accept(0)),
        (34, "1\rX\r\n0\r\n\r\n".to_string(), Reject),
        (35, "1\x00\r\n".to_string() + T, Reject),
        (
            36,
            format!("1\r\nX\r\n0\r\n{}\r\n", "T: v\r\n".repeat(50)),
            Accept(1),
        ),
        (
            37,
            format!("1\r\nX\r\n0\r\nT: {}\r\n\r\n", "a".repeat(8997)),
            Accept(1),
        ),
        (38, format!("1;{}\r\n{T}", "a".repeat(9000)), Accept(1)),
    ]
}

#[tokio::test]
async fn llhttp_table() {
    for (n, input, want) in table() {
        let got = run(&input).await;
        match (want, got) {
            (Want::Accept(k), Ok(BodyRead::Body(b))) => assert_eq!(b.len(), k, "case {n}"),
            (Want::Reject, Err(e)) => {
                assert_eq!(e.kind(), io::ErrorKind::InvalidData, "case {n}: {e}")
            }
            (Want::Eof, Err(e)) => assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof, "case {n}"),
            (w, g) => panic!("case {n}: want {w:?}, got {g:?}"),
        }
    }
}

fn long_line(len: usize) -> Vec<u8> {
    let mut v = b"1;".to_vec();
    v.resize(len, b'a');
    v.extend_from_slice(format!("\r\n{T}").as_bytes());
    v
}

#[tokio::test]
async fn chunk_line_limit() {
    assert_eq!(
        run(&long_line(16384)).await.unwrap(),
        BodyRead::Body(b"X".to_vec())
    );
    let e = run(&long_line(16385)).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
}

struct Then(Vec<u8>);

impl tokio::io::AsyncRead for Then {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if self.0.is_empty() {
            return std::task::Poll::Pending;
        }
        let bytes = std::mem::take(&mut self.0);
        out.put_slice(&bytes);
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn bare_lf_fails_without_waiting() {
    for input in [&b"0\n"[..], b"1\rX"] {
        let mut r = Then(input.to_vec());
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            read_body(&mut r, &mut Vec::new(), Framing::Chunked, 100),
        )
        .await
        .expect("must not wait");
        assert_eq!(got.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[tokio::test]
async fn extension_edges_match_node() {
    let ok = [
        "1;a=",
        "1;;x",
        "1;a=\"\"",
        "1;a=\"x\\\"y\"",
        "1;a=\"x y\"",
        "1;a=\"\u{80}\"",
        "00000000000000001",
    ];
    for line in ok {
        let input: Vec<u8> = format!("{line}\r\n{T}").chars().map(|c| c as u8).collect();
        assert_eq!(
            run(&input).await.unwrap(),
            BodyRead::Body(b"X".to_vec()),
            "{line:?}"
        );
    }
    let bad = [
        "1;a=\"x",
        "1;a=\"x\u{1}\"",
        "1;a=\"q\"x",
        "1;a=x=y",
        "1;a\tb",
        "1;a=b ;c",
    ];
    for line in bad {
        let input: Vec<u8> = format!("{line}\r\n{T}").chars().map(|c| c as u8).collect();
        let e = run(&input).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{line:?}");
    }
}

/// Hands out `1;` and 40 000 bytes of `a` without CRLF, then stays pending for good.
struct Endless {
    left: usize,
    started: bool,
}

impl tokio::io::AsyncRead for Endless {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if !self.started {
            self.started = true;
            out.put_slice(b"1;");
            return std::task::Poll::Ready(Ok(()));
        }
        if self.left == 0 {
            return std::task::Poll::Pending;
        }
        let n = self.left.min(out.remaining()).min(4096);
        out.put_slice(&vec![b'a'; n]);
        self.left -= n;
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn chunk_line_over_limit_fails_before_crlf() {
    let mut r = Endless {
        left: 40_000,
        started: false,
    };
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        read_body(&mut r, &mut Vec::new(), Framing::Chunked, 1 << 20),
    )
    .await
    .expect("the limit must fire before the line ends");
    assert_eq!(done.unwrap_err().kind(), io::ErrorKind::InvalidData);
}
