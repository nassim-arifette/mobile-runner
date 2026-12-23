//! The wire contract lives here so CLI scenarios and Studio keep their raw
//! text, JSON and PNG replies. No device output is used to infer error codes.
use crate::{fleet, studio, tool_error};
use serde_json::{json, Value};
use std::sync::OnceLock;

mod accounting;
mod definitions;
#[cfg(test)]
mod tests;

pub(crate) fn catalog() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let mut tools = fleet::catalog();
        for tool in tools.as_array_mut().unwrap() {
            definitions::annotate(tool);
        }
        tools
    })
}

pub(super) fn find(name: &str) -> Option<&'static Value> {
    catalog().as_array()?.iter().find(|t| t["name"] == name)
}

pub(super) fn target(tool: &Value, args: &Value) -> Option<String> {
    tool["inputSchema"]["properties"].get("target")?;
    let name = match args.get("target") {
        None => "main",
        Some(raw) => raw.as_str()?,
    };
    fleet::valid_target(name).then(|| name.to_owned())
}

pub(super) fn success(tool: &Value, text: String, legacy: bool) -> Value {
    let mut result = json!({"content":[{"type":"text"}]});
    if !legacy && tool.get("outputSchema").is_some() {
        // A joined client can talk to a Studio from before structured results.
        // Preserve the original reply verbatim, including older text formats.
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if tool["name"] == "sessions" && value.is_array() {
                if let Some(summary) = accounting::summarize(&value) {
                    result["structuredContent"]["accounting"] = summary;
                }
                result["structuredContent"]["sessions"] = value;
            } else if value.is_object() {
                result["structuredContent"] = value;
            }
        }
    }
    result["content"][0]["text"] = Value::String(text);
    result
}

pub(super) fn failure(error: &anyhow::Error, target: Option<String>, legacy: bool) -> Value {
    let mut result =
        json!({"isError":true,"content":[{"type":"text","text":format!("{error:#}")}]});
    if !legacy {
        let rejection = if studio::refused(error) {
            Some("MANUAL_CONTROL")
        } else {
            tool_error::code(error)
        };
        let phase = match rejection {
            Some("EXPECTATION_TIMEOUT") => "observation",
            Some(_) => "preflight",
            None => "execution",
        };
        result["structuredContent"] = json!({"error":{
            "code":rejection.unwrap_or("EXECUTION_FAILED"),
            "phase":phase,"target":target,
            "effect":if rejection.is_some() {"none"} else {"unknown"},
            "retryable":rejection == Some("STUDIO_BUSY")
        }});
    }
    result
}
