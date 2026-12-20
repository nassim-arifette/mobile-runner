//! Session-scoped Android controls. The catalog describes exactly the actions
//! offered on this transport. Arbitrary SDK arguments belong to the local CLI.
use super::{is_emulator_serial, Android};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Arguments = BTreeMap<String, Value>;

struct Control {
    name: &'static str,
    section: &'static str,
    title: &'static str,
    input: &'static str,
    command: &'static str,
}
macro_rules! controls {
    ($( $section:literal => [$($name:literal,$title:literal,$input:literal,$cmd:literal;)*] )*) => {
        const CONTROLS: &[Control]=&[$($(Control{name:$name,section:$section,title:$title,input:$input,command:$cmd},)*)*];
    }
}

// A leading @ selects the emulator console. All substitutions are validated
// before entering either protocol. No user-supplied shell fragments.
controls! {
    "Hardware" => [
        "key","Hardware key","DPAD_UP|DPAD_DOWN|DPAD_LEFT|DPAD_RIGHT|DPAD_CENTER|BACK|HOME|APP_SWITCH|MENU|POWER|VOLUME_UP|VOLUME_DOWN|VOLUME_MUTE|MEDIA_PLAY_PAUSE|MEDIA_NEXT|MEDIA_PREVIOUS|TV|TV_INPUT|CHANNEL_UP|CHANNEL_DOWN|STEM_PRIMARY|STEM_1|STEM_2|STEM_3|NAVIGATE_PREVIOUS|NAVIGATE_NEXT|ENTER|DEL|TAB|ESCAPE|SPACE|PAGE_UP|PAGE_DOWN","input keyevent KEYCODE_{}";
        "rotate","Rotate clockwise","","@rotate";
        "rotary","Rotary input","-5|-2|-1|1|2|5","input rotaryencoder scroll --axis SCROLL,{}";
        "fold","Fold display","","@fold";
        "unfold","Unfold display","","@unfold";
        "posture","Device states","","cmd device_state print-states";
        "state","Set posture","State ID or reset","cmd device_state state {}";
    ]
    "Logs" => [
        "crashes","Recent crashes","","logcat -b crash -d -t 100";
        "events","System events","","logcat -b events -d -t 100";
        "warnings","Warnings and errors","","logcat -d -t 100 '*:W'";
    ]
    "Network" => [
        "network","Link status","","@network status";
        "speed","Link speed","full|gsm|hscsd|gprs|edge|umts|hsdpa|lte|evdo","@network speed {}";
        "delay","Latency","none|gprs|edge|umts","@network delay {}";
        "traffic","Interface counters","","cat /proc/net/dev";
        "connections","Connectivity","","dumpsys connectivity | head -n 120";
        "cell","Cellular service","home|roaming|searching|denied|unregistered","@gsm data {}";
        "signal","Signal strength","0|1|2|3|4","@gsm signal-profile {}";
    ]
    "Accessibility" => [
        "accessibility","Accessibility services","","dumpsys accessibility | head -n 160";
        "font","Font scale","0.85|1.0|1.15|1.3|1.5|1.8|2.0","settings put system font_scale {}";
        "contrast","High contrast text","0|1","settings put secure high_text_contrast_enabled {}";
        "accessibility_settings","Open accessibility settings","","am start -a android.settings.ACCESSIBILITY_SETTINGS";
    ]
    "Web Inspector" => [
        "webview","WebView provider","","dumpsys webviewupdate";
        "web_targets","Debuggable WebViews","","grep devtools_remote /proc/net/unix || true";
    ]
    "Performance" => [
        "cpu","CPU by process","","dumpsys cpuinfo | head -n 60";
        "memory","Memory summary","","dumpsys meminfo -s | head -n 120";
        "processes","Process list","","ps -A | head -n 300";
        "frames","Frame timings","App package","dumpsys gfxinfo {} framestats | head -n 160";
        "app_memory","App memory","App package","dumpsys meminfo {} | head -n 120";
        "thermal","Thermal service","","dumpsys thermalservice | head -n 90";
    ]
    "Features" => [
        "features","System features","","pm list features";
        "display","Display size and density","","wm size; wm density";
        "theme","Night mode","yes|no|auto","cmd uimode night {}";
        "animations","Animator duration scale","0|0.5|1|1.5|2|5|10","settings put global animator_duration_scale {}";
        "settings","Open system settings","","am start -a android.settings.SETTINGS";
    ]
    "GPU" => [
        "gpu","Graphics renderer","","getprop | grep -E 'ro.hardware.(egl|vulkan)|ro.opengles.version|qemu.gles|hwui.renderer'; dumpsys SurfaceFlinger | grep -iE 'GLES:|Vulkan|RenderEngine' | head -n 20";
        "gpu_profile","On-screen frame chart","visual_bars|false","setprop debug.hwui.profile {}";
    ]
    "Simulate" => [
        "battery","Battery level","Percent (0–100)","@power capacity {}";
        "charger","Charger","on|off","@power ac {}";
        "charging","Battery status","charging|discharging|not-charging|full|unknown","@power status {}";
        "battery_info","Battery details","","dumpsys battery";
        "gps","GPS position","Latitude, longitude","@geo fix {}";
        "finger","Touch fingerprint sensor","Finger ID (1–10)","@finger touch {}";
        "finger_remove","Lift finger","","@finger remove";
        "sensors","Available sensors","","@sensor status";
        "acceleration","Accelerometer","X:Y:Z in m/s²","@sensor set acceleration {}";
        "proximity","Proximity sensor","Distance in cm","@sensor set proximity {}";
        "light","Light sensor","Illuminance in lux","@sensor set light {}";
        "call","Incoming simulated call","Phone number","@gsm call {}";
        "hang_up","End simulated call","Phone number","@gsm cancel {}";
        "sms","Incoming simulated SMS","Number and message","@sms send {}";
    ]
    "Limits" => [
        "storage","Free storage","","df -h /data /sdcard";
        "cores","Online CPUs and RAM","","cat /sys/devices/system/cpu/online; head -n 6 /proc/meminfo";
        "resolution","Override display size","Width x height or reset","wm size {}";
        "density","Override density","DPI or reset","wm density {}";
    ]
    "Advanced" => [
        "apps","User-installed apps","","pm list packages -3";
        "packages","All packages","","pm list packages";
        "app_info","App details","App package","dumpsys package {} | head -n 120";
        "force_stop","Stop an app","App package","am force-stop {}";
        "snapshots","List snapshots","","@avd snapshot list";
        "save_snapshot","Save snapshot","Snapshot name","@avd snapshot save {}";
        "load_snapshot","Restore snapshot","Snapshot name","@avd snapshot load {}";
        "console","Native console commands","","@help";
    ]
    "Pair" => [
        "bluetooth","Bluetooth status","","dumpsys bluetooth_manager | head -n 40";
        "pair","Open Bluetooth settings","","am start -a android.settings.BLUETOOTH_SETTINGS";
        "companion","Companion associations","","dumpsys companiondevice | head -n 80";
    ]
    "Sound and stream" => [
        "audio","Audio outputs","","dumpsys audio | head -n 80";
        "sound_settings","Open sound settings","","am start -a android.settings.SOUND_SETTINGS";
    ]
    "Keyboard and mouse" => [
        "ime","Installed input methods","","ime list -s";
        "keyboard","Show software keyboard with hardware keyboard","1|0","settings put secure show_ime_with_hard_keyboard {}";
        "touches","Show touches","1|0","settings put system show_touches {}";
        "pointer","Show pointer location","1|0","settings put system pointer_location {}";
        "input_devices","Input devices","","dumpsys input | head -n 100";
    ]
}

