use std::io::Read;
use std::io::Result as IoResult;
use std::io::{Error as IoError, ErrorKind};
use std::sync::mpsc::channel;
use std::sync::mpsc::{Receiver, Sender};

/// A `Reader` that reads exactly the number of bytes from a sub-reader.
///
/// If the limit is reached, it returns EOF. If the limit is not reached
/// when the destructor is called, the remaining bytes will be read and
/// thrown away (PATCH(mobile-runner): not by the destructor, which hands the
/// sub-reader to the returned `Receiver` as an `Unread`; see below).
pub struct EqualReader<R>
where
    R: Read + Send + 'static,
{
    // PATCH(mobile-runner): `None` once `drop` has handed it over.
    reader: Option<R>,
    size: usize,
    last_read_signal: Sender<Unread>,
}

impl<R> EqualReader<R>
where
    R: Read + Send + 'static,
{
    pub fn new(reader: R, size: usize) -> (EqualReader<R>, Receiver<Unread>) {
        let (tx, rx) = channel();

        let r = EqualReader {
            reader: Some(reader),
            size,
            last_read_signal: tx,
        };

        (r, rx)
    }
}

impl<R> Read for EqualReader<R>
where
    R: Read + Send + 'static,
{
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        if self.size == 0 {
            return Ok(0);
        }

        let buf = if buf.len() < self.size {
            buf
        } else {
            &mut buf[..self.size]
        };

        // PATCH(mobile-runner): `reader` is only `None` inside `drop`.
        let reader = match self.reader.as_mut() {
            Some(reader) => reader,
            None => return Ok(0),
        };

        match reader.read(buf) {
            Ok(len) => {
                self.size -= len;
                Ok(len)
            }
            err @ Err(_) => err,
        }
    }
}

// PATCH(mobile-runner): most bytes of an unread body that `Unread::discard`
// reads and throws away so that the connection can serve its next request,
// and the buffer it uses. The limit is above Studio's largest body (a 256 MiB
// upload), so a refused upload, even one somewhat over Studio's limit, is
// discarded and its client reads the answer instead of a connection reset.
const MAX_DRAIN: usize = 512 * 1024 * 1024;
const DRAIN_CHUNK: usize = 8 * 1024;

/// PATCH(mobile-runner): the rest of a request body that was dropped unread.
///
/// Upstream's destructor read it into `vec![0; remaining]`, the declared
/// Content-Length, on the thread that dropped the request. One request
/// declaring a huge length, even one answered 403, aborted the process, and a
/// client that declared a body and sent nothing held that thread, an HTTP
/// worker of the application, until it disconnected. Now the destructor hands
/// the body's reader to the connection, which calls `discard` on its own
/// thread before it reads the next request (`ClientConnection::read`).
pub struct Unread {
    reader: Box<dyn Read + Send>,
    size: usize,
}

impl Unread {
    /// Reads the rest of the body through a fixed buffer and throws it away.
    /// Fails without reading when more than `MAX_DRAIN` bytes are left, and
    /// when a read fails or the client closes the connection first. The
    /// connection is then closed, so the rest of the body is never parsed as
    /// the next request.
    pub fn discard(mut self) -> IoResult<()> {
        if self.size > MAX_DRAIN {
            let msg = "unread request body too large to discard";
            return Err(IoError::new(ErrorKind::InvalidData, msg));
        }

        let mut buf = [0u8; DRAIN_CHUNK];
        while self.size > 0 {
            let len = self.size.min(DRAIN_CHUNK);

            match self.reader.read(&mut buf[..len]) {
                Ok(0) => {
                    let msg = "connection closed inside the request body";
                    return Err(IoError::new(ErrorKind::UnexpectedEof, msg));
                }
                Ok(read) => self.size -= read,
                Err(ref e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }

        Ok(())
    }
}

impl<R> Drop for EqualReader<R>
where
    R: Read + Send + 'static,
{
    // PATCH(mobile-runner): hands what is left to the connection (see
    // `Unread`) instead of reading it here. If the connection is gone, the
    // reader is dropped here, unread.
    fn drop(&mut self) {
        if self.size == 0 {
            return;
        }

        if let Some(reader) = self.reader.take() {
            let unread = Unread {
                reader: Box::new(reader),
                size: self.size,
            };
            self.last_read_signal.send(unread).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EqualReader;
    use std::io::Read;

    #[test]
    fn test_limit() {
        use std::io::Cursor;

        let org_reader = Cursor::new("hello world".to_string().into_bytes());

        let (mut equal_reader, unread) = EqualReader::new(org_reader, 5);

        let mut string = String::new();
        equal_reader.read_to_string(&mut string).unwrap();
        assert_eq!(string, "hello");

        drop(equal_reader);
        assert!(unread.recv().is_err(), "nothing is left to discard");
    }

    #[test]
    fn test_not_enough() {
        use std::io::Cursor;

        let org_reader = Cursor::new("hello world".to_string().into_bytes());

        let (mut equal_reader, unread) = EqualReader::new(org_reader, 5);

        let mut vec = [0];
        equal_reader.read_exact(&mut vec).unwrap();
        assert_eq!(vec[0], b'h');

        drop(equal_reader);
        unread.recv().unwrap().discard().unwrap();
    }
}
