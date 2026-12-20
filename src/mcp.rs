//! JSON-RPC framing, initialization and tool dispatch over stdio.
mod contract;
mod scheduler;
pub(crate) use contract::catalog;
pub use scheduler::serve;

use crate::actions::Reply;
use anyhow::Result;
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::{json, Value};
use std::{
    io::{self, BufWriter, Write},
    sync::OnceLock,
};

type Dispatch<'a> = dyn Fn(&str, Value) -> Result<Reply> + Sync + 'a;

/// How this MCP server identifies itself to Studio, set by the first
/// `initialize`. One process serves one MCP client.
static ACTOR: OnceLock<String> = OnceLock::new();

// A stdio server has one peer. Keep pre-structured clients on text and PNG.
static LEGACY: OnceLock<bool> = OnceLock::new();

fn legacy() -> bool {
    LEGACY.get() == Some(&true)
}

/// Longest client name kept in the actor.
const CLIENT_NAME_MAX: usize = 40;

/// How much of a client name is read before it is redacted and clipped. Any
/// run of hex digits that starts within the first 40 characters fits whole.
const CLIENT_NAME_SCAN: usize = 1024;

/// The `X-Mobile-Actor` value for calls from this MCP server, `mcp:<client
/// name>` or `mcp`. `None` until a client has sent `initialize`, which is
/// always the case for `run --join` scenarios.
pub fn actor() -> Option<&'static str> {
    ACTOR.get().map(String::as_str)
}

/// Builds the actor from `clientInfo.name`. Keeps ASCII letters, digits,
/// spaces, `.`, `_` and `-`, turns other whitespace into spaces and joins
/// runs of spaces. Redacts that as Studio's feed does, so a name that holds
/// the session token shows `[redacted]`, and only then keeps at most 40
/// characters, so no part of a token is left. An empty result gives `mcp`.
fn actor_for(name: Option<&str>) -> String {
    let mut label = String::new();
    for c in name.unwrap_or_default().chars() {
        if label.len() == CLIENT_NAME_SCAN {
            break;
        }
        if c.is_ascii_whitespace() {
            if !label.is_empty() && !label.ends_with(' ') {
                label.push(' ');
            }
        } else if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            label.push(c);
        }
    }
    let label: String = crate::studio::redact(&label)
        .chars()
        .take(CLIENT_NAME_MAX)
        .collect();
    let label = label.trim_end();
    if label.is_empty() {
        "mcp".into()
    } else {
        format!("mcp:{label}")
    }
}

enum Response {
    Json(Value),
    Image(Value, Vec<u8>),
}

impl Response {
    // Lock stdout for exactly one complete frame, never while waiting for a phone.
    fn send(self) -> Result<()> {
        let mut out = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
        self.write(&mut out)?;
        out.flush()?;
        Ok(())
    }

