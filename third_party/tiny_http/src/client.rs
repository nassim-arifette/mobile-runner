use ascii::AsciiString;

use std::io::Error as IoError;
use std::io::Result as IoResult;
use std::io::{BufReader, BufWriter, ErrorKind, Read};

use std::net::SocketAddr;
use std::str::FromStr;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{HTTPVersion, Method, StatusCode};
use crate::util::{RefinedTcpStream, Unread};
use crate::util::{SequentialReader, SequentialReaderBuilder, SequentialWriterBuilder};
use crate::Request;

// PATCH(mobile-runner): limits on the request head. Upstream buffered the
// request line and every header line without bound. The request line and each
// header line may hold `MAX_LINE_LEN` bytes (CRLF excluded), the header lines
// `MAX_HEADERS_LEN` bytes together (CRLFs included) and there may be
// `MAX_HEADERS` of them. Past a limit the server answers 414 (request line) or
// 431 (headers) and closes the connection.
const MAX_LINE_LEN: usize = 8 * 1024;
const MAX_HEADERS_LEN: usize = 64 * 1024;
const MAX_HEADERS: usize = 100;

/// A ClientConnection is an object that will store a socket to a client
/// and return Request objects.
pub struct ClientConnection {
    // address of the client
    remote_addr: IoResult<Option<SocketAddr>>,

    // sequence of Readers to the stream, so that the data is not read in
    //  the wrong order
    source: SequentialReaderBuilder<BufReader<RefinedTcpStream>>,

    // sequence of Writers to the stream, to avoid writing response #2 before
    //  response #1
    sink: SequentialWriterBuilder<BufWriter<RefinedTcpStream>>,

    // Reader to read the next header from
    next_header_source: SequentialReader<BufReader<RefinedTcpStream>>,

    // set to true if we know that the previous request is the last one
    no_more_requests: bool,

    // true if the connection goes through SSL
    secure: bool,

    // PATCH(mobile-runner): receives what the previous request's body left
    // unread, if anything, when it is dropped (see `discard_previous_body`).
    previous_body: Option<Receiver<Unread>>,

    // PATCH(mobile-runner): a request head must arrive whole within
    // `head_timeout` of its first byte (`head_deadline`); `head_bytes` counts
    // the bytes of the head being read (see `Limits` in lib.rs).
    // `head_timeout` is also the socket's read timeout, which a read inside a
    // head lowers to the time left (`read_timeout_lowered`).
    head_timeout: Option<Duration>,
    head_deadline: Option<Instant>,
    head_bytes: usize,
    read_timeout_lowered: bool,

    // PATCH(mobile-runner): set by the socket once a read or a write on it
    // has failed, a timeout included (see `RefinedTcpStream`). The connection
    // then reads no further request and discards no body: it closes.
    failed: Arc<AtomicBool>,
}

/// Error that can happen when reading a request.
#[derive(Debug)]
enum ReadError {
    WrongRequestLine,
    WrongHeader(HTTPVersion),
    /// the client sent an unrecognized `Expect` header
    ExpectationFailed(HTTPVersion),
    ReadIoError(IoError),
    /// PATCH(mobile-runner): the request head exceeds a limit above; holds the
    /// status to answer (414 or 431)
    HeadTooLarge(StatusCode),
    /// PATCH(mobile-runner): the read timeout passed before the first byte of
    /// a request: the connection is idle and closes without an answer
    Idle,
    /// PATCH(mobile-runner): the request has a `Transfer-Encoding`, which
    /// this server does not accept (answered 411, see `read`)
    LengthRequired,
    /// PATCH(mobile-runner): the request line names HTTP/2.0 or later
    /// (answered 505 before a request is built, see `next`)
    VersionNotSupported,
}