// Names and types are shared by discovery and the command decoder. Typed
// arguments still go through the same command allowlist as Studio's strings.
#[derive(Clone, Copy)]
enum Field {
    Integer(u32, u32),
    Number(f64, f64),
    Switch(&'static str, &'static str),
    Numbers(&'static str),
    Choice(&'static str),
    Package,
    Snapshot,
    Phone,
    Message,
}

impl Field {
    fn schema(self) -> Value {
        match self {
            Self::Integer(lo, hi) => json!({"type":"integer","minimum":lo,"maximum":hi}),
            Self::Number(lo, hi) => json!({"type":"number","minimum":lo,"maximum":hi}),
            Self::Switch(..) => json!({"type":"boolean"}),
            Self::Numbers(choices) => {
                json!({"type":"number","enum":choices.split('|').map(|s| s.parse::<f64>().unwrap()).collect::<Vec<_>>()})
            }
            Self::Choice(choices) => {
                json!({"type":"string","enum":choices.split('|').collect::<Vec<_>>()})
            }
            Self::Package => {
                json!({"type":"string","maxLength":255,"pattern":"^[A-Za-z][A-Za-z0-9._]*$"})
            }
            Self::Snapshot => {
                json!({"type":"string","maxLength":64,"pattern":"^[A-Za-z0-9_][A-Za-z0-9_.-]*$"})
            }
            Self::Phone => json!({"type":"string","pattern":"^\\+?[0-9]{1,20}$"}),
            Self::Message => {
                json!({"type":"string","minLength":1,"pattern":"\\S","description":"No control characters. Sender, a space and message must fit in 1024 UTF-8 bytes."})
            }
        }
    }

    fn encode(self, value: &Value) -> Result<String> {
        match self {
            Self::Integer(lo, hi) => {
                let n = value.as_f64().context("expected an integer")?;
                ensure!(
                    n.fract() == 0. && (lo as f64..=hi as f64).contains(&n),
                    "expected an integer from {lo} to {hi}"
                );
                Ok((n as u32).to_string())
            }
            Self::Number(lo, hi) => {
                let n = value.as_f64().context("expected a number")?;
                ensure!(
                    (lo..=hi).contains(&n),
                    "expected a number from {lo} to {hi}"
                );
                Ok(n.to_string())
            }
            Self::Switch(on, off) => Ok(if value.as_bool().context("expected a boolean")? {
                on
            } else {
                off
            }
            .into()),
            Self::Numbers(choices) => {
                // Preserve the console spelling, for example 1.0 instead of 1.
                let n = value.as_f64().context("expected a number")?;
                choices
                    .split('|')
                    .find(|s| s.parse::<f64>() == Ok(n))
                    .map(str::to_owned)
                    .with_context(|| format!("choose a number from {choices}"))
            }
            Self::Choice(choices) => {
                let s = value.as_str().context("expected a string")?;
                ensure!(
                    choices.split('|').any(|v| v == s),
                    "choose a value from {choices}"
                );
                Ok(s.into())
            }
            Self::Phone => {
                Ok(number(value.as_str().context("expected a phone number string")?)?.into())
            }
            Self::Message | Self::Package | Self::Snapshot => {
                let s = value.as_str().context("expected a string")?;
                ensure!(
                    !s.trim().is_empty() && !s.chars().any(char::is_control),
                    "expected non-empty text without control characters"
                );
                Ok(s.into())
            }
        }
    }
}

fn integer(s: &str, low: u32, high: u32) -> Result<String> {
    let n: u32 = s.parse().context("enter an integer")?;
    ensure!(
        (low..=high).contains(&n),
        "enter a number from {low} to {high}"
    );
    Ok(n.to_string())
}
fn decimal(s: &str, min: f64, max: f64) -> Result<String> {
    let n: f64 = s.trim().parse().context("enter a number")?;
    ensure!(
        (min..=max).contains(&n),
        "enter a number from {min} to {max}"
    );
    Ok(n.to_string())
}
fn number(s: &str) -> Result<&str> {
    let digits = s.strip_prefix('+').unwrap_or(s);
    ensure!(
        !digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit()),
        "enter a phone number"
    );
    Ok(s)
}
impl Control {
    fn emulator(&self) -> bool {
        self.command.starts_with('@')
    }
    fn fields(&self) -> Vec<(&'static str, Field)> {
        use Field::*;
        match self.name {
            "gps" => vec![
                ("latitude", Number(-90., 90.)),
                ("longitude", Number(-180., 180.)),
            ],
            "acceleration" => ["x", "y", "z"].map(|k| (k, Number(-200., 200.))).into(),
            "sms" => vec![("number", Phone), ("message", Message)],
            "call" | "hang_up" => vec![("number", Phone)],
            "battery" => vec![("percent", Integer(0, 100))],
            "finger" => vec![("id", Integer(1, 10))],
            "proximity" => vec![("cm", Number(0., 1000.))],
            "light" => vec![("lux", Number(0., 1_000_000.))],
            "state" => vec![("id", Integer(0, 255))],
            "density" => vec![("dpi", Integer(72, 960))],
            "resolution" => vec![
                ("width", Integer(240, 8192)),
                ("height", Integer(240, 8192)),
            ],
            "signal" => vec![("level", Numbers(self.input))],
            "rotary" => vec![("steps", Numbers(self.input))],
            "animations" | "font" => vec![("scale", Numbers(self.input))],
            "contrast" | "keyboard" | "touches" | "pointer" => vec![("enabled", Switch("1", "0"))],
            "charger" => vec![("enabled", Switch("on", "off"))],
            "gpu_profile" => vec![("enabled", Switch("visual_bars", "false"))],
            "save_snapshot" | "load_snapshot" => vec![("name", Snapshot)],
            "frames" | "app_memory" | "app_info" | "force_stop" => vec![("package", Package)],
            _ if self.input.is_empty() => Vec::new(),
            _ => vec![(self.name, Choice(self.input))],
        }
    }

