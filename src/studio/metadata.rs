//! Call metadata shared by admission, activity events and matrix progress.
//! A summary must never contain typed text, credentials, or full file paths.

use super::{ERROR_MAX, STUDIO, SUMMARY_MAX};
use crate::actions::Reply;
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

#[cfg(test)]
mod tests;

/// Polling and discovery tools. They are never recorded as events, but an
/// agent that calls them still counts as seen.
pub(super) const QUIET: [&str; 7] = [
    "android_stats",
    "sessions",
    "devices",
    "device_catalog",
    "list_x86sim",
    "check_x86sim",
    "check_vphone",
];
/// Tools that only read a device and return within seconds. Agents may call
/// them on a target under manual control. Every other tool on a held target
/// is refused. That includes wait_for and wait_ready: they hold the device
/// for up to minutes, which would stall the person's taps and the preview.
const READ_ONLY: [&str; 6] = [
    "screenshot",
    "snapshot",
    "source",
    "logcat",
    "device_logs",
    "vphone_apps",
];
/// Keys that `press_key` accepts. Other values are not shown.
const KEYS: [&str; 9] = [
    "home",
    "back",
    "recents",
    "power",
    "lock",
    "volume_up",
    "volume_down",
    "enter",
    "backspace",
];

/// Reads `X-Mobile-Actor`. Keeps ASCII letters, digits, spaces and `._:-`,
/// redacts that, then keeps at most 48 characters. A value that is empty
/// after that, or that claims to be Studio itself, reads as `agent`.
pub(super) fn actor_header(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | ':' | '-'))
        .collect();
    let actor: String = redact(&kept).chars().take(48).collect();
    let actor = actor.trim();
    if actor.is_empty() || actor.eq_ignore_ascii_case(STUDIO) {
        "agent".into()
    } else {
        actor.to_owned()
    }
}

/// Text for the feed, `/matrix-status` and `/host`: a URL keeps its scheme,
/// host and path but loses its user name, password, query and fragment, and
/// every run of 32 or more hex digits, such as the session token, becomes
/// `[redacted]`. Callers apply it before clipping, so a clipped secret never
/// shows a part of itself.
pub(crate) fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(word_end);
        out.push_str(&redact_hex(&strip_url(word)));
        let space_end = tail
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(tail.len());
        out.push_str(&tail[..space_end]);
        rest = &tail[space_end..];
    }
    out
}

/// Replaces each run of 32 or more ASCII hex digits with `[redacted]`.
fn redact_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0;
    for (i, c) in text.char_indices() {
        if c.is_ascii_hexdigit() {
            run += 1;
            continue;
        }
        flush_hex(&mut out, &text[i - run..i]);
        run = 0;
        out.push(c);
    }
    flush_hex(&mut out, &text[text.len() - run..]);
    out
}

fn flush_hex(out: &mut String, run: &str) {
    out.push_str(if run.len() >= 32 { "[redacted]" } else { run });
}

/// `text` with every occurrence of `secret` (lowercase ASCII), in any letter
/// case, replaced by `[redacted]`. An empty secret changes nothing.
pub(super) fn mask_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    // ASCII lowercasing keeps every byte offset, and `secret` is ASCII, so
    // each match starts and ends on a character boundary of `text`.
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (at, _) in lower.match_indices(secret) {
        out.push_str(&text[last..at]);
        out.push_str("[redacted]");
        last = at + secret.len();
    }
    out.push_str(&text[last..]);
    out
}

/// One word without the credentials of the URL in it, if any: the user
/// name and password, the query and the fragment are dropped. Quotes and
/// brackets around the URL stay.
fn strip_url(word: &str) -> std::borrow::Cow<'_, str> {
    let Some(at) = word.find("://") else {
        return word.into();
    };
    let tail_len = word.len()
        - word
            .trim_end_matches(['"', '\'', '`', ')', ']', '}', '>', ',', '.', ';'])
            .len();
    let (url, tail) = word.split_at(word.len() - tail_len);
    let at = at.min(url.len());
    let (scheme, rest) = url.split_at(at);
    let rest = rest.get(3..).unwrap_or_default();
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.rsplit('@').next().unwrap_or_default();
    format!("{scheme}://{host}{path}{tail}").into()
}

/// The file name to show for a path or URL argument. A URL loses its scheme,
/// host, credentials, query and fragment first. `None` when no name is left.
fn shown_file(path: &str) -> Option<String> {
    let path = match path.find("://") {
        Some(at) => {
            let rest = &path[at + 3..];
            let rest = rest.split(['?', '#']).next().unwrap_or_default();
            rest.find('/').map_or("", |slash| &rest[slash..])
        }
        None => path,
    };
    let name = redact(basename(path));
    (!name.trim().is_empty()).then_some(name)
}

