use crate::{actions::Reply, fleet::catalog};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};

fn err(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
type Dispatch<'a> = dyn Fn(&str, Value) -> Result<Reply> + 'a;
pub fn handle(call: &Dispatch<'_>, r: Value) -> Option<Value> {
    let id = &r["id"];
    if r["jsonrpc"] != "2.0" || !r["method"].is_string() {
        return Some(err(id, -32600, "Invalid request"));
    }
    r.get("id")?;
    let p = &r["params"];
    let result = match r["method"].as_str()? {
        "initialize" => {
            json!({"protocolVersion":match p["protocolVersion"].as_str(){Some("2025-11-25")=>"2025-11-25",Some("2024-11-05")=>"2024-11-05",_=>"2025-06-18"},"serverInfo":{"name":"mobile-runner","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{}},"instructions":"Start or attach each device with its own target name. Reuse that target for subsequent actions. Screenshots are returned inline."})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":catalog()}),
        "tools/call" => {
            let Some(name) = p["name"].as_str() else {
                return Some(err(id, -32602, "Missing tool name"));
            };
            match call(name, p.get("arguments").cloned().unwrap_or(json!({}))) {
                Ok(Reply::Text(text)) => {
                    let mut response = json!({"content":[{"type":"text"}]});
                    response["content"][0]["text"] = Value::String(text);
                    response
                }
                Ok(Reply::Image(bytes)) => {
                    let mut response = json!({"content":[{"type":"image","mimeType":"image/png"}]});
                    response["content"][0]["data"] = Value::String(STANDARD.encode(bytes));
                    response
                }
                Err(e) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]})
                }
            }
        }
        _ => return Some(err(id, -32601, "Method not found")),
    };
    // Move large image and UI-tree payloads into the envelope without cloning.
    let mut message = json!({"jsonrpc":"2.0","id":id});
    message["result"] = result;
    Some(message)
}
pub fn serve(call: &Dispatch<'_>) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input
            .by_ref()
            .take(1024 * 1024 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        ensure!(line.len() <= 1024 * 1024, "MCP frame too large");
        let result = match serde_json::from_slice(&line) {
            Ok(r) => handle(call, r),
            Err(_) => Some(err(&Value::Null, -32700, "Parse error")),
        };
        if let Some(msg) = result {
            serde_json::to_writer(&mut out, &msg)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}