    fn write(self, out: &mut impl Write) -> Result<()> {
        match self {
            Self::Json(msg) => serde_json::to_writer(&mut *out, &msg)?,
            Self::Image(id, bytes) => {
                // A full-size base64 copy per concurrent screenshot can exhaust
                // the host's remaining memory. Stream directly into the frame.
                out.write_all(br#"{"jsonrpc":"2.0","id":"#)?;
                serde_json::to_writer(&mut *out, &id)?;
                out.write_all(
                    br#","result":{"content":[{"type":"image","mimeType":"image/png","data":""#,
                )?;
                let mut encoder = EncoderWriter::new(&mut *out, &STANDARD);
                encoder.write_all(&bytes)?;
                encoder.finish()?.write_all(br#""}]}}"#)?;
            }
        }
        out.write_all(b"\n")?;
        Ok(())
    }
}

fn err(id: &Value, code: i32, message: &str) -> Response {
    Response::Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}

fn handle(call: Option<&Dispatch<'_>>, mut r: Value) -> Option<Response> {
    if r["jsonrpc"] != "2.0" || !r["method"].is_string() {
        return Some(err(&r["id"], -32600, "Invalid request"));
    }
    let id = r.get_mut("id")?.take();
    let method = r["method"].take();
    let p = &mut r["params"];
    let result = match method.as_str()? {
        "initialize" => {
            let _ = ACTOR.set(actor_for(p["clientInfo"]["name"].as_str()));
            let version = match p["protocolVersion"].as_str() {
                Some("2025-11-25") => "2025-11-25",
                Some("2024-11-05") => "2024-11-05",
                _ => "2025-06-18",
            };
            let _ = LEGACY.set(version == "2024-11-05");
            json!({
                "protocolVersion": version,
                "serverInfo": {"name": "mobile-runner", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"tools": {}},
                "instructions": concat!(
                    "Call sessions with capabilities=true to discover active devices and supported tools. ",
                    "Use the returned target and session together to guard actions. ",
                    "Calls on one target are ordered. Different targets can run concurrently. ",
                    "Check tapped and matched before repeating an action. ",
                    "Never replay a mutation with unknown effect. Screenshots are inline PNGs."
                )
            })
        }
        "ping" => json!({}),
        "tools/list" if legacy() => json!({"tools":crate::fleet::catalog()}),
        "tools/list" => json!({"tools":catalog()}),
        "tools/call" => {
            let args = p
                .get_mut("arguments")
                .map(Value::take)
                .unwrap_or_else(|| json!({}));
            let Some(name) = p["name"].as_str() else {
                return Some(err(&id, -32602, "Missing tool name"));
            };
            let Some(tool) = contract::find(name) else {
                return Some(err(&id, -32602, "Unknown tool name"));
            };
            if !args.is_object() {
                return Some(err(&id, -32602, "Tool arguments must be an object"));
            }
            let call = call?;
            let target = contract::target(tool, &args);
            // With mcp --studio, Studio in this process records the call and
            // applies its manual-control holds. Otherwise this calls through.
            match crate::studio::observe(name, args, |name, args| call(name, args)) {
                Ok(Reply::Text(text)) => contract::success(tool, text, legacy()),
                Ok(Reply::Image(bytes)) => return Some(Response::Image(id, bytes)),
                Err(e) => contract::failure(&e, target, legacy()),
            }
        }
        _ => return Some(err(&id, -32601, "Method not found")),
    };
    let mut message = json!({"jsonrpc":"2.0","id":id});
    message["result"] = result;
    Some(Response::Json(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn streams_complete_images_and_escapes_request_ids() -> Result<()> {
        let id = json!("a\"b\nc");
        for len in [0, 1, 2, 3, 65537, 1024 * 1024] {
            let mut out = vec![];
            Response::Image(id.clone(), vec![0xfb; len]).write(&mut out)?;
            assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 1);
            let value: Value = serde_json::from_slice(&out)?;
            assert_eq!(value["id"], id);
            let image = &value["result"]["content"][0];
            assert_eq!(image["mimeType"], "image/png");
            assert_eq!(
                STANDARD.decode(image["data"].as_str().unwrap())?,
                vec![0xfb; len]
            );
        }
        Ok(())
    }

    #[test]
    fn client_names_become_short_ascii_actors() {
        let cases = [
            (Some("Claude Code"), "mcp:Claude Code"),
            (Some("codex-mcp-client"), "mcp:codex-mcp-client"),
            (Some("  Cursor (1.2)\t\n beta  "), "mcp:Cursor 1.2 beta"),
            (Some("Zed ✓ Éditeur"), "mcp:Zed diteur"),
            (Some("a\u{0}b\r\nc"), "mcp:ab c"),
            (Some("x: http://h/#tok"), "mcp:x httphtok"),
            (Some("!!! ???"), "mcp"),
            (Some("   "), "mcp"),
            (Some(""), "mcp"),
            (None, "mcp"),
        ];
        for (name, actor) in cases {
            assert_eq!(actor_for(name), actor, "{name:?}");
        }
        let long = actor_for(Some(&"VeryLongClientName ".repeat(8)));
        assert_eq!(long, "mcp:VeryLongClientName VeryLongClientName Ve");
        let exact = actor_for(Some(&"z".repeat(100)));
        assert_eq!(exact.len(), 4 + CLIENT_NAME_MAX);
        // A name that holds the session token (48 hex digits) is redacted
        // before it is clipped, wherever the 40 characters end, so no part of
        // the token reaches Studio's feed or an `X-Mobile-Actor` header.
        let token = "0123456789abcdef".repeat(3);
        assert_eq!(actor_for(Some(&token)), "mcp:[redacted]");
        assert_eq!(
            actor_for(Some(&format!("Agent {}", token.to_uppercase()))),
            "mcp:Agent [redacted]"
        );
        for before in [8, 20, 30, 39] {
            let actor = actor_for(Some(&format!("{}-{token} tail", "q".repeat(before))));
            let shown: String = format!("{}-[redacted] tail", "q".repeat(before))
                .chars()
                .take(CLIENT_NAME_MAX)
                .collect();
            assert_eq!(actor, format!("mcp:{}", shown.trim_end()), "{before}");
            assert!(!actor.contains("0123"), "{actor}");
        }
        // Text dropped by the filter cannot hide a token from the redaction.
        let spaced = format!("x{}{token}", " <>".repeat(400));
        assert_eq!(actor_for(Some(&spaced)), "mcp:x [redacted]");
    }

    #[test]
    fn initialize_sets_the_actor_once() {
        let init = |name: &str| {
            json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                   "params":{"protocolVersion":"2025-06-18","clientInfo":{"name":name,"version":"1"}}})
        };
        let Some(Response::Json(reply)) = handle(None, init("Test Client <1>")) else {
            panic!("initialize must reply");
        };
        assert_eq!(reply["result"]["serverInfo"]["name"], "mobile-runner");
        assert_eq!(actor(), Some("mcp:Test Client 1"));
        // A second initialize in the same process keeps the first name.
        handle(None, init("Other"));
        assert_eq!(actor(), Some("mcp:Test Client 1"));
    }
}