    fn can_reset(&self) -> bool {
        matches!(self.name, "resolution" | "density" | "state")
    }

    fn schema(&self) -> Value {
        let fields = self.fields();
        let properties: serde_json::Map<_, _> = fields
            .iter()
            .map(|(k, f)| (k.to_string(), f.schema()))
            .collect();
        let required = fields.iter().map(|(k, _)| *k).collect::<Vec<_>>();
        let schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
        if self.can_reset() {
            json!({"type":"object","oneOf":[schema,{"type":"object","properties":{"reset":{"type":"boolean","const":true}},"required":["reset"],"additionalProperties":false}]})
        } else {
            schema
        }
    }

    fn typed(&self, args: &Arguments) -> Result<String> {
        if self.can_reset() && args.contains_key("reset") {
            ensure!(
                args.len() == 1 && args["reset"] == true,
                "arguments.reset must be true and sent alone"
            );
            return self.render("reset");
        }
        let fields = self.fields();
        for key in args.keys() {
            ensure!(
                fields.iter().any(|(k, _)| k == key),
                "unexpected field in arguments for {}",
                self.name
            );
        }
        let parts = fields
            .into_iter()
            .map(|(key, f)| {
                let value = args
                    .get(key)
                    .with_context(|| format!("missing arguments.{key}"))?;
                f.encode(value).with_context(|| format!("arguments.{key}"))
            })
            .collect::<Result<Vec<_>>>()?;
        let separator = match self.name {
            "gps" => ",",
            "acceleration" => ":",
            "resolution" => "x",
            "sms" => " ",
            _ => "",
        };
        self.render(&parts.join(separator))
    }

