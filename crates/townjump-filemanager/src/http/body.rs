// JS: node/lib/_http_incoming + llhttp (Content-Length, chunked).
use super::chunked;
use super::head::Headers;
use super::work;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Limit for a chunk-size or trailer line (the Node limit, 16 KiB).
const MAX_LINE: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    None,
    Length(u64),
    Chunked,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BodyRead {
    Body(Vec<u8>),
    TooLarge,
}

/// Headers were already checked by `read_head` (CL is digits, TE ends with chunked).
pub(crate) fn framing(headers: &Headers) -> Framing {
    if headers.get("transfer-encoding").is_some() {
        return Framing::Chunked;
    }
    match headers
        .get("content-length")
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(n) if n > 0 => Framing::Length(n),
        _ => Framing::None,
    }
}

/// Whole body into memory; more than `limit` bytes -> `TooLarge` (the rest is not read).
/// As in JS (`totalSize > maxRequestSize` in `data`), the decision is made on bytes received, not on
/// `Content-Length`: a 10 MiB + 1 byte request gets 413 only when the last byte is received (JS reference behavior).
pub(crate) async fn read_body<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    framing: Framing,
    limit: usize,
) -> io::Result<BodyRead> {
    let mut body = Vec::new();
    let mut too_large = false;
    consume(r, buf, framing, |part| {
        if body.len() + part.len() > limit {
            too_large = true;
            return false;
        }
        body.extend_from_slice(part);
        true
    })
    .await?;
    Ok(if too_large {
        BodyRead::TooLarge
    } else {
        BodyRead::Body(body)
    })
}

/// Read and discard the body (nothing accumulates in memory).
pub(crate) async fn drain_body<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    framing: Framing,
) -> io::Result<()> {
    consume(r, buf, framing, |_| true).await
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Read more bytes into `buf`; end of stream in the middle of the body is an error.
/// The consumed prefix (`*pos` bytes) is removed first, so each byte moves once.
async fn fill<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    pos: &mut usize,
) -> io::Result<()> {
    if *pos > 0 {
        work::add(buf.len() - *pos);
        buf.drain(..*pos);
        *pos = 0;
    }
    let mut chunk = [0u8; 16384];
    let n = r.read(&mut chunk).await?;
    if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    buf.extend_from_slice(&chunk[..n]);
    Ok(())
}

/// Line up to CRLF (excluding it), starting at `*pos`; `*pos` moves past the CRLF.
/// A bare LF, or a CR that is not followed by LF, is an error at once.
async fn read_line<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    pos: &mut usize,
) -> io::Result<Vec<u8>> {
    // Bytes of the current line already searched; none of them is CR or LF.
    let mut scanned: usize = 0;
    loop {
        let from = (*pos + scanned).min(buf.len());
        let hit = buf[from..].iter().position(|&b| b == b'\r' || b == b'\n');
        work::add(hit.map_or(buf.len() - from, |i| i + 1));
        let Some(i) = hit else {
            scanned = buf.len() - *pos;
            if scanned > MAX_LINE {
                return Err(invalid("chunked line too long"));
            }
            fill(r, buf, pos).await?;
            continue;
        };
        let end = from + i;
        if end - *pos > MAX_LINE {
            return Err(invalid("chunked line too long"));
        }
        if buf[end] == b'\n' {
            return Err(invalid("bare LF in chunked framing"));
        }
        match buf.get(end + 1) {
            Some(b'\n') => {
                let line = buf[*pos..end].to_vec();
                work::add(line.len());
                *pos = end + 2;
                return Ok(line);
            }
            Some(_) => return Err(invalid("bare CR in chunked framing")),
            None => {
                scanned = end - *pos;
                fill(r, buf, pos).await?;
            }
        }
    }
}

/// Passes body chunks to `sink`; `false` from `sink` means stop (the caller knows why).
/// On exit `buf` starts at the first unread byte.
async fn consume<R, F>(
    r: &mut R,
    buf: &mut Vec<u8>,
    framing: Framing,
    mut sink: F,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    F: FnMut(&[u8]) -> bool,
{
    let mut pos = 0;
    let res = match framing {
        Framing::None => Ok(()),
        Framing::Length(n) => take_exact(r, buf, &mut pos, n, &mut sink).await.map(|_| ()),
        Framing::Chunked => consume_chunked(r, buf, &mut pos, &mut sink).await,
    };
    work::add(buf.len() - pos);
    buf.drain(..pos);
    res
}

/// `false` — `sink` stopped the read.
async fn take_exact<R, F>(
    r: &mut R,
    buf: &mut Vec<u8>,
    pos: &mut usize,
    mut left: u64,
    sink: &mut F,
) -> io::Result<bool>
where
    R: AsyncRead + Unpin,
    F: FnMut(&[u8]) -> bool,
{
    while left > 0 {
        if *pos == buf.len() {
            fill(r, buf, pos).await?;
        }
        let k = (buf.len() - *pos).min(usize::try_from(left).unwrap_or(usize::MAX));
        let keep_going = sink(&buf[*pos..*pos + k]);
        *pos += k;
        left -= k as u64;
        if !keep_going {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn consume_chunked<R, F>(
    r: &mut R,
    buf: &mut Vec<u8>,
    pos: &mut usize,
    sink: &mut F,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    F: FnMut(&[u8]) -> bool,
{
    loop {
        let line = read_line(r, buf, pos).await?;
        let size = chunked::parse_size_line(&line)?;
        if size == 0 {
            // trailers up to the empty line
            loop {
                let line = read_line(r, buf, pos).await?;
                if line.is_empty() {
                    break;
                }
                chunked::check_trailer(&line)?;
            }
            return Ok(());
        }
        if !take_exact(r, buf, pos, size, sink).await? {
            return Ok(());
        }
        if !read_line(r, buf, pos).await?.is_empty() {
            return Err(invalid("no CRLF after chunk"));
        }
    }
}

#[cfg(test)]
#[path = "body_tests.rs"]
mod tests;
