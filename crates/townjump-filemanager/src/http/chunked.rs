// JS: node/lib/_http_common + llhttp (chunk-size line and trailers).
// Grammar of the size line, no spaces anywhere:
//   1*HEXDIG *( ";" name [ "=" value ] ), name = *tchar, value = *tchar / quoted-string.
use super::head::{is_token, parse_header_line};
use super::work;
use std::io;

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Chunk size from a size line (without CRLF).
pub(super) fn parse_size_line(line: &[u8]) -> io::Result<u64> {
    work::add(line.len());
    let digits = line
        .iter()
        .position(|b| !b.is_ascii_hexdigit())
        .unwrap_or(line.len());
    if digits == 0 {
        return Err(invalid("chunk size"));
    }
    let mut size: u64 = 0;
    for &b in &line[..digits] {
        let d = u64::from((b as char).to_digit(16).unwrap_or(0));
        size = size
            .checked_mul(16)
            .and_then(|s| s.checked_add(d))
            .ok_or_else(|| invalid("chunk size overflow"))?;
    }
    check_extensions(&line[digits..])?;
    Ok(size)
}

/// `rest` is empty or `*( ";" name [ "=" value ] )`; a `;` at the very end is an error.
fn check_extensions(mut rest: &[u8]) -> io::Result<()> {
    while !rest.is_empty() {
        if rest[0] != b';' || rest.len() == 1 {
            return Err(invalid("chunk extension"));
        }
        rest = &rest[1..];
        rest = skip_tokens(rest);
        if rest.first() == Some(&b'=') {
            rest = &rest[1..];
            rest = if rest.first() == Some(&b'"') {
                skip_quoted(rest)?
            } else {
                skip_tokens(rest)
            };
        }
    }
    Ok(())
}

fn skip_tokens(s: &[u8]) -> &[u8] {
    let n = s.iter().position(|&b| !is_token(b)).unwrap_or(s.len());
    &s[n..]
}

/// `s` starts with a quote; returns what follows the closing quote.
fn skip_quoted(s: &[u8]) -> io::Result<&[u8]> {
    let mut i = 1;
    while i < s.len() {
        match s[i] {
            b'"' => return Ok(&s[i + 1..]),
            b'\\' => {
                let ok = s.get(i + 1).is_some_and(|&c| quoted_pair_byte(c));
                if !ok {
                    break;
                }
                i += 2;
            }
            c if qdtext(c) => i += 1,
            _ => break,
        }
    }
    Err(invalid("chunk extension quoted string"))
}

fn qdtext(c: u8) -> bool {
    matches!(c, b'\t' | b' ' | 0x21 | 0x23..=0x5B | 0x5D..=0x7E | 0x80..=0xFF)
}

fn quoted_pair_byte(c: u8) -> bool {
    matches!(c, b'\t' | b' ' | 0x21..=0x7E | 0x80..=0xFF)
}

/// A trailer must be a line that `parse_header_line` accepts.
pub(super) fn check_trailer(line: &[u8]) -> io::Result<()> {
    work::add(line.len());
    parse_header_line(line)
        .map(|_| ())
        .map_err(|_| invalid("chunked trailer"))
}

#[cfg(test)]
#[path = "chunked_tests.rs"]
mod tests;
