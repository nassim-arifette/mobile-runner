//! Read and validate a frame once before matching or exposing any UI data.
use super::{X86Sim, RPC_TIMEOUT};
use crate::{
    poll::PollInterval,
    snapshot::{self, Snapshot},
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

const MAX_IMAGE: usize = 16 * 1024 * 1024;

struct Screen {
    elements: Vec<Value>,
    truncated: bool,
}

impl Screen {
    fn parse(mut data: Value, phone: &str) -> Result<Self> {
        ensure!(data["phone"] == phone, "invalid x86Sim snapshot");
        let elements = data
            .get_mut("elements")
            .and_then(Value::as_array_mut)
            .context("invalid x86Sim snapshot")?;
        Ok(Self {
            elements: std::mem::take(elements),
            truncated: data["truncated"] == true,
        })
    }
}

impl X86Sim {
    fn screen(&mut self) -> Result<Screen> {
        let mut reply = self.call("snapshot", json!({"json":true}), RPC_TIMEOUT)?;
        Screen::parse(reply["structuredContent"].take(), &self.phone)
    }

    pub fn snapshot(&mut self, options: &Snapshot) -> Result<Value> {
        options.validate()?;
        let screen = self.screen()?;
        let rows = screen.elements.iter().filter_map(element);
        Ok(options.page("x86sim", rows, screen.truncated))
    }

    pub fn tap_label(&mut self, label: &str) -> Result<()> {
        // A text target can match a substring or OCR fallback upstream. Resolve
        // an exact label or identifier from this frame and send only its ref.
        let screen = self.screen()?;
        let target = exact_ref(&screen.elements, label)?;
        self.action("tap", json!({"target":target}))
    }

    pub fn wait_for(&mut self, label: &str, timeout: Duration, poll_ms: Option<u32>) -> Result<()> {
        ensure!(!label.trim().is_empty(), "empty x86Sim label");
        // x86Sim's wait_for accepts substrings (e.g. "Saved" in "Not Saved")
        // and returns only prose. Check the original, uncropped records.
        let deadline = Instant::now() + timeout;
        let mut interval = PollInterval::new(poll_ms);
        loop {
            if self
                .screen()?
                .elements
                .iter()
                .any(|row| matches_label(row, label))
            {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "timed out waiting for {label:?}");
            thread::sleep(remaining.min(interval.next_delay()));
            ensure!(Instant::now() < deadline, "timed out waiting for {label:?}");
        }
    }

    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        // Default scale is one pixel per point, as used by tap, swipe and snapshot.
        let reply = self.call("screenshot", json!({"format":"png"}), RPC_TIMEOUT)?;
        png_image(&reply)
    }
}

fn png_image(reply: &Value) -> Result<Vec<u8>> {
    let data = reply["content"]
        .as_array()
        .and_then(|parts| {
            parts
                .iter()
                .find(|p| p["type"] == "image" && p["mimeType"] == "image/png")
        })
        .and_then(|p| p["data"].as_str())
        .context("missing x86Sim PNG image")?;
    ensure!(
        data.len() <= MAX_IMAGE.div_ceil(3) * 4,
        "x86Sim PNG exceeds 16 MiB"
    );
    let bytes = STANDARD.decode(data)?;
    ensure!(
        bytes.len() <= MAX_IMAGE
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            && bytes.ends_with(b"IEND\xaeB\x60\x82"),
        "invalid x86Sim PNG"
    );
    let reader = png::Decoder::new(bytes.as_slice()).read_info()?;
    let info = reader.info();
    ensure!(
        u64::from(info.width) * u64::from(info.height) <= 16_777_216,
        "oversized x86Sim PNG dimensions"
    );
    Ok(bytes)
}

fn secure(row: &Value) -> bool {
    let role = row["role"].as_str().unwrap_or("").to_ascii_lowercase();
    row["secure"] == true || role.contains("secure") || role.contains("password")
}

fn visible(row: &Value) -> bool {
    row["covered"] != true && row["offscreen"] != true
}

fn matches_label(row: &Value, label: &str) -> bool {
    visible(row) && (row["id"] == label || (row["label"] == label && !secure(row)))
}

fn exact_ref(elements: &[Value], label: &str) -> Result<String> {
    ensure!(!label.trim().is_empty(), "empty x86Sim label");
    let row = elements
        .iter()
        .find(|row| row["enabled"] != false && matches_label(row, label))
        .context("no visible x86Sim element with that exact label or id")?;
    let reference = row["ref"]
        .as_str()
        .context("missing x86Sim element reference")?;
    ensure!(
        !reference.is_empty() && reference.len() <= 128 && !reference.contains(char::is_control),
        "invalid x86Sim reference"
    );
    Ok(format!("@{reference}"))
}

