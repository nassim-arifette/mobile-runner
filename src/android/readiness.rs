//! Package installation, application launch and foreground readiness checks.

use super::Android;
use crate::proc::output;
use anyhow::{ensure, Context, Result};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    PackageManager,
    Foreground,
}

fn package_manager_ready(output: &str) -> bool {
    let mut lines = output.lines().map(str::trim);
    lines.next() == Some("1")
        && lines
            .next()
            .is_some_and(|line| line.starts_with("package:/") && line.ends_with(".apk"))
}

// A cold guest can publish its UI while a splash window is still on
// top. Use the actual window identity, independent of launcher and locale.
fn foreground_window<'a>(
    dump: &'a str,
    package: Option<&str>,
    allow_wallpaper: bool,
) -> Option<&'a str> {
    let field = |key: &str| dump.lines().find_map(|line| line.trim().strip_prefix(key));
    let focus = field("mCurrentFocus=")?;
    // Pixel Launcher is transparent. A restored home screen can keep the
    // wallpaper as the top opaque window indefinitely. Require the exact
    // focused window to own the wallpaper, with the screen fully awake.
    let visible_home = allow_wallpaper
        && package.is_none()
        && dump.contains("mScreenOnFully=true")
        && field("mWallpaperTarget=") == Some(focus)
        && field("mObscuringWindow=").is_some_and(|top| top.ends_with(".ImageWallpaper}"));
    if !focus.starts_with("Window{")
        || focus.contains("Splash Screen ")
        || (!visible_home && field("mObscuringWindow=").is_some_and(|top| top != focus))
        || dump.contains("mScreenOnFully=false")
    {
        return None;
    }
    let (owner, _) = focus.split_whitespace().last()?.split_once('/')?;
    package.is_none_or(|p| owner == p).then_some(focus)
}

/// Readiness requires the same visible window on two consecutive polls.
#[derive(Default)]
struct WindowStability(Option<String>);

impl WindowStability {
    fn observe(&mut self, current: Option<&str>) -> bool {
        if current.is_some() && self.0.as_deref() == current {
            return true;
        }
        self.0 = current.map(str::to_owned);
        false
    }
}

fn launcher_component<'a>(package: &str, output: &'a str) -> Option<&'a str> {
    let component = output.lines().last()?.trim();
    let (pkg, activity) = component.split_once('/')?;
    (pkg == package
        && !activity.is_empty()
        && activity
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$')))
    .then_some(component)
}

impl Android {
    pub fn install(&self, path: &Path) -> Result<()> {
        let path = path.canonicalize().context("APK path")?;
        let bytes = output(
            self.cmd().args(["install", "-r"]).arg(path),
            Duration::from_secs(120),
        )?;
        let text = String::from_utf8_lossy(&bytes);
        ensure!(
            text.lines().any(|s| s.trim() == "Success"),
            "install failed: {text}"
        );
        Ok(())
    }

