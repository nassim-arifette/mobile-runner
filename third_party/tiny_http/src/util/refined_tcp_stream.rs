use std::io::Result as IoResult;
use std::io::{Error as IoError, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::connection::Connection;
#[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
use crate::ssl::SslStream;

pub(crate) enum Stream {
    Http(Connection),
    #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
    Https(SslStream),
}

impl Stream {
    // PATCH(mobile-runner): replaces upstream's `Clone`, which panicked, on
    // the accept thread, when the socket could not be duplicated (for example
    // when the process has no file descriptor left).
    fn try_clone(&self) -> IoResult<Self> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.try_clone().map(Stream::Http),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => Ok(Stream::Https(ssl_stream.clone())),
        }
    }
}

impl From<Connection> for Stream {
    fn from(tcp_stream: Connection) -> Self {
        Stream::Http(tcp_stream)
    }
}

impl Stream {
    fn secure(&self) -> bool {
        match self {
            Stream::Http(_) => false,
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(_) => true,
        }
    }

    fn peer_addr(&mut self) -> IoResult<Option<SocketAddr>> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.peer_addr(),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.peer_addr(),
        }
    }

    fn shutdown(&mut self, how: Shutdown) -> IoResult<()> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.shutdown(how),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.shutdown(how),
        }
    }

    // PATCH(mobile-runner): see `RefinedTcpStream::set_read_timeout`. A TLS
    // stream keeps the timeout set when it was accepted.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> IoResult<()> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.set_read_timeout(timeout),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(_) => Ok(()),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.read(buf),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.write(buf),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.write(buf),
        }
    }

    fn flush(&mut self) -> IoResult<()> {
        match self {
            Stream::Http(tcp_stream) => tcp_stream.flush(),
            #[cfg(any(feature = "ssl-openssl", feature = "ssl-rustls"))]
            Stream::Https(ssl_stream) => ssl_stream.flush(),
        }
    }
}

pub struct RefinedTcpStream {
    stream: Stream,
    close_read: bool,
    close_write: bool,
    // PATCH(mobile-runner): shared by the reading and the writing half of a
    // connection, and set once a read or a write has failed, a timeout
    // included. Further reads then fail at once, without waiting for the
    // client, and `ClientConnection` reads no further request: on Windows, a
    // socket whose receive timed out is in an indeterminate state.
    failed: Arc<AtomicBool>,
}

impl RefinedTcpStream {
    // PATCH(mobile-runner): fails instead of panicking (see `try_clone`).
    pub(crate) fn new<S>(stream: S) -> IoResult<(RefinedTcpStream, RefinedTcpStream)>
    where
        S: Into<Stream>,
    {
        let stream: Stream = stream.into();

        let (read, write) = (stream.try_clone()?, stream);
        let failed = Arc::new(AtomicBool::new(false));

        let read = RefinedTcpStream {
            stream: read,
            close_read: true,
            close_write: false,
            failed: failed.clone(),
        };

        let write = RefinedTcpStream {
            stream: write,
            close_read: false,
            close_write: true,
            failed,
        };

        Ok((read, write))
    }

    /// Returns true if this struct wraps around a secure connection.
    #[inline]
    pub(crate) fn secure(&self) -> bool {
        self.stream.secure()
    }

    pub(crate) fn peer_addr(&mut self) -> IoResult<Option<SocketAddr>> {
        self.stream.peer_addr()
    }

    /// PATCH(mobile-runner): see the `failed` field.
    pub(crate) fn failure(&self) -> Arc<AtomicBool> {
        self.failed.clone()
    }

    /// PATCH(mobile-runner): changes how long one read may wait for the
    /// client (`ClientConnection` lowers it to the time left for a request
    /// head). It applies to both halves, which share one socket.
    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> IoResult<()> {
        self.stream.set_read_timeout(timeout)
    }
}

impl Drop for RefinedTcpStream {
    fn drop(&mut self) {
        if self.close_read {
            self.stream.shutdown(Shutdown::Read).ok();
        }

        if self.close_write {
            self.stream.shutdown(Shutdown::Write).ok();
        }
    }
}

// PATCH(mobile-runner): see the `failed` field. A read that fails marks the
// connection, but does not shut it down, so that the application can still
// answer (for example a 400 for a body that stopped coming).
impl Read for RefinedTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        if self.failed.load(Ordering::Relaxed) {
            let msg = "the connection failed earlier";
            return Err(IoError::new(ErrorKind::ConnectionAborted, msg));
        }
        let read = self.stream.read(buf);
        if let Err(ref e) = read {
            if e.kind() != ErrorKind::Interrupted {
                self.failed.store(true, Ordering::Relaxed);
            }
        }
        read
    }
}

// PATCH(mobile-runner): a write that fails, for example after the write
// timeout (`Server::set_timeouts`) because the client reads nothing, shuts the
// connection down and marks it (`failed`). The response is then cut anyway,
// the next writes and reads on this connection fail at once instead of each
// waiting for the timeout again, and no further request is read, even one
// already buffered. A client that never reads holds a thread for one write
// timeout; one that reads a little at a time, slower than the answer is
// written, can hold it longer, as each write waits at most one timeout.
impl Write for RefinedTcpStream {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        let written = self.stream.write(buf);
        self.close_on_error(written)
    }

    fn flush(&mut self) -> IoResult<()> {
        let flushed = self.stream.flush();
        self.close_on_error(flushed)
    }
}

impl RefinedTcpStream {
    fn close_on_error<T>(&mut self, result: IoResult<T>) -> IoResult<T> {
        if let Err(ref e) = result {
            if e.kind() != ErrorKind::Interrupted {
                self.failed.store(true, Ordering::Relaxed);
                self.stream.shutdown(Shutdown::Both).ok();
            }
        }
        result
    }
}