    fn render(&self, value: &str) -> Result<String> {
        ensure!(
            value.len() <= 1024 && !value.chars().any(char::is_control),
            "invalid control value"
        );
        let text = match self.input {
            "" => {
                ensure!(value.is_empty(), "this action has no value");
                String::new()
            }
            "App package" => {
                ensure!(
                    value.len() <= 255
                        && value.starts_with(|c: char| c.is_ascii_alphabetic())
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.')),
                    "enter an Android package ID"
                );
                value.to_owned()
            }
            "Snapshot name" => {
                ensure!(
                    super::valid_name(value) && !value.starts_with('.'),
                    "use letters, digits, dot, underscore or dash"
                );
                value.into()
            }
            "Percent (0–100)" => integer(value, 0, 100)?,
            "Finger ID (1–10)" => integer(value, 1, 10)?,
            "Distance in cm" => decimal(value, 0., 1000.)?,
            "Illuminance in lux" => decimal(value, 0., 1_000_000.)?,
            "Latitude, longitude" => {
                let (lat, lon) = value.split_once(',').context("enter latitude, longitude")?;
                format!(
                    "{} {}",
                    decimal(lon, -180., 180.)?,
                    decimal(lat, -90., 90.)?
                )
            }
            "X:Y:Z in m/s²" => {
                let parts = value
                    .split(':')
                    .map(|s| decimal(s, -200., 200.))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(parts.len() == 3, "enter X:Y:Z");
                parts.join(":")
            }
            "Phone number" => number(value)?.into(),
            "Number and message" => {
                let (n, msg) = value
                    .split_once(' ')
                    .context("enter the sender followed by a space and message")?;
                number(n)?;
                ensure!(!msg.trim().is_empty(), "enter a message");
                value.to_owned()
            }
            "State ID or reset" | "DPI or reset" | "Width x height or reset"
                if value == "reset" =>
            {
                "reset".into()
            }
            "State ID or reset" => integer(value, 0, 255)?,
            "DPI or reset" => integer(value, 72, 960)?,
            "Width x height or reset" => {
                let (w, h) = value
                    .split_once(['x', '×'])
                    .context("enter width x height or reset")?;
                format!(
                    "{}x{}",
                    integer(w.trim(), 240, 8192)?,
                    integer(h.trim(), 240, 8192)?
                )
            }
            choices => {
                ensure!(
                    choices.split('|').any(|v| v == value),
                    "choose a value from {choices}"
                );
                value.to_owned()
            }
        };
        Ok(self.command.trim_start_matches('@').replace("{}", &text))
    }
}

fn available(emulator: bool) -> impl Iterator<Item = &'static Control> {
    CONTROLS.iter().filter(move |c| emulator || !c.emulator())
}