    // Explicit, read-only barrier for resource-constrained paired launches.
    // Keep ordinary start_android and already-warm matrix calls unchanged.
    pub fn wait_ready(&mut self, mode: Readiness, timeout: Duration) -> Result<()> {
        let query = match mode {
            Readiness::PackageManager => "getprop sys.boot_completed && pm path android",
            Readiness::Foreground => {
                "getprop sys.boot_completed && pm path android && dumpsys window displays"
            }
        };
        let until = Instant::now() + timeout;
        let mut window = WindowStability::default();
        let mut waiting_for = "boot completion and package manager";
        loop {
            self.check()?;
            let left = until.saturating_duration_since(Instant::now());
            ensure!(
                !left.is_zero(),
                "Android readiness timed out waiting for {waiting_for}"
            );
            // Discard diagnostics and window titles from transient ADB failures.
            let reply = self.execute(&["shell", query], left.min(Duration::from_secs(5)));
            let text = reply.as_deref().ok().map(String::from_utf8_lossy);
            let current = if let Some(output) = text.as_deref().filter(|s| package_manager_ready(s))
            {
                if matches!(mode, Readiness::PackageManager) {
                    return Ok(());
                }
                waiting_for = "a stable foreground window";
                // This check needs a visible window, not a particular app.
                // A transparent launcher can own its wallpaper on any boot.
                foreground_window(output, None, true)
            } else {
                waiting_for = "boot completion and package manager";
                None
            };
            if window.observe(current) {
                return Ok(());
            }
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(200)),
            );
        }
    }

    // Best effort: OEM dumps may differ and a permission dialog may own
    // focus. Let the caller inspect those screens after the bounded wait.
    pub(super) fn settle_window(&self, package: Option<&str>, until: Instant, restored: bool) {
        let mut window = WindowStability::default();
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let Ok(bytes) = self.execute(
                &["shell", "dumpsys window displays"],
                left.min(Duration::from_secs(4)),
            ) else {
                return;
            };
            let dump = String::from_utf8_lossy(&bytes);
            if !dump.contains("mCurrentFocus=") {
                return;
            }
            let current = foreground_window(&dump, package, restored);
            if window.observe(current) {
                return;
            }
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(200)),
            );
        }
    }

    pub fn launch(&self, package: &str) -> Result<()> {
        ensure!(
            !package.is_empty()
                && package
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_')),
            "invalid Android package name"
        );
        // Resolve the launcher activity without starting a Java monkey process.
        // Fall back for older Android versions and ambiguous launcher intents.
        let launcher = self.text(&[
            "shell",
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            "-p",
            package,
        ]);
        if let Some(component) = launcher
            .as_deref()
            .ok()
            .and_then(|output| launcher_component(package, output))
        {
            // Once a start is sent, its outcome can be ambiguous. Never try
            // another launch through monkey if this command fails.
            return self.start_activity(package, component);
        }
        let text = self.text(&[
            "shell",
            "monkey",
            "-p",
            package,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])?;
        ensure!(text.contains("Events injected: 1"), "launch failed: {text}");
        Ok(())
    }

    fn start_activity(&self, package: &str, component: &str) -> Result<()> {
        let started = String::from_utf8(
            self.execute(
                &[
                    "shell",
                    "am",
                    "start",
                    // A cold app can expose its UI before receiving input.
                    // Wait for the activity launch report before the first tap.
                    "-W",
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.LAUNCHER",
                    "-f",
                    "0x10200000",
                    "-n",
                    &format!("'{component}'"),
                    "2>&1",
                ],
                self.command_timeout(true),
            )
            .context("wait for Android activity launch (am start -W)")?,
        )?;
        ensure!(
            started.contains("Starting: Intent")
                && !started.contains("Error:")
                && !started.contains("Status: timeout"),
            "launch failed: {started}"
        );
        if self.sync_input() {
            self.settle_window(
                Some(package),
                Instant::now() + Duration::from_secs(4),
                false,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_readiness_requires_boot_and_a_real_package_path() {
        assert!(package_manager_ready(
            "1\r\npackage:/system/framework/framework-res.apk\r\n"
        ));
        for reply in [
            "0\npackage:/system/framework/framework-res.apk",
            "1\n",
            "1\nError: package service unavailable",
            "1\npackage:broken.apk",
            "1\npackage:/",
            "1\nunavailable\npackage:/wrong.apk",
        ] {
            assert!(!package_manager_ready(reply), "{reply:?}");
        }
    }

    #[test]
    fn foreground_window_excludes_transitions_and_other_apps() {
        fn ordinary<'a>(dump: &'a str, package: Option<&str>) -> Option<&'a str> {
            foreground_window(dump, package, false)
        }
        let window = "Window{123 u0 org.demo/.Main}";
        let dump = format!(
            "  mCurrentFocus={window}\r\n  mObscuringWindow={window}\n  mScreenOnFully=true"
        );
        assert_eq!(ordinary(&dump, None), Some(window));
        assert_eq!(ordinary(&dump, Some("org.demo")), Some(window));
        assert_eq!(ordinary(&dump, Some("demo")), None);
        assert_eq!(ordinary(&dump.replace("true", "false"), None), None);
        assert_eq!(
            ordinary(&dump.replace("u0 ", "u0 Splash Screen "), None),
            None
        );
        assert_eq!(ordinary(&dump.replacen("123", "124", 1), None), None);
        assert_eq!(
            ordinary(
                &format!("mCurrentFocus={window}\r\nmObscuringWindow=null\r\n"),
                Some("org.demo")
            ),
            None
        );
        assert_eq!(ordinary("mCurrentFocus=null", None), None);
    }

    #[test]
    fn only_a_restored_focused_home_screen_may_show_its_wallpaper() {
        let focus = "Window{123 u0 org.launcher/.Home}";
        let dump = format!("mCurrentFocus={focus}\nmObscuringWindow=Window{{abc u0 com.android.systemui.wallpapers.ImageWallpaper}}\nmWallpaperTarget={focus}\nmScreenOnFully=true");
        assert_eq!(foreground_window(&dump, None, true), Some(focus));
        assert_eq!(foreground_window(&dump, None, false), None);
        assert_eq!(foreground_window(&dump, Some("org.launcher"), true), None);
        for bad in [
            dump.replacen("123", "999", 1),
            dump.replace("true", "false"),
            dump.replace(".ImageWallpaper", ".Overlay"),
            dump.replace("u0 ", "u0 Splash Screen "),
        ] {
            assert_eq!(foreground_window(&bad, None, true), None);
        }
    }

    #[test]
    fn missing_or_changed_window_interrupts_readiness() {
        let mut window = WindowStability::default();
        for sample in [None, Some("A"), None, Some("A"), Some("B")] {
            assert!(!window.observe(sample));
        }
        assert!(window.observe(Some("B")));
    }

    #[test]
    fn launch_only_uses_a_component_of_the_requested_package() {
        assert_eq!(
            launcher_component("org.demo", "header\n org.demo/.Main$Nested \n"),
            Some("org.demo/.Main$Nested")
        );
        for invalid in ["org.other/.Main", "org.demo/", "org.demo/a b", "org.demo/'"] {
            assert_eq!(launcher_component("org.demo", invalid), None);
        }
    }
}