/// PATCH(mobile-runner): a read timeout. Windows reports `TimedOut`, Unix
/// `WouldBlock`.
fn is_timeout(e: &IoError) -> bool {
    matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

/// PATCH(mobile-runner): the head took longer than `head_timeout`.
fn head_too_long() -> IoError {
    IoError::new(ErrorKind::TimedOut, "request head took too long")
}

impl ClientConnection {
    /// Creates a new `ClientConnection` that takes ownership of the `TcpStream`.
    pub fn new(
        write_socket: RefinedTcpStream,
        mut read_socket: RefinedTcpStream,
    ) -> ClientConnection {
        let remote_addr = read_socket.peer_addr();
        let secure = read_socket.secure();
        let failed = read_socket.failure();

        let mut source = SequentialReaderBuilder::new(BufReader::with_capacity(1024, read_socket));
        let first_header = source.next().unwrap();

        ClientConnection {
            source,
            sink: SequentialWriterBuilder::new(BufWriter::with_capacity(1024, write_socket)),
            remote_addr,
            next_header_source: first_header,
            no_more_requests: false,
            secure,
            previous_body: None,
            head_timeout: None,
            head_deadline: None,
            head_bytes: 0,
            read_timeout_lowered: false,
            failed,
        }
    }

    /// PATCH(mobile-runner): see the `failed` field.
    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// PATCH(mobile-runner): inside a head, a read that has to wait for the
    /// client (nothing is left in the buffer) waits at most until the head's
    /// deadline, not a whole read timeout from the time it starts.
    fn limit_read_to_deadline(&mut self) -> IoResult<()> {
        let end = match self.head_deadline {
            Some(end) => end,
            None => return Ok(()),
        };
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(head_too_long());
        }
        // The head's first byte was read, so this is the reader's turn and
        // `get_mut` does not wait.
        let reader = self.next_header_source.get_mut();
        if reader.buffer().is_empty() {
            let left = left.max(Duration::from_millis(1));
            reader.get_ref().set_read_timeout(Some(left))?;
            self.read_timeout_lowered = true;
        }
        Ok(())
    }

    /// PATCH(mobile-runner): gives the body, and the wait for the next
    /// request, the whole read timeout again.
    fn restore_read_timeout(&mut self) -> IoResult<()> {
        if !self.read_timeout_lowered {
            return Ok(());
        }
        self.read_timeout_lowered = false;
        let timeout = self.head_timeout;
        self.next_header_source
            .get_mut()
            .get_ref()
            .set_read_timeout(timeout)
    }

    /// PATCH(mobile-runner): see the `head_timeout` field.
    pub(crate) fn with_head_timeout(mut self, timeout: Option<Duration>) -> ClientConnection {
        self.head_timeout = timeout;
        self
    }

    /// true if the connection is HTTPS
    pub fn secure(&self) -> bool {
        self.secure
    }

    /// Reads the next line from self.next_header_source.
    ///
    /// Reads until `CRLF` is reached. The next read will start
    ///  at the first byte of the new line.
    ///
    /// PATCH(mobile-runner): returns `Ok(None)`, without reading further, as
    /// soon as the line is known to exceed `MAX_LINE_LEN` bytes, and fails
    /// with `TimedOut` once the head has taken longer than `head_timeout`:
    /// a read waits at most until then, and a byte that comes later is
    /// refused.
    fn read_next_line(&mut self) -> IoResult<Option<AsciiString>> {
        let mut buf = Vec::new();
        let mut prev_byte_was_cr = false;

        loop {
            self.limit_read_to_deadline()?;

            let byte = self.next_header_source.by_ref().bytes().next();

            let byte = match byte {
                Some(b) => b?,
                None => return Err(IoError::new(ErrorKind::ConnectionAborted, "Unexpected EOF")),
            };

            // PATCH(mobile-runner): the first byte of a head starts its time.
            let now = Instant::now();
            match self.head_deadline {
                None => self.head_deadline = self.head_timeout.map(|t| now + t),
                Some(end) if now >= end => return Err(head_too_long()),
                Some(_) => {}
            }
            self.head_bytes += 1;

            if byte == b'\n' && prev_byte_was_cr {
                buf.pop(); // removing the '\r'
                return AsciiString::from_ascii(buf)
                    .map(Some)
                    .map_err(|_| IoError::new(ErrorKind::InvalidInput, "Header is not in ASCII"));
            }

            prev_byte_was_cr = byte == b'\r';

            // PATCH(mobile-runner): `buf` may hold `MAX_LINE_LEN` bytes and
            // then a '\r' that the next byte could end. Any other byte past
            // `MAX_LINE_LEN` is refused at once.
            if buf.len() > MAX_LINE_LEN || (buf.len() == MAX_LINE_LEN && byte != b'\r') {
                return Ok(None);
            }

            buf.push(byte);
        }
    }

    /// PATCH(mobile-runner): waits until the previous request's body reader
    /// is dropped, as upstream did by waiting for the stream, then discards
    /// on this connection's thread what it left unread (see `Unread`), never
    /// on the thread that answered. An error means that the stream is
    /// somewhere inside that body, so the connection must close.
    fn discard_previous_body(&mut self) -> IoResult<()> {
        // PATCH(mobile-runner): a failed socket is not read again (`failed`).
        if self.failed() {
            let msg = "the connection failed earlier";
            return Err(IoError::new(ErrorKind::ConnectionAborted, msg));
        }
        match self.previous_body.take().map(|body| body.recv()) {
            Some(Ok(unread)) => unread
                .discard()
                .map_err(|e| IoError::new(ErrorKind::ConnectionAborted, e)),
            // No body, or one read to its end.
            _ => Ok(()),
        }
    }

    /// Reads a request from the stream.
    /// Blocks until the header has been read.
    fn read(&mut self) -> Result<Request, ReadError> {
        // PATCH(mobile-runner): see `discard_previous_body`.
        self.discard_previous_body()
            .map_err(ReadError::ReadIoError)?;

        // PATCH(mobile-runner): a new head, see the `head_timeout` field.
        self.head_bytes = 0;
        self.head_deadline = None;

        let (method, path, version, headers) = {
            // reading the request line
            let (method, path, version) = {
                let line = match self.read_next_line() {
                    // PATCH(mobile-runner): no byte of a request came.
                    Err(ref e) if is_timeout(e) && self.head_bytes == 0 => {
                        return Err(ReadError::Idle)
                    }
                    line => line,
                };
                let line = line
                    .map_err(ReadError::ReadIoError)?
                    .ok_or(ReadError::HeadTooLarge(StatusCode(414)))?;

                let (method, path, version) = parse_request_line(
                    line.as_str().trim(), // TODO: remove this conversion
                )?;

                // PATCH(mobile-runner): refused before a request, and so a
                // writer, exists. Upstream built the request first, then
                // wrote its 505 through a second writer, which waits until
                // the request's own writer is dropped: the connection's
                // thread waited for itself forever.
                if version > (1, 1) {
                    return Err(ReadError::VersionNotSupported);
                }

                (method, path, version)
            };

            // getting all headers
            let headers = {
                let mut headers = Vec::new();
                let mut headers_len = 0;
                loop {
                    let line = self
                        .read_next_line()
                        .map_err(ReadError::ReadIoError)?
                        .ok_or(ReadError::HeadTooLarge(StatusCode(431)))?;

                    if line.is_empty() {
                        break;
                    };

                    // PATCH(mobile-runner): bound the number and total size.
                    headers_len += line.len() + 2;
                    if headers.len() == MAX_HEADERS || headers_len > MAX_HEADERS_LEN {
                        return Err(ReadError::HeadTooLarge(StatusCode(431)));
                    }
                    headers.push(match FromStr::from_str(line.as_str().trim()) {
                        // TODO: remove this conversion
                        Ok(h) => h,
                        _ => return Err(ReadError::WrongHeader(version)),
                    });
                }

                headers
            };

            // PATCH(mobile-runner): request bodies need a `Content-Length`.
            // Upstream decoded chunked bodies with `chunked_transfer`, whose
            // chunk-size line has no length limit, and left the rest of an
            // unread chunked body to be parsed as the next request. Neither
            // Studio's page nor its agents send chunked bodies.
            if headers
                .iter()
                .any(|h: &crate::Header| h.field.equiv("Transfer-Encoding"))
            {
                return Err(ReadError::LengthRequired);
            }

            // PATCH(mobile-runner): see `restore_read_timeout`.
            self.restore_read_timeout()
                .map_err(ReadError::ReadIoError)?;

            (method, path, version, headers)
        };

        // building the writer for the request
        let writer = self.sink.next().unwrap();

        // follow-up for next potential request
        let mut data_source = self.source.next().unwrap();
        std::mem::swap(&mut self.next_header_source, &mut data_source);

        // building the next reader
        let mut request = crate::request::new_request(
            self.secure,
            method,
            path,
            version.clone(),
            headers,
            *self.remote_addr.as_ref().unwrap(),
            data_source,
            writer,
        )
        .map_err(|e| {
            use crate::request;
            match e {
                request::RequestCreationError::CreationIoError(e) => ReadError::ReadIoError(e),
                request::RequestCreationError::ExpectationFailed => {
                    ReadError::ExpectationFailed(version)
                }
            }
        })?;

        // PATCH(mobile-runner): checked by the next call, see above.
        self.previous_body = request.take_body_drain();

        // return the request
        Ok(request)
    }
}