fn control_catalog(serial: &str, family: Option<&str>) -> Value {
    let emulator = is_emulator_serial(serial);
    let actions = available(emulator)
        .map(|c| {
            json!({
                "action":c.name,"title":c.title,"section":c.section,"input":c.input,
                "emulator":c.emulator(),"inputSchema":c.schema()
            })
        })
        .collect::<Vec<_>>();
    json!({"emulator":emulator, "family":family, "actions":actions})
}

impl Android {
    pub fn control(
        &mut self,
        action: &str,
        value: Option<&str>,
        arguments: Option<&Arguments>,
    ) -> Result<Value> {
        use crate::tool_error::invalid;
        if arguments.is_some() && value.is_some() {
            return Err(invalid("provide either arguments or value, not both"));
        }
        if action == "list" {
            if arguments.is_some_and(|a| !a.is_empty()) || value.is_some_and(|v| !v.is_empty()) {
                return Err(invalid("action=list takes no arguments or value"));
            }
            return Ok(control_catalog(&self.serial, self.info.family));
        }
        let spec = available(is_emulator_serial(&self.serial))
            .find(|c| c.name == action)
            .ok_or_else(|| {
                invalid("unsupported Android control on this device. Use action=list")
            })?;
        let command = match arguments {
            Some(args) => spec.typed(args),
            None => spec.render(value.unwrap_or_default()),
        }
        .map_err(|e| invalid(format!("{action}: {e:#}")))?;
        self.resume()?;
        let result = if spec.emulator() {
            let out = self.emu(&[&command])?;
            ensure!(
                !out.lines().any(|s| s.starts_with("KO")),
                "emulator rejected this control"
            );
            out
        } else {
            self.text(&["shell", &command])?
        };
        if action == "load_snapshot" {
            self.disconnect_reader();
            self.console = None;
            self.paused = false;
            self.last_input = None;
        }
        if action == "key" {
            self.last_input = Some(std::time::Instant::now());
        }
        Ok(json!({"action":action,"output":result}))
    }

