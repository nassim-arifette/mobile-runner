//! Managed calls share admission, manual control, boot scheduling and completion.
use super::{body, header, respond, send, CallSlot, Fleet, Request, Router, TEXT};
use crate::{
    actions::Reply,
    studio::{metadata::actor_header, Boot, Info, Ticket},
};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{mpsc, Mutex, PoisonError},
    thread,
};

/// What `/call` hands to a boot worker.
pub(super) struct Booting {
    admitted: Admitted,
    call: Call,
    boot: Boot,
}

#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default = "empty")]
    arguments: Value,
}
fn empty() -> Value {
    json!({})
}

impl Router<'_> {
    /// Both uploads and tool calls honor manual control before entering a queue.
    fn admit(&self, req: Request, info: Info) -> Option<Admitted> {
        // Agents name themselves. Studio's own page never sends this header.
        let actor = header(&req, "X-Mobile-Actor").map(actor_header);
        match self.desk.admit(actor, info) {
            Ok(ticket) => Some(Admitted { req, ticket }),
            Err(refusal) => {
                send(req, 409, TEXT, refusal);
                None
            }
        }
    }

    pub(super) fn upload(&self, req: Request) {
        const MAX: usize = 256 * 1024 * 1024;
        let target = match upload_target(
            header(&req, "X-Mobile-Target-Uri"),
            header(&req, "X-Mobile-Target"),
        ) {
            Ok(target) => target,
            Err(message) => return send(req, 400, TEXT, message),
        };
        let ext = header(&req, "X-Mobile-Ext")
            .unwrap_or("apk")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "apk" | "ipa") {
            return send(req, 400, TEXT, "Only .apk or .ipa files are supported");
        }
        if !crate::fleet::valid_target(&target) {
            return respond(req, Err(crate::tool_error::invalid("invalid target name")));
        }
        if body::exceeds(&req, MAX) {
            return send(req, 400, TEXT, "upload exceeds 256 MiB");
        }
        let Some(admitted) = self.admit(req, Info::upload(&target, &ext)) else {
            return;
        };
        let fleet = self.fleet.clone();
        admitted.detach(move |req| {
            let expected = req.body_length().map(|len| len as u64);
            let mut tmp = tempfile::Builder::new()
                .suffix(&format!(".{ext}"))
                .tempfile()?;
            let bytes =
                std::io::copy(&mut req.as_reader().take(MAX as u64 + 1), tmp.as_file_mut())?;
            anyhow::ensure!(bytes <= MAX as u64, "upload exceeds 256 MiB");
            anyhow::ensure!(expected.is_none_or(|len| len == bytes), "incomplete upload");
            let tmp = tmp.into_temp_path();
            let path = tmp.to_string_lossy().into_owned();
            let install = json!({"target": target, "path": path});
            fleet.call("install", install)
        });
    }

    pub(super) fn call(&self, mut req: Request) {
        let call = match body::json::<Call>(&mut req, 1024 * 1024) {
            Ok(call) => call,
            Err(error) => return respond(req, Err(error)),
        };
        let Some(admitted) = self.admit(req, Info::new(&call.name, &call.arguments)) else {
            return;
        };
        if matches!(call.name.as_str(), "start_android" | "start_pair") {
            let boot = self.desk.enqueue(admitted.ticket.info.shown.clone());
            // A refused boot drops its `Boot`, which leaves the queue.
            if let Err(
                mpsc::TrySendError::Full(Booting { admitted, .. })
                | mpsc::TrySendError::Disconnected(Booting { admitted, .. }),
            ) = self.boots.try_send(Booting {
                admitted,
                call,
                boot,
            }) {
                admitted.busy("text/plain", "Android boot queue full, retry later");
            }
            return;
        }
        if call.name == "sessions" {
            // Polled often, and never waits for a device.
            return admitted.run(|_| self.fleet.call(&call.name, call.arguments));
        }
        let fleet = self.fleet.clone();
        admitted.detach(move |_| fleet.call(&call.name, call.arguments));
    }
}

/// The request and its activity ticket travel together until the HTTP reply.
struct Admitted {
    req: Request,
    ticket: Ticket,
}

impl Admitted {
    /// Install the ticket's gate on the thread that actually touches the
    /// fleet, including for boots and uploads that waited for a device.
    fn run(mut self, action: impl FnOnce(&mut Request) -> Result<Reply>) {
        let result = crate::fleet::gated(self.ticket.gate(), || action(&mut self.req));
        respond(self.req, self.ticket.finish(result));
    }

    fn busy(self, mime: &str, message: &'static str) {
        let _ = self.ticket.finish(Err(anyhow::anyhow!(message)));
        send(self.req, 503, mime, message);
    }

    /// Waiting for a device must never occupy an HTTP worker. Over capacity,
    /// reject the request before reading an upload or executing a tool.
    fn detach(self, action: impl FnOnce(&mut Request) -> Result<Reply> + Send + 'static) {
        let Some(slot) = CallSlot::take(&self.ticket.desk) else {
            return self.busy(TEXT, "Studio is busy, retry later");
        };
        let job = move || {
            let _slot = slot;
            self.run(action);
        };
        // If no thread can be started, the job is dropped: tiny_http answers
        // the request with 500, the call leaves `running` and frees its slot.
        let _ = thread::Builder::new().name("studio-call".into()).spawn(job);
    }
}

/// The `/upload` target. `X-Mobile-Target-Uri` holds it percent-encoded as
/// UTF-8 (`encodeURIComponent`), so it can carry any target name exactly,
/// spaces and non-Latin letters included. It is decoded strictly and never
/// trimmed. Without it, `X-Mobile-Target` as sent, then `main`.
pub(super) fn upload_target(
    encoded: Option<&str>,
    raw: Option<&str>,
) -> Result<String, &'static str> {
    match encoded {
        Some(encoded) => percent_decode(encoded).ok_or("invalid X-Mobile-Target-Uri"),
        None => Ok(raw.unwrap_or("main").to_owned()),
    }
}

/// Decodes `%XX` escapes. `None` for a `%` without two hex digits, or bytes
/// that are not UTF-8. Other characters stand for themselves.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Runs the boots that `/call` queues, one at a time, until the queue closes.
/// A boot is `running` from when this worker takes it until its reply is
/// sent.
pub(super) fn boot_worker(pending: &Mutex<mpsc::Receiver<Booting>>, fleet: &Fleet) {
    loop {
        let next = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv();
        let Ok(Booting {
            admitted,
            call,
            boot,
        }) = next
        else {
            break;
        };
        boot.start();
        admitted.run(|_| fleet.call(&call.name, call.arguments));
        drop(boot);
    }
}
