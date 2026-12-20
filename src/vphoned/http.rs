//! HTTP/1.1 framing on an already connected guest stream.

use super::MAX_HEADER_BYTES;
use anyhow::{bail, ensure, Context, Result};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};

pub(super) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const UPLOAD_CHUNK: usize = 256 * 1024;

pub(super) fn post_rpc(
    s: &mut BufReader<impl Read + Write>,
    method: &str,
    payload: &[u8],
    limit: usize,
) -> Result<(Vec<u8>, bool)> {
    // Never half-close the write side: vphoned drops half-closed connections before replying.
    let mut packet = format!(
        "POST /v1/rpc HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    ).into_bytes();
    packet.extend_from_slice(payload);
    s.get_mut().write_all(&packet)?;
    s.get_mut().flush()?;
    read_response(s, limit).with_context(|| format!("waiting for vphoned response to {method}"))
}

pub(super) fn upload(
    s: &mut (impl Read + Write),
    file: impl Read,
    size: u64,
    guest_path: &str,
) -> Result<Vec<u8>> {
    let uri = format!("/v1/files/content?path={}", percent_encode(guest_path));
    let head = format!(
        "PUT {uri} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\n\r\n"
    );
    s.write_all(head.as_bytes())?;
    stream_upload(file, &mut *s, size)?;
    read_http_response(s, MAX_BODY_BYTES)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn read_http_response(s: &mut dyn Read, limit: usize) -> Result<Vec<u8>> {
    read_response(&mut BufReader::new(s), limit).map(|(body, _)| body)
}

fn read_response(s: &mut BufReader<impl Read>, limit: usize) -> Result<(Vec<u8>, bool)> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(
            head.len() < MAX_HEADER_BYTES,
            "vphoned HTTP headers too large"
        );
        let bytes = s
            .by_ref()
            .take((MAX_HEADER_BYTES - head.len()) as u64)
            .read_until(b'\n', &mut head)?;
        if bytes == 0 && head.is_empty() {
            return Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "incomplete HTTP response headers from vphoned",
            )
            .into());
        }
        ensure!(bytes != 0, "incomplete HTTP response headers from vphoned");
    }
    let (status, len, keep_alive) = parse_headers(&head)?;
    ensure!(
        len <= limit,
        "vphoned response exceeds remaining budget of {limit} bytes"
    );
    let mut body = vec![0u8; len];
    s.read_exact(&mut body)
        .context("incomplete HTTP body from vphoned")?;
    if !(200..300).contains(&status) {
        bail!(
            "vphoned HTTP {status}: {}",
            String::from_utf8_lossy(&body[..body.len().min(1024)]).trim()
        );
    }
    Ok((body, keep_alive && s.buffer().is_empty()))
}

fn parse_headers(head: &[u8]) -> Result<(u16, usize, bool)> {
    let header_str = std::str::from_utf8(head).context("non-UTF8 HTTP headers from vphoned")?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().context("missing HTTP status line")?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .context("malformed HTTP status line")?
        .parse()
        .context("invalid HTTP status code")?;
    let mut content_length: Option<usize> = None;
    // Earlier bridges omit Connection, then close after each response.
    let mut keep_alive = false;
    let mut close = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                ensure!(
                    content_length.is_none(),
                    "duplicate Content-Length from vphoned"
                );
                content_length = Some(v.trim().parse().context("invalid Content-Length")?);
            } else if k.eq_ignore_ascii_case("connection") {
                for token in v.split(',').map(str::trim) {
                    keep_alive |= token.eq_ignore_ascii_case("keep-alive");
                    close |= token.eq_ignore_ascii_case("close");
                }
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                bail!("unsupported Transfer-Encoding from vphoned");
            }
        }
    }
    let len = content_length.context("missing Content-Length from vphoned")?;
    Ok((status, len, keep_alive && !close))
}

// The vphoned bridge needs Content-Length up front. Keep disk and socket I/O in
// large chunks even behind a trait object, without buffering entire IPAs.
fn stream_upload(mut file: impl Read, mut socket: impl Write, mut left: u64) -> Result<()> {
    let mut buffer = vec![0; left.min(UPLOAD_CHUNK as u64) as usize];
    while left != 0 {
        let n = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n])
            .context("IPA truncated or unreadable during upload")?;
        socket.write_all(&buffer[..n])?;
        left -= n as u64;
    }
    socket.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_paths_encode_utf8_and_reserved_bytes() {
        assert_eq!(
            percent_encode("/a+b/café 1.ipa"),
            "%2Fa%2Bb%2Fcaf%C3%A9%201.ipa"
        );
    }

    #[test]
    fn uploads_stream_in_large_bounded_writes() -> Result<()> {
        #[derive(Default)]
        struct Sink {
            writes: usize,
            bytes: usize,
        }
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.bytes += data.len();
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let size = 8 * 1024 * 1024;
        let mut before = Sink::default();
        let mut after = Sink::default();
        let file = tempfile::tempfile()?;
        file.set_len(size + 1)?;
        std::io::copy(&mut (&file).take(size), &mut before)?;
        std::io::Seek::rewind(&mut &file)?;
        stream_upload(file, &mut after, size)?;
        assert_eq!(after.bytes as u64, size);
        assert_eq!(after.writes, size as usize / UPLOAD_CHUNK);
        eprintln!(
            "8 MiB upload writes without short writes: {} -> {}",
            before.writes, after.writes
        );
        assert!(stream_upload(&b"bad"[..], std::io::sink(), 4).is_err());
        Ok(())
    }

    #[test]
    fn pool_only_an_explicit_idle_keep_alive_stream() -> Result<()> {
        for (headers, extra, expected) in [
            ("", "", false),
            ("Connection: Keep-Alive\r\n", "", true),
            ("Connection: keep-alive\r\n", "excess", false),
            ("Connection: close\r\nConnection: keep-alive\r\n", "", false),
            ("Connection: keep-alive, close\r\n", "", false),
            ("Connection: not-keep-alive\r\n", "", false),
        ] {
            let response =
                format!("HTTP/1.1 200 OK\r\n{headers}Content-Length: 2\r\n\r\n{{}}{extra}");
            let (body, reusable) = read_response(&mut BufReader::new(response.as_bytes()), 2)?;
            assert_eq!(body, b"{}");
            assert_eq!(reusable, expected);
        }
        Ok(())
    }

    #[test]
    fn bounded_http_parser_preserves_body_after_buffered_headers() -> Result<()> {
        let mut response = &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n1234"[..];
        assert_eq!(read_http_response(&mut response, MAX_BODY_BYTES)?, b"1234");
        let mut too_big = &vec![b'a'; MAX_HEADER_BYTES + 1][..];
        assert!(read_http_response(&mut too_big, MAX_BODY_BYTES).is_err());
        let mut incomplete = &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n123"[..];
        assert!(read_http_response(&mut incomplete, MAX_BODY_BYTES).is_err());
        let mut duplicate =
            &b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\ncontent-length: 4\r\n\r\n1234"[..];
        assert!(read_http_response(&mut duplicate, MAX_BODY_BYTES).is_err());
        Ok(())
    }
}
