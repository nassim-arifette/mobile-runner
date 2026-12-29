//! Read and validate a frame once before matching or exposing any UI data.
use super::{X86Sim, RPC_TIMEOUT};
use crate::{
    capture::Frame,
    local_rpc::Unanswered,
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

/// Keep only sanitized snapshot rows for the final page of a matrix. Device
/// references and secure fields must not survive the wait that observed them.
pub(crate) struct WaitScreen {
    rows: Vec<Value>,
    truncated: bool,
}

impl WaitScreen {
    pub(crate) fn snapshot(self, options: &Snapshot) -> Result<Value> {
        options.validate()?;
        Ok(options.page("x86sim", self.rows.into_iter(), self.truncated))
    }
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

    fn matched(mut self, label: &str) -> Option<WaitScreen> {
        if !self.elements.iter().any(|row| matches_label(row, label)) {
            return None;
        }
        // Release each raw AX record as we project it. A large screen never
        // needs a second complete tree alongside the sanitized result.
        self.elements.retain_mut(|row| {
            let Some(clean) = element(row) else {
                return false;
            };
            *row = clean;
            true
        });
        Some(WaitScreen {
            rows: self.elements,
            truncated: self.truncated,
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
        ensure!(!label.trim().is_empty(), "empty x86Sim label");
        if self.client.features.exact_tap && self.ios_input() {
            // Resolve and tap on one native tree. Never replay a lost reply.
            let hold_ms = if self.client.features.wave2 { 35 } else { 40 };
            self.action("tap", json!({"exact_label":label, "hold_ms":hold_ms}))?;
            if self.client.features.wave2 {
                // The async HID launcher can acknowledge before finger-up.
                self.tap_release = Some(Instant::now() + Duration::from_millis(hold_ms));
            }
            return Ok(());
        }
        // A text target can match a substring or OCR fallback upstream. Resolve
        // an exact label or identifier from this frame and send only its ref.
        let screen = self.screen()?;
        let target = exact_ref(&screen.elements, label)?;
        self.action("tap", json!({"target":target}))
    }

    pub(crate) fn wait_for(
        &mut self,
        label: &str,
        timeout: Duration,
        poll_ms: Option<u32>,
    ) -> Result<WaitScreen> {
        ensure!(!label.trim().is_empty(), "empty x86Sim label");
        // Wave 2 can poll in the launcher, avoiding repeated WSL round trips.
        // Verify its final frame with the same exact, visible match rule.
        if self.client.features.wave2 && self.ios_input() && !timeout.is_zero() {
            let mut remaining = timeout;
            if let Some(release) = self
                .tap_release
                .filter(|_| poll_ms.is_none() && timeout >= Duration::from_secs(1))
            {
                // Native wait performs a separate exact search before taking
                // the full AX snapshot. A completed tap often needs only the
                // latter. Poll natively if the fresh screen is still changing.
                let start = Instant::now();
                if release > start {
                    thread::sleep(release - start);
                }
                if let Some(frame) = self.screen()?.matched(label) {
                    return Ok(frame);
                }
                remaining = timeout.saturating_sub(start.elapsed());
                ensure!(!remaining.is_zero(), "timed out waiting for {label:?}");
            }
            let mut args = json!({
                "target":label, "exact":true, "json":true,
                "timeout":remaining.as_secs_f64().max(0.1)
            });
            if let Some(ms) = poll_ms {
                args["poll_ms"] = json!(ms.clamp(10, 1000));
            }
            let mut reply = self.call("wait_for", args, remaining + RPC_TIMEOUT)?;
            return Screen::parse(reply["structuredContent"].take(), &self.phone)?
                .matched(label)
                .context("x86Sim wait did not return an exact visible match");
        }
        // x86Sim's wait_for accepts substrings (e.g. "Saved" in "Not Saved")
        // and returns only prose. Check the original, uncropped records.
        let deadline = Instant::now() + timeout;
        let mut interval = PollInterval::new(poll_ms);
        loop {
            if let Some(screen) = self.screen()?.matched(label) {
                return Ok(screen);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "timed out waiting for {label:?}");
            thread::sleep(remaining.min(interval.next_delay()));
            ensure!(Instant::now() < deadline, "timed out waiting for {label:?}");
        }
    }

    /// Studio reads these on its own, so a host too busy to answer in time
    /// costs one picture and not the session.
    pub fn preview_capture(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Frame> {
        self.unattended(|phone| phone.preview(max_width, previous))
    }

    fn preview(&mut self, max_width: Option<u32>, previous: Option<&str>) -> Result<Frame> {
        if let Some(support) = self.client.preview_support() {
            let mut args = json!({"format":"png","settle":false});
            if let Some(width) = max_width.filter(|_| support.max_width) {
                args["max_width"] = json!(width);
            }
            let seq = previous
                .filter(|_| support.if_none_match)
                .and_then(|tag| preview_sequence(tag, max_width));
            if let Some(seq) = seq {
                args["if_none_match"] = json!(seq);
            }
            // A plain screenshot also works with launchers missing the preview
            // extension. Only a read may fall back to a second request.
            match self
                .call("screenshot", args, RPC_TIMEOUT)
                .and_then(|reply| preview_frame(reply, max_width, seq))
            {
                Err(error) if !error.is::<Unanswered>() => {}
                result => return result,
            }
        }
        Ok(Frame::Png(self.screenshot()?))
    }

    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        // Default scale is one pixel per point, as used by tap, swipe and snapshot.
        let reply = self.call("screenshot", json!({"format":"png"}), RPC_TIMEOUT)?;
        png_image(reply)
    }
}

// A resize needs new pixels even when the frame sequence has not advanced.
fn preview_sequence(tag: &str, max_width: Option<u32>) -> Option<u64> {
    let (seq, width) = tag.strip_prefix("x86-")?.split_once('-')?;
    if width.parse::<u32>().ok()? != max_width.unwrap_or(0) {
        return None;
    }
    seq.parse().ok()
}

fn preview_frame(reply: Value, max_width: Option<u32>, previous: Option<u64>) -> Result<Frame> {
    let data = &reply["structuredContent"];
    let seq = data["seq"].as_u64();
    if data["unchanged"] == true {
        ensure!(
            previous.is_some() && (seq.is_none() || seq == previous),
            "x86Sim returned an unexpected unchanged frame"
        );
        return Ok(Frame::Unchanged);
    }
    let dimension = |field: &str| u32::try_from(data[field].as_u64()?).ok().filter(|n| *n > 0);
    let native = dimension("native_width").zip(dimension("native_height"));
    let png = png_image(reply)?;
    let Some(seq) = seq else {
        return Ok(Frame::Png(png));
    };
    let tag = format!("x86-{seq}-{}", max_width.unwrap_or(0));
    Ok(Frame::PreviewReady { tag, png, native })
}

// Decoding a large screenshot into another Vec would keep the entire base64
// string alive alongside the PNG. The output always fits in the consumed
// prefix. Decode whole quartets with fixed scratch space and reuse the string.
fn decode_image(data: String) -> Result<Vec<u8>> {
    const BLOCK: usize = 8192;
    ensure!(
        data.len() <= MAX_IMAGE.div_ceil(3) * 4,
        "x86Sim PNG exceeds 16 MiB"
    );
    let mut bytes = data.into_bytes();
    let mut scratch = [0; BLOCK / 4 * 3];
    let mut written = 0;
    for start in (0..bytes.len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(bytes.len());
        let n = STANDARD.decode_slice(&bytes[start..end], &mut scratch)?;
        // Only the final quartet may contain padding.
        ensure!(
            end == bytes.len() || n == scratch.len(),
            "invalid base64 padding"
        );
        bytes[written..written + n].copy_from_slice(&scratch[..n]);
        written += n;
    }
    bytes.truncate(written);
    bytes.shrink_to_fit();
    Ok(bytes)
}

fn png_image(mut reply: Value) -> Result<Vec<u8>> {
    let part = reply
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|parts| {
            parts
                .iter_mut()
                .find(|p| p["type"] == "image" && p["mimeType"] == "image/png")
        })
        .and_then(|p| p.get_mut("data"));
    let Some(Value::String(data)) = part.map(Value::take) else {
        anyhow::bail!("missing x86Sim PNG image")
    };
    drop(reply);
    let bytes = decode_image(data)?;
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
    if row["enabled"] == false {
        out["disabled"] = json!(true);
    }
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
    fn preview_condition_requires_the_same_render_width_and_known_sequence() -> Result<()> {
        assert_eq!(preview_sequence("x86-77-256", Some(256)), Some(77));
        assert_eq!(preview_sequence("x86-77-0", None), Some(77));
        for tag in [
            "x86-77-512",
            "x86-77-0",
            "x86-77",
            "x86-77-256-0",
            "png-77-256",
        ] {
            assert_eq!(preview_sequence(tag, Some(256)), None);
        }
        let reply = json!({"structuredContent":{"unchanged":true,"seq":77}});
        assert!(matches!(
            preview_frame(reply.clone(), Some(256), Some(77))?,
            Frame::Unchanged
        ));
        assert!(preview_frame(reply.clone(), Some(256), None).is_err());
        assert!(preview_frame(reply, Some(256), Some(76)).is_err());
        Ok(())
    }

    #[test]
    fn waited_frame_must_contain_exact_visible_match_and_drops_raw_references() -> Result<()> {
        let data = json!({"phone":"QA","truncated":true,"elements":[
            {"label":"Not Saved","ref":"a"},
            {"label":"Saved","ref":"b","covered":true},
            {"id":"field","role":"securefield","value":"private","label":"private","ref":"c"},
            {"label":"Saved ✓ 東京","ref":"d","role":"button","enabled":false}
        ]});
        for label in ["Saved", "private"] {
            assert!(Screen::parse(data.clone(), "QA")?.matched(label).is_none());
        }
        let page = Screen::parse(data, "QA")?
            .matched("Saved ✓ 東京")
            .unwrap()
            .snapshot(&Snapshot::default())?;
        assert_eq!(page["truncated"], true);
        assert_eq!(page["elements"][2]["disabled"], true);
        assert_eq!(page["elements"][2]["label"], "Saved ✓ 東京");
        assert!(!page.to_string().contains("private"));
        assert!(page["elements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("ref").is_none()));
        Ok(())
    }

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
    fn image_decode_keeps_exact_bytes_and_checks_padding_across_blocks() -> Result<()> {
        for size in [1, 2, 6143, 6144, 6145, 65536, 65537, 65538] {
            let bytes: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
            assert_eq!(decode_image(STANDARD.encode(&bytes))?, bytes);
        }
        let padded = STANDARD.encode(vec![0u8; 6143]);
        assert!(decode_image(padded + "QUJD").is_err());
        assert!(decode_image("AA!A".into()).is_err());
        Ok(())
    }

    #[test]
    fn requires_a_real_png_image_part() -> Result<()> {
        let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut response = json!({"content":[{"type":"text","text":"caption"},
            {"type":"image","mimeType":"image/png","data":data}]});
        assert_eq!(png_image(response.clone())?, STANDARD.decode(data)?);
        response["structuredContent"] = json!({"seq":23,"native_width":402,"native_height":874});
        let frame = preview_frame(response.clone(), Some(256), None)?;
        let Frame::PreviewReady { tag, native, png } = frame else {
            panic!("expected a tagged preview")
        };
        assert_eq!(tag, "x86-23-256");
        assert_eq!(native, Some((402, 874)));
        assert_eq!(png, STANDARD.decode(data)?);
        response["content"][1]["mimeType"] = json!("image/jpeg");
        assert!(png_image(response.clone()).is_err());
        response["content"][1]["mimeType"] = json!("image/png");
        response["content"][1]["data"] =
            json!(STANDARD.encode(b"\x89PNG\r\n\x1a\nIEND\xaeB\x60\x82"));
        assert!(png_image(response).is_err());
        Ok(())
    }
}