impl Iterator for ClientConnection {
    type Item = Request;

    /// Blocks until the next Request is available.
    /// Returns None when no new Requests will come from the client.
    fn next(&mut self) -> Option<Request> {
        use crate::{Response, StatusCode};

        // the client sent a "connection: close" header in this previous request
        //  or is using HTTP 1.0, meaning that no new request will come
        if self.no_more_requests {
            // PATCH(mobile-runner): the last request's unread body is still
            // discarded, so that its client reads the answer before the
            // connection closes, instead of a reset.
            self.discard_previous_body().ok();
            return None;
        }

        loop {
            let rq = match self.read() {
                Err(ReadError::WrongRequestLine) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(400));
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None; // we don't know where the next request would start,
                                 // se we have to close
                }

                // PATCH(mobile-runner): an idle connection closes silently,
                // as a client may send its next request at any time.
                Err(ReadError::Idle) => return None,

                // PATCH(mobile-runner): the body is not read; the
                // connection closes.
                Err(ReadError::LengthRequired) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(411));
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None;
                }

                // PATCH(mobile-runner): the rest of the head is not read, and
                // the connection closes.
                Err(ReadError::VersionNotSupported) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::from_string(
                        "This server only supports HTTP versions 1.0 and 1.1".to_owned(),
                    )
                    .with_status_code(StatusCode(505));
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None;
                }

                // PATCH(mobile-runner): the rest of the head is not read.
                Err(ReadError::HeadTooLarge(status)) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(status);
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None; // closing the connection
                }

                Err(ReadError::WrongHeader(ver)) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(400));
                    response.raw_print(writer, ver, &[], false, None).ok();
                    return None; // we don't know where the next request would start,
                                 // se we have to close
                }

                // PATCH(mobile-runner): `is_timeout` instead of `TimedOut`
                // alone, which Unix does not report.
                Err(ReadError::ReadIoError(ref err)) if is_timeout(err) => {
                    // request timeout
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(408));
                    response
                        .raw_print(writer, HTTPVersion(1, 1), &[], false, None)
                        .ok();
                    return None; // closing the connection
                }

                Err(ReadError::ExpectationFailed(ver)) => {
                    let writer = self.sink.next().unwrap();
                    let response = Response::new_empty(StatusCode(417));
                    response.raw_print(writer, ver, &[], true, None).ok();
                    return None; // TODO: should be recoverable, but needs handling in case of body
                }

                Err(ReadError::ReadIoError(_)) => return None,

                Ok(rq) => rq,
            };

            // PATCH(mobile-runner): the HTTP version is checked in `read`
            // (`ReadError::VersionNotSupported`).

            // updating the status of the connection
            let connection_header = rq
                .headers()
                .iter()
                .find(|h| h.field.equiv("Connection"))
                .map(|h| h.value.as_str());

            let lowercase = connection_header.map(|h| h.to_ascii_lowercase());

            match lowercase {
                Some(ref val) if val.contains("close") => self.no_more_requests = true,
                Some(ref val) if val.contains("upgrade") => self.no_more_requests = true,
                Some(ref val)
                    if !val.contains("keep-alive") && *rq.http_version() == HTTPVersion(1, 0) =>
                {
                    self.no_more_requests = true
                }
                None if *rq.http_version() == HTTPVersion(1, 0) => self.no_more_requests = true,
                _ => (),
            };

            // returning the request
            return Some(rq);
        }
    }
}

