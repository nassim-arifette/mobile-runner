//! Studio status, control and preference routes.
use super::{
    body, boot_workers,
    reply::{bad_request, ok_json, HttpReply},
    Desk, Fleet, Request, TEXT,
};
use crate::host::memory;
use crate::studio::{
    preferences::{prefs_response, PREFS_MAX},
    ACTIVITY_MAX,
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::path::Path;
use tiny_http::Method;

/// Events in one `GET /activity` reply when `limit` is absent.
pub(super) const ACTIVITY_PAGE: usize = 100;

pub(super) fn prefs(req: &mut Request, method: &Method, path: &Path, token: &str) -> HttpReply {
    if matches!(method, Method::Put | Method::Post | Method::Patch) && body::exceeds(req, PREFS_MAX)
    {
        return bad_request(&format!("preferences exceed {} KiB", PREFS_MAX / 1024));
    }
    prefs_response(method, body::Body::new(req), path, token)
}

pub(super) fn matrix_status(method: &Method, fleet: &Fleet) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /matrix-status".to_vec());
    }
    ok_json(&fleet.matrix_status())
}

/// Reads `since` and `limit` from a `/activity` query string. Other
/// parameters are ignored.
pub(super) fn page(url: &str) -> Result<(u64, usize), &'static str> {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    let (mut since, mut limit) = (0, ACTIVITY_PAGE);
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "since" => {
                since = value.parse().map_err(|_| "since must be a whole number")?;
            }
            "limit" => {
                limit = value
                    .parse()
                    .ok()
                    .filter(|n| (1..=ACTIVITY_MAX).contains(n))
                    .ok_or("limit must be between 1 and 200")?;
            }
            _ => {}
        }
    }
    Ok((since, limit))
}

/// `GET /activity?since=<id>&limit=<n>`.
pub(super) fn activity(method: &Method, url: &str, desk: &Desk) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /activity".to_vec());
    }
    match page(url) {
        Ok((since, limit)) => ok_json(&desk.activity(since, limit)),
        Err(message) => bad_request(message),
    }
}

/// Keep malformed input out of diagnostics on the control routes.
fn command<T: DeserializeOwned>(
    req: &mut Request,
    usage: &str,
    too_large: &str,
) -> Result<T, HttpReply> {
    body::json(req, 1024).map_err(|error| {
        if error.is::<serde_json::Error>() || error.is::<std::io::Error>() {
            bad_request(usage)
        } else {
            bad_request(too_large)
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    target: String,
    owner: String,
}

/// `GET /control` lists the targets under manual control. `POST /control`
/// takes a target over (`"owner": "human"`) or hands it back (`"agent"`).
pub(super) fn control(req: &mut Request, desk: &Desk) -> HttpReply {
    match req.method() {
        Method::Get => return ok_json(&desk.held()),
        Method::Post => {}
        _ => return (405, TEXT, b"Use GET or POST for /control".to_vec()),
    }
    let usage = r#"send {"target":"<target>","owner":"human"} or "owner":"agent""#;
    let Control { target, owner } =
        match command(req, usage, "control requests are limited to 1 KiB") {
            Ok(request) => request,
            Err(reply) => return reply,
        };
    if !crate::fleet::valid_target(&target) {
        return bad_request("invalid target name");
    }
    let human = match owner.as_str() {
        "human" => true,
        "agent" => false,
        _ => return bad_request(r#"owner must be "human" or "agent""#),
    };
    if let Err(message) = desk.control(&target, human) {
        return bad_request(&message);
    }
    let mut value = desk.held();
    value["ok"] = json!(true);
    value["target"] = json!(target);
    value["owner"] = json!(owner);
    ok_json(&value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepAwake {
    target: String,
    on: bool,
}

/// `POST /keep-awake` stops (`"on": true`) or allows (`false`) the idle
/// monitor pausing one target.
pub(super) fn keep_awake(req: &mut Request, fleet: &Fleet) -> HttpReply {
    if req.method() != &Method::Post {
        return (405, TEXT, b"Use POST for /keep-awake".to_vec());
    }
    let usage = r#"send {"target":"<target>","on":true} or "on":false"#;
    let KeepAwake { target, on } =
        match command(req, usage, "keep-awake requests are limited to 1 KiB") {
            Ok(request) => request,
            Err(reply) => return reply,
        };
    match fleet.keep_awake(&target, on) {
        Ok(awake) => ok_json(&json!({"ok": true, "target": target, "on": on, "keep_awake": awake})),
        Err(message) => bad_request(&message),
    }
}

/// `GET /host`: memory headroom, Studio's boot queue and the idle pause.
pub(super) fn host(method: &Method, desk: &Desk) -> HttpReply {
    if method != &Method::Get {
        return (405, TEXT, b"Use GET for /host".to_vec());
    }
    let mut reply = serde_json::to_value(memory()).unwrap();
    reply["os"] = json!(std::env::consts::OS);
    reply["boot"] = desk.boot_status(boot_workers());
    reply["idle_pause_secs"] = json!(crate::fleet::idle_pause_secs());
    ok_json(&reply)
}