/// Replaces control characters with spaces and keeps at most `max`
/// characters. A shortened text ends with `…`.
pub(super) fn clip(text: &str, max: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// The last segment of a path, split on `/` and `\`.
fn basename(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_absolute(path: &str) -> bool {
    match path.as_bytes() {
        [b'/', _, ..] | [b'\\', b'\\', ..] => true,
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

/// Native screen coordinates of a tap or swipe, when the call has them.
#[derive(Serialize, Clone, Copy, Default)]
pub(super) struct Coords {
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    x2: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y2: Option<u16>,
}

/// What the feed and the manual-control check need to know about one call.
/// Holds no typed text, and file names rather than paths.
pub(super) struct Info {
    pub(super) tool: String,
    /// The targets as the call names them, for the manual-control check.
    pub(super) targets: Vec<String>,
    /// The targets as the feed, `running` and `/host` show them, see
    /// `shown_target`. `Desk::admit` masks the session token in them.
    pub(super) shown: Vec<String>,
    pub(super) summary: String,
    pub(super) coords: Coords,
    pub(super) quiet: bool,
    pub(super) read_only: bool,
    /// Path arguments, which errors show as file names.
    paths: Vec<String>,
    /// The devices an attach call asks for, see `fleet::requested_devices`.
    pub(super) devices: Vec<String>,
}

impl Info {
    pub(super) fn new(name: &str, args: &Value) -> Self {
        let tool: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        let tool = if tool.is_empty() {
            "unknown".into()
        } else {
            tool
        };
        let targets = crate::fleet::call_targets(&tool, args);
        let paths = ["path", "source", "app", "endpoint"]
            .iter()
            .filter_map(|key| args[*key].as_str())
            .chain(args["ios"]["path"].as_str())
            .filter(|path| !path.is_empty() && path.len() <= 4096)
            .map(str::to_owned)
            .collect();
        let (summary, coords) = describe(&tool, args);
        Self {
            quiet: QUIET.contains(&tool.as_str()),
            read_only: READ_ONLY.contains(&tool.as_str()),
            shown: targets.iter().map(|t| shown_target(t)).collect(),
            targets: targets.iter().map(|t| clip(t, 80)).collect(),
            summary: clip(&redact(&summary), SUMMARY_MAX),
            coords,
            paths,
            devices: crate::fleet::requested_devices(&tool, args),
            tool,
        }
    }

    /// An app file sent to `/upload`, which installs it on `target`.
    pub(super) fn upload(target: &str, ext: &str) -> Self {
        Self {
            tool: "install".into(),
            shown: vec![shown_target(target)],
            targets: vec![clip(target, 80)],
            summary: format!("Install an uploaded .{ext} file"),
            coords: Coords::default(),
            quiet: false,
            read_only: false,
            paths: vec![],
            devices: vec![],
        }
    }
}

/// A target name as the feed, `running` and `/host` show it. A name the fleet
/// accepts is shown as the call gave it, so the page matches it to its card,
/// and only the session token is masked in it later (`Desk::admit`). Any
/// other name, too long or with control characters, names no session: it is
/// redacted like a summary, then clipped, so a clipped secret never shows a
/// part of itself.
fn shown_target(target: &str) -> String {
    if crate::fleet::valid_target(target) {
        target.to_owned()
    } else {
        clip(&redact(target), 80)
    }
}

fn coord(value: &Value) -> Option<u16> {
    value.as_u64().and_then(|n| u16::try_from(n).ok())
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// The label of a `run_matrix` step in live progress, worded as in the
/// activity feed: `Tap "Count 0"`, `Type 7 characters`, never typed text.
pub(crate) fn step_label(tool: &str, args: &Value) -> String {
    clip(&redact(&describe(tool, args).0), SUMMARY_MAX)
}

/// A short, redacted description of a call: never typed text, never a path,
/// never URL credentials or the session token (see `redact`).
fn describe(tool: &str, args: &Value) -> (String, Coords) {
    let text = |key: &str| args[key].as_str().map(|v| clip(&redact(v), 60));
    let quoted = |key: &str| text(key).map(|v| format!("\"{v}\""));
    let file = |key: &str| {
        args[key]
            .as_str()
            .and_then(shown_file)
            .map(|f| clip(&f, 60))
    };
    let point = |x: &str, y: &str| Some((coord(&args[x])?, coord(&args[y])?));
    let mut coords = Coords::default();
    let summary = match tool {
        "tap" => match point("x", "y") {
            Some((x, y)) => {
                (coords.x, coords.y) = (Some(x), Some(y));
                format!("Tap at {x}, {y}")
            }
            None => "Tap".into(),
        },
        "swipe" => match (point("x", "y"), point("to_x", "to_y")) {
            (Some((x, y)), Some((x2, y2))) => {
                coords = Coords {
                    x: Some(x),
                    y: Some(y),
                    x2: Some(x2),
                    y2: Some(y2),
                };
                format!("Swipe from {x}, {y} to {x2}, {y2}")
            }
            _ => "Swipe".into(),
        },
        "scroll_until" => "Scroll to find an element".into(),
        "tap_element" => quoted("label").map_or("Tap an element".into(), |l| format!("Tap {l}")),
        "tap_and_observe" => match (quoted("label"), point("x", "y")) {
            (Some(label), _) => format!("Tap {label} and watch the screen"),
            (None, Some((x, y))) => {
                (coords.x, coords.y) = (Some(x), Some(y));
                format!("Tap at {x}, {y} and watch the screen")
            }
            _ => "Tap and watch the screen".into(),
        },
        "wait_for" => {
            quoted("label").map_or("Wait for an element".into(), |l| format!("Wait for {l}"))
        }
        "type_text" => match args["text"].as_str().map(|t| t.chars().count()) {
            Some(count) => format!("Type {}", plural(count, "character")),
            None => "Type text".into(),
        },
        "press_key" => match args["key"].as_str().filter(|key| KEYS.contains(key)) {
            Some(key) => format!("Press {}", key.replace('_', " ")),
            None => "Press a key".into(),
        },
        "install" => file("path").map_or("Install an app".into(), |f| format!("Install {f}")),
        "reload_app" => file("path").map_or("Reload an app".into(), |f| format!("Reload {f}")),
        "inspect_x86sim" => {
            file("path").map_or("Inspect an iOS build".into(), |f| format!("Inspect {f}"))
        }
        "launch" => text("id").map_or("Launch an app".into(), |id| format!("Launch {id}")),
        "start_android" => {
            text("avd").map_or("Start Android".into(), |avd| format!("Start Android {avd}"))
        }
        "start_ios" => {
            let which = file("path")
                .or_else(|| text("x86sim"))
                .or_else(|| text("isim"))
                .or_else(|| text("device"));
            which.map_or("Start iOS".into(), |w| format!("Start iOS {w}"))
        }
        "boot_vphone" => {
            file("path").map_or("Boot a vphone".into(), |f| format!("Boot vphone {f}"))
        }
        "attach_android" => {
            text("serial").map_or("Attach Android".into(), |s| format!("Attach {s}"))
        }
        "attach_vphone" => "Attach a running vphone".into(),
        "connect_ios" => text("device").map_or("Connect iOS through Appium".into(), |d| {
            format!("Connect {d} through Appium")
        }),
        "start_pair" => "Start Android and iOS".into(),
        "run_matrix" => {
            let count = |key: &str| args[key].as_array().map_or(0, Vec::len);
            let (steps, devices) = (count("steps"), count("targets"));
            if args["farm"]["plan_only"] == true {
                format!("Check group capacity for {}", plural(devices, "device"))
            } else if args["farm"]["keep_running"] == true {
                format!("Start a live group of {}", plural(devices, "device"))
            } else if args["farm"].is_object() {
                format!(
                    "Run {} across {}",
                    plural(steps, "step"),
                    plural(devices, "temporary device")
                )
            } else {
                format!(
                    "Run {} on {}",
                    plural(steps, "step"),
                    plural(devices, "device")
                )
            }
        }
        "create_android_avd" => {
            text("name").map_or("Create an AVD".into(), |n| format!("Create AVD {n}"))
        }
        "delete_android_avd" => {
            text("name").map_or("Delete an AVD".into(), |n| format!("Delete AVD {n}"))
        }
        "clone_vphone" => file("name").map_or("Clone a vphone".into(), |n| {
            format!("Clone a vphone as {n}")
        }),
        "screenshot" => "Take a screenshot".into(),
        "snapshot" => "Read the screen".into(),
        "source" => "Read the UI hierarchy".into(),
        "logcat" | "device_logs" => "Read device logs".into(),
        "vphone_logs" => "Read app logs".into(),
        "vphone_top" => "Sample CPU usage".into(),
        "vphone_apps" => "List installed apps".into(),
        "vphone_unlock" => "Unlock the screen".into(),
        "vphone_trim_services" => "Trim background services".into(),
        "wait_ready" => "Wait until ready".into(),
        "pause_device" | "pause_vphone" => "Pause".into(),
        "resume_device" | "resume_vphone" => "Resume".into(),
        "stop" => "Stop the session".into(),
        "sessions" => "List sessions".into(),
        "devices" => "Discover devices".into(),
        "device_catalog" => "Read the device catalog".into(),
        "android_action" => "Use Android controls".into(),
        "android_images" => "Manage Android system images".into(),
        "list_x86sim" => "List x86Sim devices".into(),
        "create_x86sim" => "Create an x86Sim device".into(),
        "x86sim_action" => "Use x86Sim controls".into(),
        "check_x86sim" | "check_vphone" => "Check the host".into(),
        other => format!("Call {other}"),
    };
    (summary, coords)
}

const TYPING_FAILED: &str =
    "Typing failed. Details are hidden because they can contain the typed text.";
/// Bytes of an error message that the feed formats at most. Appium and
/// vphoned errors can quote tens of MiB of diagnostics.
const ERROR_INPUT_MAX: usize = 4096;

/// A `fmt::Write` that keeps the first `ERROR_INPUT_MAX` bytes, then fails,
/// which stops the `Display` that writes to it.
struct Bounded(String);

impl std::fmt::Write for Bounded {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = ERROR_INPUT_MAX - self.0.len();
        if s.len() <= room {
            self.0.push_str(s);
            return Ok(());
        }
        let mut cut = room;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        self.0.push_str(&s[..cut]);
        Err(std::fmt::Error)
    }
}

/// The start of `{error:#}`, at most `ERROR_INPUT_MAX` bytes. Never formats
/// more than that.
fn error_start(error: &anyhow::Error) -> String {
    let mut out = Bounded(String::new());
    let _ = std::fmt::write(&mut out, format_args!("{error:#}"));
    out.0
}

/// An error for the feed. Never typed text, file names instead of paths, no
/// URLs or token-like strings, one line of at most 200 characters.
fn scrub(info: &Info, message: &str) -> String {
    if info.tool == "type_text" {
        return TYPING_FAILED.into();
    }
    let mut message = message.to_owned();
    for path in &info.paths {
        let name = shown_file(path).unwrap_or_else(|| "[url]".into());
        if name != *path {
            message = message.replace(path.as_str(), &name);
        }
    }
    let mut out = String::new();
    for word in message.split_whitespace() {
        // Enough to clip, without formatting the rest.
        if out.chars().count() > ERROR_MAX {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&scrub_word(word));
    }
    clip(&out, ERROR_MAX)
}

fn scrub_word(word: &str) -> String {
    let core = word.trim_start_matches(['"', '\'', '`', '(', '[', '{', '<']);
    let lead = &word[..word.len() - core.len()];
    let trimmed = core.trim_end_matches(['"', '\'', '`', ')', ']', '}', '>', ',', '.', ';', ':']);
    let tail = &core[trimmed.len()..];
    let hex = trimmed
        .split(|c: char| !c.is_ascii_hexdigit())
        .any(|run| run.len() >= 32);
    let core = if trimmed.contains("://") {
        "[url]"
    } else if hex {
        "[redacted]"
    } else if is_absolute(trimmed) {
        basename(trimmed)
    } else {
        trimmed
    };
    format!("{lead}{core}{tail}")
}

/// Whether a finished call succeeded, and its error for the feed. A matrix
/// or pair reply with `"ok": false` counts as a failure, without copying the
/// per-device errors.
pub(super) fn outcome(info: &Info, result: &Result<Reply>) -> (bool, Option<String>) {
    match result {
        // Never formatted: the error can quote the typed text.
        Err(_) if info.tool == "type_text" => (false, Some(TYPING_FAILED.into())),
        Err(e) => (false, Some(scrub(info, &error_start(e)))),
        Ok(Reply::Text(text)) if matches!(info.tool.as_str(), "run_matrix" | "start_pair") => {
            let Ok(reply) = serde_json::from_str::<Value>(text) else {
                return (true, None);
            };
            if reply["ok"] != false {
                return (true, None);
            }
            let rows = reply["results"].as_array().map_or(&[][..], Vec::as_slice);
            let failed = rows.iter().filter(|row| row["ok"] != true).count();
            let what = if info.tool == "run_matrix" {
                "targets failed"
            } else {
                "devices failed to start"
            };
            (false, Some(format!("{failed} of {} {what}", rows.len())))
        }
        Ok(_) => (true, None),
    }
}
