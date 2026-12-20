//! Static command allowlist shared by discovery and execution. Only console
//! commands can accept free-form text.

use super::input::{
    choice, integer, number, numbers, resettable, toggle, Input,
    Input::{Acceleration, Empty, Gps, Resolution, Sms},
    PACKAGE, PHONE, SNAPSHOT,
};
use super::Arguments;
use anyhow::Result;
use serde_json::{json, Value};
use Transport::{Console, Shell};

enum Transport {
    Shell(&'static str),
    Console(&'static str),
}

// Derive the console spelling and numeric schema from the same literals.
macro_rules! numbers {
    ($key:literal, $first:literal $(, $next:literal)+) => {
        numbers(
            $key,
            concat!(stringify!($first) $(, "|", stringify!($next))+),
            &[$first as f64 $(, $next as f64)+],
        )
    };
}

pub(super) struct Control {
    pub(super) name: &'static str,
    section: &'static str,
    title: &'static str,
    input: Input,
    transport: Transport,
}

macro_rules! controls {
    ($( $section:literal => [$($name:literal, $title:literal, $input:expr, $transport:expr;)*] )*) => {
        pub(super) const CONTROLS: &[Control] = &[$($({
            let input = $input;
            let transport = $transport;
            assert!(!matches!((&input, &transport), (Sms, Shell(_))));
            Control { name: $name, section: $section, title: $title, input, transport }
        },)*)*];
    }
}

controls! {
    "Hardware" => [
        "key", "Hardware key", choice("key", "DPAD_UP|DPAD_DOWN|DPAD_LEFT|DPAD_RIGHT|DPAD_CENTER|BACK|HOME|APP_SWITCH|MENU|POWER|VOLUME_UP|VOLUME_DOWN|VOLUME_MUTE|MEDIA_PLAY_PAUSE|MEDIA_NEXT|MEDIA_PREVIOUS|TV|TV_INPUT|CHANNEL_UP|CHANNEL_DOWN|STEM_PRIMARY|STEM_1|STEM_2|STEM_3|NAVIGATE_PREVIOUS|NAVIGATE_NEXT|ENTER|DEL|TAB|ESCAPE|SPACE|PAGE_UP|PAGE_DOWN"), Shell("input keyevent KEYCODE_{}");
        "rotate", "Rotate clockwise", Empty, Console("rotate");
        "rotary", "Rotary input", numbers!("steps", -5, -2, -1, 1, 2, 5), Shell("input rotaryencoder scroll --axis SCROLL,{}");
        "fold", "Fold display", Empty, Console("fold");
        "unfold", "Unfold display", Empty, Console("unfold");
        "posture", "Device states", Empty, Shell("cmd device_state print-states");
        "state", "Set posture", resettable("State ID or reset", "id", 0, 255), Shell("cmd device_state state {}");
    ]
    "Logs" => [
        "crashes", "Recent crashes", Empty, Shell("logcat -b crash -d -t 100");
        "events", "System events", Empty, Shell("logcat -b events -d -t 100");
        "warnings", "Warnings and errors", Empty, Shell("logcat -d -t 100 '*:W'");
    ]
    "Network" => [
        "network", "Link status", Empty, Console("network status");
        "speed", "Link speed", choice("speed", "full|gsm|hscsd|gprs|edge|umts|hsdpa|lte|evdo"), Console("network speed {}");
        "delay", "Latency", choice("delay", "none|gprs|edge|umts"), Console("network delay {}");
        "traffic", "Interface counters", Empty, Shell("cat /proc/net/dev");
        "connections", "Connectivity", Empty, Shell("dumpsys connectivity | head -n 120");
        "cell", "Cellular service", choice("cell", "home|roaming|searching|denied|unregistered"), Console("gsm data {}");
        "signal", "Signal strength", numbers!("level", 0, 1, 2, 3, 4), Console("gsm signal-profile {}");
    ]
    "Accessibility" => [
        "accessibility", "Accessibility services", Empty, Shell("dumpsys accessibility | head -n 160");
        "font", "Font scale", numbers!("scale", 0.85, 1.0, 1.15, 1.3, 1.5, 1.8, 2.0), Shell("settings put system font_scale {}");
        "contrast", "High contrast text", toggle("0|1", false), Shell("settings put secure high_text_contrast_enabled {}");
        "accessibility_settings", "Open accessibility settings", Empty, Shell("am start -a android.settings.ACCESSIBILITY_SETTINGS");
    ]
    "Web Inspector" => [
        "webview", "WebView provider", Empty, Shell("dumpsys webviewupdate");
        "web_targets", "Debuggable WebViews", Empty, Shell("grep devtools_remote /proc/net/unix || true");
    ]
    "Performance" => [
        "cpu", "CPU by process", Empty, Shell("dumpsys cpuinfo | head -n 60");
        "memory", "Memory summary", Empty, Shell("dumpsys meminfo -s | head -n 120");
        "processes", "Process list", Empty, Shell("ps -A | head -n 300");
        "frames", "Frame timings", PACKAGE, Shell("dumpsys gfxinfo {} framestats | head -n 160");
        "app_memory", "App memory", PACKAGE, Shell("dumpsys meminfo {} | head -n 120");
        "thermal", "Thermal service", Empty, Shell("dumpsys thermalservice | head -n 90");
    ]
    "Features" => [
        "features", "System features", Empty, Shell("pm list features");
        "display", "Display size and density", Empty, Shell("wm size; wm density");
        "theme", "Night mode", choice("theme", "yes|no|auto"), Shell("cmd uimode night {}");
        "animations", "Animator duration scale", numbers!("scale", 0, 0.5, 1, 1.5, 2, 5, 10), Shell("settings put global animator_duration_scale {}");
        "settings", "Open system settings", Empty, Shell("am start -a android.settings.SETTINGS");
    ]
    "GPU" => [
        "gpu", "Graphics renderer", Empty, Shell("getprop | grep -E 'ro.hardware.(egl|vulkan)|ro.opengles.version|qemu.gles|hwui.renderer'; dumpsys SurfaceFlinger | grep -iE 'GLES:|Vulkan|RenderEngine' | head -n 20");
        "gpu_profile", "On-screen frame chart", toggle("visual_bars|false", true), Shell("setprop debug.hwui.profile {}");
    ]
    "Simulate" => [
        "battery", "Battery level", integer("Percent (0–100)", "percent", 0, 100), Console("power capacity {}");
        "charger", "Charger", toggle("on|off", true), Console("power ac {}");
        "charging", "Battery status", choice("charging", "charging|discharging|not-charging|full|unknown"), Console("power status {}");
        "battery_info", "Battery details", Empty, Shell("dumpsys battery");
        "gps", "GPS position", Gps, Console("geo fix {}");
        "finger", "Touch fingerprint sensor", integer("Finger ID (1–10)", "id", 1, 10), Console("finger touch {}");
        "finger_remove", "Lift finger", Empty, Console("finger remove");
        "sensors", "Available sensors", Empty, Console("sensor status");
        "acceleration", "Accelerometer", Acceleration, Console("sensor set acceleration {}");
        "proximity", "Proximity sensor", number("Distance in cm", "cm", 0., 1000.), Console("sensor set proximity {}");
        "light", "Light sensor", number("Illuminance in lux", "lux", 0., 1_000_000.), Console("sensor set light {}");
        "call", "Incoming simulated call", PHONE, Console("gsm call {}");
        "hang_up", "End simulated call", PHONE, Console("gsm cancel {}");
        "sms", "Incoming simulated SMS", Sms, Console("sms send {}");
    ]
    "Limits" => [
        "storage", "Free storage", Empty, Shell("df -h /data /sdcard");
        "cores", "Online CPUs and RAM", Empty, Shell("cat /sys/devices/system/cpu/online; head -n 6 /proc/meminfo");
        "resolution", "Override display size", Resolution, Shell("wm size {}");
        "density", "Override density", resettable("DPI or reset", "dpi", 72, 960), Shell("wm density {}");
    ]
    "Advanced" => [
        "apps", "User-installed apps", Empty, Shell("pm list packages -3");
        "packages", "All packages", Empty, Shell("pm list packages");
        "app_info", "App details", PACKAGE, Shell("dumpsys package {} | head -n 120");
        "force_stop", "Stop an app", PACKAGE, Shell("am force-stop {}");
        "snapshots", "List snapshots", Empty, Console("avd snapshot list");
        "save_snapshot", "Save snapshot", SNAPSHOT, Console("avd snapshot save {}");
        "load_snapshot", "Restore snapshot", SNAPSHOT, Console("avd snapshot load {}");
        "console", "Native console commands", Empty, Console("help");
    ]
    "Pair" => [
        "bluetooth", "Bluetooth status", Empty, Shell("dumpsys bluetooth_manager | head -n 40");
        "pair", "Open Bluetooth settings", Empty, Shell("am start -a android.settings.BLUETOOTH_SETTINGS");
        "companion", "Companion associations", Empty, Shell("dumpsys companiondevice | head -n 80");
    ]
    "Sound and stream" => [
        "audio", "Audio outputs", Empty, Shell("dumpsys audio | head -n 80");
        "sound_settings", "Open sound settings", Empty, Shell("am start -a android.settings.SOUND_SETTINGS");
    ]
    "Keyboard and mouse" => [
        "ime", "Installed input methods", Empty, Shell("ime list -s");
        "keyboard", "Show software keyboard with hardware keyboard", toggle("1|0", true), Shell("settings put secure show_ime_with_hard_keyboard {}");
        "touches", "Show touches", toggle("1|0", true), Shell("settings put system show_touches {}");
        "pointer", "Show pointer location", toggle("1|0", true), Shell("settings put system pointer_location {}");
        "input_devices", "Input devices", Empty, Shell("dumpsys input | head -n 100");
    ]
}

impl Control {
    pub(super) fn emulator(&self) -> bool {
        matches!(self.transport, Console(_))
    }

    fn template(&self) -> &'static str {
        match self.transport {
            Shell(s) | Console(s) => s,
        }
    }

    pub(super) fn typed(&self, args: &Arguments) -> Result<String> {
        Ok(self
            .template()
            .replace("{}", &self.input.typed(self.name, args)?))
    }

    pub(super) fn render(&self, value: &str) -> Result<String> {
        Ok(self.template().replace("{}", &self.input.legacy(value)?))
    }

    pub(super) fn describe(&self) -> Value {
        json!({
            "action":self.name, "title":self.title, "section":self.section,
            "input":self.input.hint(), "emulator":self.emulator(), "inputSchema":self.input.schema()
        })
    }
}

pub(super) fn available(emulator: bool) -> impl Iterator<Item = &'static Control> {
    CONTROLS.iter().filter(move |c| emulator || !c.emulator())
}

#[cfg(test)]
#[test]
fn command_templates_match_their_inputs() {
    let mut names = std::collections::BTreeSet::new();
    for c in CONTROLS {
        assert!(names.insert(c.name), "duplicate control {}", c.name);
        let slots = c.template().matches("{}").count();
        assert_eq!(slots, usize::from(!c.input.hint().is_empty()), "{}", c.name);
    }
}