    pub fn stats(&self) -> Result<Value> {
        if self.paused {
            return Ok(json!({"paused":true}));
        }
        // A single short shell call keeps samples from blocking the input queue.
        let raw=self.text(&["shell","head -n 3 /proc/meminfo; echo UPTIME $(cat /proc/uptime); echo PROCESSES $(ps -A | wc -l); wm size; dumpsys cpuinfo | grep 'TOTAL:' | tail -n 1; dumpsys battery | grep 'level:'"])?;
        Ok(stats(&raw))
    }
}

fn stats(raw: &str) -> Value {
    let field = |key: &str| {
        raw.lines()
            .find_map(|s| s.trim().strip_prefix(key))
            .map(str::trim)
    };
    let num = |key: &str| field(key)?.split_whitespace().next()?.parse::<u64>().ok();
    let used = num("MemTotal:")
        .zip(num("MemAvailable:"))
        .map(|(all, free)| all.saturating_sub(free) / 1024);
    let cpu = raw.lines().find_map(|s| {
        s.split_once("% TOTAL:")
            .and_then(|(n, _)| n.split_whitespace().last()?.parse::<f64>().ok())
    });
    let uptime = field("UPTIME")
        .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        .map(|v| v as u64);
    json!({"paused":false,"memory_mb":used,"total_mb":num("MemTotal:").map(|n|n/1024),"cpu_pct":cpu,"uptime":uptime,
        "processes":num("PROCESSES").map(|n|n.saturating_sub(1)),"screen":field("Override size:").or_else(||field("Physical size:")),
        "battery":num("level:")})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn render(key: &str, input: &str) -> Result<String> {
        CONTROLS
            .iter()
            .find(|c| c.name == key)
            .unwrap()
            .render(input)
    }
    fn typed(key: &str, args: Value) -> Result<String> {
        CONTROLS
            .iter()
            .find(|c| c.name == key)
            .unwrap()
            .typed(&serde_json::from_value(args)?)
    }

    #[test]
    fn snapshot_tags_are_validated_before_the_console_receives_a_command() {
        for action in ["save_snapshot", "load_snapshot"] {
            assert!(render(action, "ready_1-test").is_ok());
            for bad in ["", "a b", "../x", "a;b", &"a".repeat(65)] {
                assert!(render(action, bad).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn discovery_describes_the_transport_without_resuming_or_dispatching() {
        let mut d = Android::test("emulator-5554", true, None);
        d.info.family = Some("Wear OS");
        let catalog = d.control("list", None, None).unwrap();
        assert_eq!(catalog["family"], "Wear OS");
        let actions = catalog["actions"].as_array().unwrap();
        assert_eq!(actions.len(), CONTROLS.len());
        assert!(actions.iter().all(|c| c["inputSchema"]["type"] == "object"));
        let gps = &actions.iter().find(|c| c["action"] == "gps").unwrap()["inputSchema"];
        assert_eq!(gps["required"], json!(["latitude", "longitude"]));
        assert_eq!(gps["properties"]["latitude"]["minimum"], -90.);
        assert_eq!(gps["properties"]["longitude"]["maximum"], 180.);
        assert_eq!(gps["additionalProperties"], false);
        let args = serde_json::from_value(json!({"latitude":91, "longitude":0})).unwrap();
        for (value, field) in [
            (Some("0,0"), "either arguments"),
            (None, "arguments.latitude"),
        ] {
            let err = d.control("gps", value, Some(&args)).unwrap_err();
            assert_eq!(crate::tool_error::code(&err), Some("INVALID_ARGUMENT"));
            assert!(err.to_string().contains(field), "{err}");
        }
        assert!(d.paused);
        let usb = control_catalog("attached-123", None);
        assert!(!usb["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["emulator"] == true));
    }

    #[test]
    fn typed_inputs_round_trip_to_legacy_commands() {
        for (action, args, value) in [
            ("gps", json!({"latitude":-90,"longitude":180}), "-90,180"),
            (
                "acceleration",
                json!({"x":-0.1,"y":0,"z":9.81}),
                "-0.1:0:9.81",
            ),
            (
                "sms",
                json!({"number":"+123","message":"Zoë 東京 λ"}),
                "+123 Zoë 東京 λ",
            ),
            (
                "resolution",
                json!({"width":1080,"height":1920}),
                "1080x1920",
            ),
            ("density", json!({"reset":true}), "reset"),
            ("battery", json!({"percent":100}), "100"),
            ("font", json!({"scale":1}), "1.0"),
            ("rotary", json!({"steps":-2}), "-2"),
            ("charger", json!({"enabled":false}), "off"),
            ("touches", json!({"enabled":true}), "1"),
            ("gpu_profile", json!({"enabled":true}), "visual_bars"),
            ("key", json!({"key":"HOME"}), "HOME"),
            ("app_info", json!({"package":"test.app"}), "test.app"),
            ("save_snapshot", json!({"name":"qa-1"}), "qa-1"),
            ("rotate", json!({}), ""),
        ] {
            assert_eq!(
                typed(action, args).unwrap(),
                render(action, value).unwrap(),
                "{action}"
            );
        }
    }

    #[test]
    fn typed_inputs_reject_wrong_shapes_and_injected_values() {
        for (action, args) in [
            ("gps", json!({"latitude":"48","longitude":2})),
            ("gps", json!({"latitude":0,"longitude":181})),
            ("acceleration", json!({"x":0,"z":0})),
            ("acceleration", json!({"x":0,"y":0,"z":201})),
            ("battery", json!({"percent":12.5})),
            ("charger", json!({"enabled":"on"})),
            ("font", json!({"scale":1.2})),
            ("resolution", json!({"reset":true,"height":1920})),
            ("density", json!({"reset":false})),
            ("rotate", json!({"extra":true})),
            ("speed", json!({"speed":"lte\nkill"})),
            ("sms", json!({"number":"123 extra","message":"hi"})),
            ("sms", json!({"number":"123","message":"hi\nkill"})),
            ("app_info", json!({"package":"test;id"})),
            ("load_snapshot", json!({"name":"../demo"})),
        ] {
            assert!(typed(action, args).is_err(), "{action}");
        }
    }
    #[test]
    fn controls_validate_values_and_keep_console_input_scoped() {
        assert_eq!(render("gps", "48.85, 2.35").unwrap(), "geo fix 2.35 48.85");
        assert_eq!(
            render("sms", "+33123 Hello λ ☃").unwrap(),
            "sms send +33123 Hello λ ☃"
        );
        assert_eq!(
            render("key", "DPAD_LEFT").unwrap(),
            "input keyevent KEYCODE_DPAD_LEFT"
        );
        for (k, v) in [
            ("sms", "12 hi\nkill"),
            ("speed", "foo"),
            ("battery", "105"),
            ("gps", "NaN, 1"),
            ("app_info", "foo;id"),
            ("save_snapshot", "../a"),
            ("density", "0"),
            ("key", "HOME;exit"),
            ("resolution", "0x0"),
        ] {
            assert!(render(k, v).is_err());
        }
        let names = CONTROLS
            .iter()
            .map(|c| c.name)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(names.len(), CONTROLS.len());
        for c in CONTROLS {
            assert_eq!(c.input.is_empty(), !c.command.contains("{}"));
        }
    }
    #[test]
    fn parse_guest_counters_and_missing_fields() {
        let v=stats("MemTotal: 4096000 kB\nMemAvailable: 1024000 kB\nUPTIME 123.45 66.0\nPROCESSES 42\nPhysical size: 100x200\nOverride size: 240x320\n  12.5% TOTAL: 3% user\n  level: 76");
        assert_eq!(v["memory_mb"], 3000);
        assert_eq!(v["screen"], "240x320");
        assert_eq!(v["cpu_pct"], 12.5);
        assert_eq!(v["uptime"], 123);
        assert_eq!(v["processes"], 41);
        assert!(stats("")["memory_mb"].is_null());
    }
}
