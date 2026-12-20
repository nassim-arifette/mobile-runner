//! One response policy for regular replies and borrowed preview frames.
use super::{PAGE, TEXT};
use crate::{actions::Reply, studio::Refusal};
use anyhow::Result;
use serde_json::Value;
use std::{io::Cursor, sync::OnceLock};
use tiny_http::{Header, Request, Response, StatusCode};

pub(super) type HttpReply = (u16, &'static str, Vec<u8>);

pub(super) fn ok_json(value: &Value) -> HttpReply {
    (200, "application/json", serde_json::to_vec(value).unwrap())
}

pub(super) fn bad_request(message: &str) -> HttpReply {
    (400, TEXT, message.as_bytes().to_vec())
}

pub(super) fn respond(req: Request, result: Result<Reply>) {
    match result {
        Ok(Reply::Image(png)) => send(req, 200, "image/png", png),
        Ok(Reply::Text(s)) => send(req, 200, TEXT, s),
        Err(e) if e.is::<Refusal>() => send(req, 409, TEXT, e.to_string()),
        Err(e) => send_with_code(
            req,
            400,
            TEXT,
            format!("{e:#}").as_bytes(),
            crate::tool_error::code(&e),
        ),
    }
}

pub(super) fn send(req: Request, status: u16, mime: &str, bytes: impl AsRef<[u8]>) {
    send_with_code(req, status, mime, bytes.as_ref(), None);
}

fn send_with_code(req: Request, status: u16, mime: &str, bytes: &[u8], code: Option<&str>) {
    let mut res = response(status, mime, bytes);
    if let Some(code) = code {
        res.add_header(Header::from_bytes("X-Mobile-Error-Code", code).unwrap());
    }
    let _ = req.respond(res);
}

/// tiny_http writes the slice synchronously. An in-flight preview can
/// borrow the cache entry without cloning its PNG or holding the cache lock.
pub(super) fn response<'a>(status: u16, mime: &str, bytes: &'a [u8]) -> Response<Cursor<&'a [u8]>> {
    let mut res = Response::new(
        StatusCode(status),
        vec![],
        Cursor::new(bytes),
        Some(bytes.len()),
        None,
    );
    for (k, v) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        ("Content-Security-Policy", studio_csp()),
    ] {
        res.add_header(Header::from_bytes(k, v).unwrap());
    }
    res
}

/// The page's own policy, from its `<meta http-equiv="Content-Security-Policy">`,
/// plus `frame-ancestors 'none'`, which a meta tag cannot carry. `response` adds
/// it to every reply. It is harmless on JSON, text and PNG replies.
pub(super) fn studio_csp() -> &'static str {
    static CSP: OnceLock<String> = OnceLock::new();
    CSP.get_or_init(|| {
        let page = std::str::from_utf8(PAGE).unwrap_or_default();
        header_policy(meta_csp(page))
    })
}

/// The `Content-Security-Policy` header for a meta policy. Line breaks and
/// tabs, as in a policy wrapped over several lines, become spaces, which
/// CSP reads the same. A header value must be printable ASCII: tiny_http
/// would send a CR or LF as it is, which splits the reply's headers. Without
/// a usable meta policy, the page loads nothing, which a test catches.
pub(super) fn header_policy(meta: Option<&str>) -> String {
    let policy = meta
        .map(|p| p.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty() && p.bytes().all(|b| (0x20..=0x7e).contains(&b)))
        .unwrap_or_else(|| "default-src 'none'".into());
    format!("{policy}; frame-ancestors 'none'")
}

/// The `content` of the first `<meta>` tag whose `http-equiv` is
/// `Content-Security-Policy`, without a trailing `;`.
pub(super) fn meta_csp(page: &str) -> Option<&str> {
    // ASCII lowercasing keeps every byte offset.
    let lower = page.to_ascii_lowercase();
    lower.match_indices("<meta").find_map(|(at, _)| {
        let end = at + lower[at..].find('>')?;
        let tag = &lower[at..end];
        if !tag.contains(r#"http-equiv="content-security-policy""#) {
            return None;
        }
        let start = at + tag.find(r#"content=""#)? + r#"content=""#.len();
        let stop = start + page[start..end].find('"')?;
        Some(page[start..stop].trim().trim_end_matches(';').trim_end())
    })
}
