// townjump extension (not in Holesail): TCP and UDP behind one key and one local port (`--tcp --udp`).
// Every DHT stream of such a pair starts with one tag byte, written by the client right after the connect and read by
// the server before it opens anything locally. After the tag the stream is an ordinary TCP pipe or UDP frame stream.
// Related: tcp_server.rs / udp_server.rs (what the server runs after the tag), udp_frame.rs (frames after the tag).
use std::io;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// How long the server waits for the tag of a new stream before it drops it.
pub const TAG_TIMEOUT: Duration = Duration::from_secs(30);

/// Warning that both ends print once in `--tcp --udp` mode.
pub const BOTH_WARNING: &str = "TCP+UDP mode (--tcp --udp) works only between townjump peers; Holesail clients and servers cannot use it";

/// What a tagged stream carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Tcp,
    Udp,
}

impl StreamKind {
    /// Tag values are neither 0x00 (the first byte of a Holesail UDP frame shorter than 16 MiB) nor printable ASCII
    /// or 0x16 (the usual first bytes of TCP protocols), so a Holesail peer that sends untagged data is refused
    /// instead of being forwarded with a byte missing.
    pub const fn tag(self) -> u8 {
        match self {
            StreamKind::Tcp => 0x01,
            StreamKind::Udp => 0x02,
        }
    }

    pub fn from_tag(tag: u8) -> Option<StreamKind> {
        match tag {
            0x01 => Some(StreamKind::Tcp),
            0x02 => Some(StreamKind::Udp),
            _ => None,
        }
    }

    /// For logs: `TCP` or `UDP`.
    pub fn name(self) -> &'static str {
        match self {
            StreamKind::Tcp => "TCP",
            StreamKind::Udp => "UDP",
        }
    }
}

/// Client: writes the tag and flushes it, so that a server-speaks-first service (SSH, SMTP) is not left waiting for
/// a tag that sits in a buffer until the local application writes something.
pub async fn send_kind<S: AsyncWrite + Unpin>(stream: &mut S, kind: StreamKind) -> io::Result<()> {
    stream.write_all(&[kind.tag()]).await?;
    stream.flush().await
}

/// Server: reads the tag. End of stream, an unknown tag (`InvalidData`) or no tag within `wait` (`TimedOut`) is an error.
pub async fn recv_kind<S: AsyncRead + Unpin>(
    stream: &mut S,
    wait: Duration,
) -> io::Result<StreamKind> {
    let mut tag = [0u8; 1];
    tokio::time::timeout(wait, stream.read_exact(&mut tag))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no stream tag"))??;
    StreamKind::from_tag(tag[0]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown stream tag 0x{:02x}", tag[0]),
        )
    })
}

#[cfg(test)]
#[path = "mux_tests.rs"]
mod tests;