/// Parses a "HTTP/1.1" string.
fn parse_http_version(version: &str) -> Result<HTTPVersion, ReadError> {
    let (major, minor) = match version {
        "HTTP/0.9" => (0, 9),
        "HTTP/1.0" => (1, 0),
        "HTTP/1.1" => (1, 1),
        "HTTP/2.0" => (2, 0),
        "HTTP/3.0" => (3, 0),
        _ => return Err(ReadError::WrongRequestLine),
    };

    Ok(HTTPVersion(major, minor))
}

/// Parses the request line of the request.
/// eg. GET / HTTP/1.1
fn parse_request_line(line: &str) -> Result<(Method, String, HTTPVersion), ReadError> {
    let mut parts = line.split(' ');

    let method = parts.next().and_then(|w| w.parse().ok());
    let path = parts.next().map(ToOwned::to_owned);
    let version = parts.next().and_then(|w| parse_http_version(w).ok());

    method
        .and_then(|method| Some((method, path?, version?)))
        .ok_or(ReadError::WrongRequestLine)
}

#[cfg(test)]
mod test {
    #[test]
    fn test_parse_request_line() {
        let (method, path, ver) = super::parse_request_line("GET /hello HTTP/1.1").unwrap();

        assert!(method == crate::Method::Get);
        assert!(path == "/hello");
        assert!(ver == crate::common::HTTPVersion(1, 1));

        assert!(super::parse_request_line("GET /hello").is_err());
        assert!(super::parse_request_line("qsd qsd qsd").is_err());
    }
}
