//! Device metadata only. Discovery and matrix preflight must not wake a device,
//! call a driver, or claim that a guest service is currently responsive.
use anyhow::{ensure, Result};
use serde_json::{json, Value};

pub(super) struct Capabilities {
    engine: &'static str,
    tools: Vec<&'static str>,
    keys: &'static [&'static str],
    limits: Vec<&'static str>,
    emulator: bool,
}

impl Capabilities {
    pub(super) fn is_android(&self) -> bool {
        self.engine == "Android"
    }

    pub(super) fn new(engine: &'static str, serial: Option<&str>, guest: bool) -> Self {
        Self::for_device(
            engine,
            serial.is_some_and(crate::android::is_emulator_serial),
            guest,
        )
    }

    pub(super) fn for_device(engine: &'static str, emulator: bool, guest: bool) -> Self {
        let mut tools = vec!["screenshot", "tap", "swipe", "press_key", "stop"];
        let mut limits = Vec::new();
        let mut keys: &'static [&str] = &[];
        if !matches!(engine, "Android" | "vphone" | "Appium" | "x86Sim" | "isim") {
            tools.clear();
            limits.push(
                "Session metadata is unavailable while the target is busy. Check sessions again.",
            );
        } else if engine != "vphone" || guest {
            tools.extend([
                "install",
                "launch",
                "reload_app",
                "snapshot",
                "scroll_until",
                "tap_element",
                "tap_and_observe",
                "type_text",
                "wait_for",
                "device_logs",
            ]);
        }
        if emulator || matches!(engine, "vphone" | "x86Sim") {
            tools.extend(["pause_device", "resume_device"]);
        }
        match engine {
            "Android" => {
                tools.extend([
                    "source",
                    "android_action",
                    "android_stats",
                    "app_status",
                    "logcat",
                    "wait_ready",
                ]);
                keys = &crate::android::KEY_NAMES[..];
                limits.push("type_text accepts printable ASCII without literal %s.");
                if !emulator {
                    limits.push("Emulator console actions and pause controls require an emulator.");
                }
            }
            "Appium" => {
                tools.push("source");
                keys = &["home", "volume_up", "volume_down"];
                limits.push("Appium controls depend on the connected XCUITest server.");
            }
            "x86Sim" => {
                tools.extend(["x86sim_action", "app_status"]);
                keys = &[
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
                limits.push("Hardware actions depend on the model. Host operations require the native x86Sim server.");
            }
            "vphone" => {
                tools.extend(["pause_vphone", "resume_vphone"]);
                keys = if guest {
                    tools.extend([
                        "wait_ready",
                        "vphone_apps",
                        "vphone_unlock",
                        "vphone_trim_services",
                        "vphone_logs",
                        "vphone_top",
                    ]);
                    limits.push("Guest actions require a responsive vphoned. Use labels or coordinates for taps. Supply process for device_logs.");
                    &[
                        "home",
                        "power",
                        "lock",
                        "volume_up",
                        "volume_down",
                        "enter",
                        "backspace",
                    ]
                } else {
                    limits.push("Only QMP is configured. Attach with a vphoned control channel for app management and UI inspection.");
                    &["home", "power", "lock", "enter", "backspace"]
                };
            }
            "isim" => limits.push(
                "Install a trusted .app directory built with isim before interacting with the app.",
            ),
            _ => {}
        }
        Self {
            engine,
            tools,
            keys,
            limits,
            emulator,
        }
    }

    pub(super) fn describe(&self) -> Value {
        let mut result = json!({
            "available": !self.tools.is_empty(), "tools": self.tools, "limits": self.limits
        });
        if !self.keys.is_empty() {
            result["press_key"] = json!({"keys": self.keys});
        }
        match self.engine {
            "Android" => {
                result["android_action"] =
                    json!({"emulator": self.emulator, "discover": {"action":"list"}})
            }
            "x86Sim" => result["x86sim_action"] = json!({"discover": {"tool":"list"}}),
            _ => {}
        }
        result
    }

    pub(super) fn validate(&self, name: &str, args: &Value) -> Result<()> {
        ensure!(
            self.tools.contains(&name),
            "unsupported on this {} session",
            self.engine
        );
        match name {
            "press_key" if !self.keys.is_empty() => {
                ensure!(
                    self.keys
                        .contains(&args["key"].as_str().unwrap_or_default()),
                    "unsupported key on {}",
                    self.engine
                );
            }
            "type_text" if self.engine == "Android" => {
                crate::android::validate_text(args["text"].as_str().unwrap_or_default())?;
            }
            "wait_ready" if self.engine != "Android" => {
                ensure!(
                    args["android"].is_null(),
                    "android readiness modes require Android"
                );
            }
            "wait_for" if self.engine != "Android" => {
                ensure!(
                    args["actionable"] != true
                        && args["focused"] != true
                        && args["stable_ms"].as_u64().unwrap_or_default() == 0,
                    "stable_ms, actionable and focused require Android"
                );
                if self.engine == "vphone" && args["expect"].is_null() {
                    ensure!(
                        args["poll_ms"].is_null(),
                        "vphoned controls the poll interval. Omit poll_ms"
                    );
                }
            }
            "tap_element" | "tap_and_observe" if self.engine == "vphone" => {
                ensure!(args["selector"].is_null(), "use a label for vphone taps");
            }
            _ => {}
        }
        Ok(())
    }
}
