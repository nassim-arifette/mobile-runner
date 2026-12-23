use super::*;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[test]
fn actor_headers_are_short_ascii_names() {
    for (raw, actor) in [
        ("mcp:Claude Code", "mcp:Claude Code"),
        ("run", "run"),
        ("  mcp:<b>x</b>  ", "mcp:bxb"),
        ("mcp:tok\"en;x=1", "mcp:tokenx1"),
        ("", "agent"),
        ("   ", "agent"),
        ("!!!", "agent"),
        ("studio", "agent"),
        ("Studio", "agent"),
    ] {
        assert_eq!(actor_header(raw), actor, "{raw:?}");
    }
    assert_eq!(actor_header(&"z".repeat(100)), "z".repeat(48));
    // A run of 32 or more hex digits may be the session token.
    assert_eq!(actor_header(&"a".repeat(100)), "[redacted]");
    // Redacted before it is shortened, so no part of a token is left,
    // wherever the 48 characters end.
    let token = "0123456789abcdef".repeat(3);
    for before in [16, 20, 40, 47] {
        let raw = format!("mcp:{}{token}", "q".repeat(before));
        let actor = actor_header(&raw);
        assert_eq!(
            actor,
            clip_to(&format!("mcp:{}[redacted]", "q".repeat(before)), 48)
        );
        assert!(!actor.contains("0123"), "{actor}");
    }
    // A long run of redacted text before the token cannot pull a part of
    // it into the 48 characters either.
    let raw = format!("mcp:{}-{token}", "a".repeat(70));
    assert_eq!(actor_header(&raw), "mcp:[redacted]-[redacted]");
}