fn element(row: &Value) -> Option<Value> {
    if !visible(row) {
        return None;
    }
    let get = |key: &str| row[key].as_str().unwrap_or("");
    let mut out = snapshot::element(
        get("role"),
        get("id"),
        get("label"),
        get("value"),
        row["enabled"] != false && row["ref"].is_string(),
        secure(row),
    )?;
    for state in ["focused", "selected"] {
        if row[state] == true {
            out[state] = json!(true);
        }
    }
    let frame = &row["frame"];
    let center = |axis: usize| {
        row["hit"][axis]
            .as_f64()
            .or_else(|| Some(frame[axis].as_f64()? + frame[axis + 2].as_f64()? / 2.0))
    };
    if let (Some(x), Some(y)) = (center(0), center(1)) {
        if (0.0..=65535.0).contains(&x) && (0.0..=65535.0).contains(&y) {
            out["x"] = json!(x.round() as u16);
            out["y"] = json!(y.round() as u16);
        }
    }
    // The frame uses the same pixels as the center and the hit point.
    let edge = |i: usize| frame[i].as_f64();
    if let (Some(x), Some(y), Some(w), Some(h)) = (edge(0), edge(1), edge(2), edge(3)) {
        if let Some(bounds) = snapshot::pixel_bounds(x, y, w, h, 1.) {
            out["bounds"] = json!(bounds);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_elements_and_frames_for_another_phone() -> Result<()> {
        assert!(Screen::parse(json!({"phone":"QA"}), "QA").is_err());
        assert!(Screen::parse(json!({"phone":"Other","elements":[]}), "QA").is_err());
        let data = json!({"phone":"QA","elements":[{"label":"Ω"}],"truncated":true});
        let screen = Screen::parse(data, "QA")?;
        assert_eq!(screen.elements[0]["label"], "Ω");
        assert!(screen.truncated);
        Ok(())
    }

    #[test]
    fn use_exact_visible_refs_and_keep_password_values_out_of_snapshots() -> Result<()> {
        let screen = json!({"elements":[
            {"role":"button","label":"Save","ref":"e1","covered":true},
            {"role":"button","label":"Save","ref":"e2","offscreen":true},
            {"role":"button","label":"Save","ref":"e3","enabled":false},
            {"role":"button","label":"Save","id":"confirm","ref":"e4","frame":[10,20,20,40],"selected":true},
            {"role":"securefield","label":"secret","value":"secret","id":"password","ref":"e5","hit":[11,22]}
        ]});
        let rows = screen["elements"].as_array().unwrap();
        assert!(!matches_label(&rows[0], "Save"));
        assert!(!matches_label(&rows[1], "Save"));
        assert!(matches_label(&rows[2], "Save")); // visible but disabled
        assert!(!matches_label(&rows[3], "Sav"));
        assert!(!matches_label(&rows[3], "save"));
        assert!(matches_label(&rows[3], "confirm"));
        assert!(!matches_label(&rows[4], "secret"));
        assert!(matches_label(&rows[4], "password"));
        assert!(!matches_label(&json!({"value":"Save"}), "Save"));
        assert_eq!(exact_ref(rows, "Save")?, "@e4");
        assert_eq!(exact_ref(rows, "confirm")?, "@e4");
        assert!(exact_ref(rows, "Sav").is_err());
        assert!(exact_ref(rows, "secret").is_err());
        assert!(element(&screen["elements"][1]).is_none());
        let button = element(&screen["elements"][3]).unwrap();
        assert_eq!(button["x"], 20);
        assert_eq!(button["y"], 40);
        assert_eq!(button["bounds"], json!([10, 20, 20, 40]));
        assert_eq!(button["selected"], true);
        let field = element(&screen["elements"][4]).unwrap();
        assert!(!field.to_string().contains("secret"));
        assert_eq!(field["x"], 11);
        assert!(
            field.get("bounds").is_none(),
            "a hit point is not a rectangle"
        );
        Ok(())
    }

    #[test]
    fn requires_a_real_png_image_part() -> Result<()> {
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut response = json!({"content":[{"type":"text","text":"caption"},
            {"type":"image","mimeType":"image/png","data":data}]});
        assert_eq!(png_image(&response)?, STANDARD.decode(data)?);
        response["content"][1]["mimeType"] = json!("image/jpeg");
        assert!(png_image(&response).is_err());
        response["content"][1]["mimeType"] = json!("image/png");
        response["content"][1]["data"] =
            json!(STANDARD.encode(b"\x89PNG\r\n\x1a\nIEND\xaeB\x60\x82"));
        assert!(png_image(&response).is_err());
        Ok(())
    }
}
