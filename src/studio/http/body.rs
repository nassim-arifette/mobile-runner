//! Check declared sizes before opening a body and enforce the limit while
//! reading it. A syntactically complete JSON prefix is not a complete request.

use crate::proc::read_limited;
use anyhow::{ensure, Result};
use serde::de::DeserializeOwned;
use std::io::{self, Read};
use tiny_http::Request;

pub(super) fn exceeds(req: &Request, limit: usize) -> bool {
    req.body_length().is_some_and(|len| len > limit)
}

pub(super) fn check_size(req: &Request, limit: usize) -> Result<()> {
    // Keep the diagnostic used by read_limited for an oversized stream.
    ensure!(!exceeds(req, limit), "response exceeds {limit} bytes");
    Ok(())
}

pub(super) fn json<T: DeserializeOwned>(req: &mut Request, limit: usize) -> Result<T> {
    check_size(req, limit)?;
    let bytes = read_limited(Body::new(req), limit)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Delay tiny_http's 100 Continue until a handler actually reads the body.
/// Its reader exposes an early client disconnect as EOF, even if a declared
/// Content-Length has not been reached.
pub(super) struct Body<'a> {
    req: &'a mut Request,
    remaining: Option<usize>,
}

impl<'a> Body<'a> {
    pub(super) fn new(req: &'a mut Request) -> Self {
        let remaining = req.body_length();
        Self { req, remaining }
    }
}

impl Read for Body<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.req.as_reader().read(buf)?;
        if let Some(remaining) = &mut self.remaining {
            if n == 0 && !buf.is_empty() && *remaining > 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete request body",
                ));
            }
            *remaining = remaining.saturating_sub(n);
        }
        Ok(n)
    }
}