/// The first `max` characters of `text`.
fn clip_to(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[test]
fn summaries_never_hold_typed_text_or_paths() {
    let label = "L".repeat(70);
    let cases = [
        (
            "tap",
            json!({"target": "pixel-1", "x": 540, "y": 1200}),
            "Tap at 540, 1200",
        ),
        ("tap", json!({"x": -1, "y": 70000}), "Tap"),
        (
            "scroll_until",
            json!({"selector":{"value":"private"}}),
            "Scroll to find an element",
        ),
        (
            "android_action",
            json!({"action":"sms","arguments":{"message":"private"}}),
            "Use Android controls",
        ),
        (
            "x86sim_action",
            json!({"tool":"type_text","arguments":{"text":"private"}}),
            "Use x86Sim controls",
        ),
        (
            "swipe",
            json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}),
            "Swipe from 1, 2 to 3, 4",
        ),
        (
            "tap_element",
            json!({"label": "Increment"}),
            "Tap \"Increment\"",
        ),
        (
            "tap_and_observe",
            json!({"x": 5, "y": 6}),
            "Tap at 5, 6 and watch the screen",
        ),
        (
            "tap_and_observe",
            json!({"label": "OK"}),
            "Tap \"OK\" and watch the screen",
        ),
        (
            "wait_for",
            json!({"label": "Fertig ✓"}),
            "Wait for \"Fertig ✓\"",
        ),
        (
            "type_text",
            json!({"text": "hunter2 🔑"}),
            "Type 9 characters",
        ),
        ("type_text", json!({"text": "x"}), "Type 1 character"),
        ("type_text", json!({"text": 42}), "Type text"),
        ("press_key", json!({"key": "volume_up"}), "Press volume up"),
        ("press_key", json!({"key": "s3cret"}), "Press a key"),
        (
            "install",
            json!({"path": "C:\\Users\\Jane Doe\\builds\\app-debug.apk"}),
            "Install app-debug.apk",
        ),
        (
            "reload_app",
            json!({"path": "/home/jane/out/App.ipa", "id": "org.demo"}),
            "Reload App.ipa",
        ),
        ("launch", json!({"id": "org.demo"}), "Launch org.demo"),
        (
            "start_android",
            json!({"avd": "Pixel_8"}),
            "Start Android Pixel_8",
        ),
        (
            "start_ios",
            json!({"path": "/vms/iPhone 15/"}),
            "Start iOS iPhone 15",
        ),
        (
            "start_ios",
            json!({"x86sim": "Phone A"}),
            "Start iOS Phone A",
        ),
        (
            "attach_vphone",
            json!({"endpoint": "tcp:127.0.0.1:4444"}),
            "Attach a running vphone",
        ),
        (
            "connect_ios",
            json!({"device": "iPhone 16", "app": "/a/b.ipa"}),
            "Connect iPhone 16 through Appium",
        ),
        (
            "run_matrix",
            json!({"targets": ["a", "b"], "steps": [{}, {}, {}]}),
            "Run 3 steps on 2 devices",
        ),
        (
            "run_matrix",
            json!({"targets": ["a"], "steps": [{}]}),
            "Run 1 step on 1 device",
        ),
        ("bogus tool!", json!({}), "Call bogustool"),
        ("", json!({}), "Call unknown"),
    ];
    for (name, args, summary) in cases {
        assert_eq!(Info::new(name, &args).summary, summary, "{name} {args}");
    }
    let long = Info::new("tap_element", &json!({"label": label}));
    assert_eq!(long.summary, format!("Tap \"{}…\"", "L".repeat(59)));
    // Native coordinates for the ghost cursor.
    let tap = serde_json::to_value(Info::new("tap", &json!({"x": 7, "y": 8})).coords).unwrap();
    assert_eq!(tap, json!({"x": 7, "y": 8}));
    let swipe = Info::new("swipe", &json!({"x": 1, "y": 2, "to_x": 3, "to_y": 65535}));
    let swipe = serde_json::to_value(swipe.coords).unwrap();
    assert_eq!(swipe, json!({"x": 1, "y": 2, "x2": 3, "y2": 65535}));
    let label = Info::new("tap_and_observe", &json!({"label": "OK", "x": 1, "y": 2}));
    assert_eq!(serde_json::to_value(label.coords).unwrap(), json!({}));
    // Targets follow the MCP scheduler.
    let targets = |name: &str, args: Value| Info::new(name, &args).targets;
    assert_eq!(targets("tap", json!({})), ["main"]);
    assert_eq!(targets("tap", json!({"target": "pixel-1"})), ["pixel-1"]);
    assert_eq!(targets("start_pair", json!({})), ["android", "ios"]);
    let many: Vec<String> = (0..65).map(|i| format!("t{i}")).collect();
    assert_eq!(targets("run_matrix", json!({"targets": many})).len(), 64);
    assert!(targets("devices", json!({"target": "x"})).is_empty());
    assert!(targets("create_android_avd", json!({})).is_empty());
    assert!(targets("android_images", json!({})).is_empty());
    assert!(targets("create_x86sim", json!({})).is_empty());
    assert_eq!(targets("tap", json!({"target": "a\nb"})), ["a b"]);
    // URL credentials, queries, fragments and the session token never
    // show, wherever they are passed.
    let token = "0123456789abcdef".repeat(3);
    let signed = "https://u:p@cdn.example/b/app.ipa?token=SECRET#frag";
    let studio = format!("http://127.0.0.1:1/#{token}");
    for (name, args, summary) in [
        ("install", json!({"path": signed}), "Install app.ipa"),
        (
            "reload_app",
            json!({"path": signed, "id": "org.demo"}),
            "Reload app.ipa",
        ),
        ("install", json!({"path": studio}), "Install an app"),
        (
            "install",
            json!({"path": "https://cdn.example"}),
            "Install an app",
        ),
        (
            "start_ios",
            json!({"path": "https://cdn.example/vms/iPhone%2015.zip?sig=1"}),
            "Start iOS iPhone%2015.zip",
        ),
        ("launch", json!({"id": token}), "Launch [redacted]"),
        (
            "launch",
            json!({"id": format!("org.demo.{token}x")}),
            "Launch org.demo.[redacted]x",
        ),
        (
            "tap_element",
            json!({"label": "Open https://u:p@x.example/a?sig=1#f now"}),
            "Tap \"Open https://x.example/a now\"",
        ),
        (
            "wait_for",
            json!({"label": format!("\"{studio}\"")}),
            "Wait for \"\"http://127.0.0.1:1/\"\"",
        ),
    ] {
        let info = Info::new(name, &args);
        assert_eq!(info.summary, summary, "{name} {args}");
        for secret in ["SECRET", "u:p", "frag", "sig=", &token[..20]] {
            assert!(
                !info.summary.contains(secret),
                "{secret} in {}",
                info.summary
            );
        }
    }
    let serial = format!("{}{token}", "x".repeat(40));
    let attach = Info::new("attach_android", &json!({ "serial": serial }));
    assert_eq!(
        attach.summary,
        format!("Attach {}[redacted]", "x".repeat(40))
    );
    // A target name the fleet accepts is shown as given, so the page can
    // match it to its card; the desk masks the session token in it (see
    // `target_names_are_shown_as_given_without_the_session_token`).
    let named = Info::new("tap", &json!({"target": format!("t-{token}")}));
    assert_eq!(named.targets, [format!("t-{token}")]);
    assert_eq!(named.shown, [format!("t-{token}")]);
    assert_eq!(actor_header(&format!("mcp:{token}")), "mcp:[redacted]");
    assert_eq!(redact("a  b\tc"), "a  b\tc");
    assert_eq!(redact("(https://x/y?q),"), "(https://x/y),");
    assert_eq!(shown_file("C:\\a\\b#1.apk").as_deref(), Some("b#1.apk"));
    assert_eq!(shown_file("/"), None);
}

#[test]
fn matrix_step_labels_never_hold_typed_text_or_paths() {
    for (tool, args, label) in [
        (
            "tap_element",
            json!({"label": "Count 0"}),
            "Tap \"Count 0\"",
        ),
        (
            "type_text",
            json!({"text": "hunter2 🔑"}),
            "Type 9 characters",
        ),
        (
            "install",
            json!({"path": "C:\\Users\\Jane Doe\\app-debug.apk"}),
            "Install app-debug.apk",
        ),
        ("wait_ready", json!({}), "Wait until ready"),
        (
            "wait_for",
            json!({"label": "Fertig ✓"}),
            "Wait for \"Fertig ✓\"",
        ),
        ("press_key", json!({"key": "back"}), "Press back"),
        ("launch", json!({"id": "org.demo"}), "Launch org.demo"),
        (
            "swipe",
            json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4}),
            "Swipe from 1, 2 to 3, 4",
        ),
    ] {
        assert_eq!(step_label(tool, &args), label, "{tool}");
    }
    let long = step_label("tap_element", &json!({"label": "L".repeat(70)}));
    assert_eq!(long, format!("Tap \"{}…\"", "L".repeat(59)));
    // Matrix progress reaches `/matrix-status` and `sessions` rows, so it
    // is redacted like the feed.
    let token = "abcdef0123456789".repeat(3);
    let signed = "https://u:p@cdn.example/b/app.ipa?token=SECRET#frag";
    for (tool, args, label) in [
        ("install", json!({"path": signed}), "Install app.ipa"),
        (
            "install",
            json!({"path": format!("http://127.0.0.1:1/#{token}")}),
            "Install an app",
        ),
        ("launch", json!({"id": token}), "Launch [redacted]"),
    ] {
        assert_eq!(step_label(tool, &args), label, "{tool}");
    }
    let label = json!({"label": format!("{}{token}", "L".repeat(40))});
    assert_eq!(
        step_label("tap_element", &label),
        format!("Tap \"{}[redacted]\"", "L".repeat(40))
    );
}

/// An error message of `size` bytes, written 1 KiB at a time, that
/// counts the bytes it was allowed to write.
#[derive(Debug)]
struct Huge {
    size: usize,
    written: Arc<AtomicUsize>,
}

impl std::fmt::Display for Huge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let chunk = "x".repeat(1024);
        let mut left = self.size;
        while left > 0 {
            let n = left.min(chunk.len());
            f.write_str(&chunk[..n])?;
            self.written.fetch_add(n, Ordering::Relaxed);
            left -= n;
        }
        Ok(())
    }
}

impl std::error::Error for Huge {}

/// An error that must never be formatted.
#[derive(Debug)]
struct Unformattable;

impl std::fmt::Display for Unformattable {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        panic!("this error must never be formatted")
    }
}

impl std::error::Error for Unformattable {}

#[test]
fn activity_errors_format_only_the_start_of_a_message() {
    let written = Arc::new(AtomicUsize::new(0));
    let huge = Huge {
        size: 1 << 30,
        written: written.clone(),
    };
    let info = Info::new("install", &json!({"target": "pixel-1"}));
    let error = anyhow::Error::new(huge).context("install failed");
    let (ok, message) = outcome(&info, &Err(error));
    let message = message.unwrap();
    assert!(!ok);
    assert!(
        written.load(Ordering::Relaxed) <= ERROR_INPUT_MAX,
        "formatted the whole error"
    );
    assert!(message.starts_with("install failed: xxx"), "{message}");
    assert_eq!(message.chars().count(), ERROR_MAX);
    // A multi-byte character at the cut is never split.
    let mut bounded = Bounded("a".repeat(ERROR_INPUT_MAX - 1));
    assert!(std::fmt::Write::write_str(&mut bounded, "é").is_err());
    assert_eq!(bounded.0.len(), ERROR_INPUT_MAX - 1);
    // A typing error is never formatted at all.
    let typed = Info::new("type_text", &json!({"text": "hunter2"}));
    assert_eq!(
        outcome(&typed, &Err(anyhow::Error::new(Unformattable))),
        (false, Some(TYPING_FAILED.into()))
    );
}

#[test]
fn error_words_hide_directory_components() {
    assert_eq!(scrub_word("(C:/x/y.txt),"), "(y.txt),");
    assert_eq!(scrub_word("\\\\server\\share\\f.log"), "f.log");
    assert_eq!(scrub_word("a/b"), "a/b");
    assert_eq!(scrub_word("/"), "/");
}
