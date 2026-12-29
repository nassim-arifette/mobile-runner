//! Wire schemas, routing and handler registration for single-runner tools.
use super::{scroll::ScrollUntil, Reply, Runner};
use crate::{
    android,
    snapshot::{Expectation, Selector, Snapshot},
    tool_error::invalid,
};
use anyhow::{bail, Result};
use schemars::{schema_for, JsonSchema};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::time::Instant;

macro_rules! params {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub(super) struct $name {
            $(pub(super) $field: $ty),*
        }
    };
}

params!(Empty {});
params!(X86List { live: Option<bool>, cache_for: Option<Vec<String>>, include_firmware: Option<bool> });
params!(NewX86Sim { model: String, name: String, runtime: Option<String>, firmware: Option<String> });
params!(CloneX86Sim {
    source: String,
    name: String
});
params!(X86Action { tool: String, arguments: Option<Value> });
params!(AndroidImages { install: Option<String> });
params!(AndroidAction {
    action: String,
    value: Option<String>,
    arguments: Option<std::collections::BTreeMap<String, Value>>
});
params!(NewAvd {
    name: String,
    device: String,
    api: Option<u32>,
    package: Option<String>,
    api_minor: Option<u32>,
    preview: Option<String>,
    variant: Option<String>,
    download: Option<bool>
});
params!(AvdName { name: String });
params!(CloneVm {
    source: String,
    name: String,
    width: Option<u32>,
    height: Option<u32>
});
params!(Avd {
    avd: String,
    window: Option<bool>,
    read_only: Option<bool>,
    options: Option<android::BootOptions>
});
params!(Serial { serial: String });
params!(CheckVm { path: Option<String> });
params!(App { path: String });
params!(Endpoint {
    endpoint: String,
    control: Option<String>
});
params!(Vm {
    path: String,
    disposable: Option<bool>,
    port: Option<u16>
});
#[derive(Deserialize, serde::Serialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct LocalIos {
    /// An independent isim SDK compatibility preset such as iphone15.
    pub(super) isim: Option<String>,
    /// Name of an existing x86Sim device on Linux or in WSL2. Exclusive with other engines.
    pub(super) x86sim: Option<String>,
    /// Reduce launcher buffer retention and cache pressure. Allow per-process
    /// page merging if the Linux host already runs KSM. Affects new starts.
    pub(super) x86sim_low_ram: Option<bool>,
    pub(super) path: Option<String>,
    /// On Windows or Linux, start vphone from a powered-off template and discard changes on stop.
    /// Linux requires qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios.
    pub(super) disposable: Option<bool>,
    pub(super) port: Option<u16>,
    pub(super) device: Option<String>,
    pub(super) udid: Option<String>,
    pub(super) wda_local_port: Option<u16>,
    pub(super) mjpeg_server_port: Option<u16>,
}
params!(Remote {
    device: String,
    udid: Option<String>,
    platform_version: Option<String>,
    preinstalled_wda_bundle_id: Option<String>,
    bundle_id: Option<String>,
    app: Option<String>,
    wda_local_port: Option<u16>,
    mjpeg_server_port: Option<u16>
});
params!(Launch { id: String });
params!(AppStatus { id: String, verify_apk_sha256: Option<String> });
params!(ReloadApp { path: String, id: String, wait_ms: Option<u64> });
params!(VphoneLogs { process: String, subsystem: Option<String>, seconds: Option<u64> });
params!(VphoneTop { seconds: Option<u64>, top: Option<usize> });
params!(Tap { x: u16, y: u16 });

const MIN_SWIPE_MS: u32 = 20;
const MAX_SWIPE_MS: u32 = 10_000;

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Swipe {
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) to_x: u16,
    pub(super) to_y: u16,
    #[schemars(range(min = "MIN_SWIPE_MS", max = "MAX_SWIPE_MS"))]
    #[serde(
        default,
        deserialize_with = "swipe_duration",
        skip_serializing_if = "Option::is_none"
    )]
    duration_ms: Option<u32>,
}

// Deserialize before dispatch can wake the device. Both scroll_until's
// flattened gesture and matrix preflight go through this same boundary.
fn swipe_duration<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<u32>, D::Error> {
    let ms = Option::<u32>::deserialize(input)?;
    if ms.is_some_and(|ms| !(MIN_SWIPE_MS..=MAX_SWIPE_MS).contains(&ms)) {
        return Err(serde::de::Error::custom(format!(
            "duration must be {MIN_SWIPE_MS}..{MAX_SWIPE_MS} ms"
        )));
    }
    Ok(ms)
}

impl Swipe {
    pub(super) fn duration_ms(self) -> u32 {
        self.duration_ms.unwrap_or(300)
    }
}

params!(Element { label: Option<String>, selector: Option<Selector> });
params!(TapAndObserve {
    if_tag: Option<String>,
    label: Option<String>,
    selector: Option<Selector>,
    expect: Option<Expectation>,
    x: Option<u16>,
    y: Option<u16>,
    snapshot: Option<Snapshot>,
    timeout_ms: Option<u32>
});
params!(Text { text: String });
params!(Key { key: String });
params!(Logs { lines: Option<u16> });
params!(DeviceLogs { lines: Option<u16>, process: Option<String> });
params!(Ready { timeout_ms: Option<u32>, android: Option<android::Readiness> });
params!(Wait {
    label: Option<String>,
    expect: Option<Expectation>,
    timeout_ms: Option<u32>,
    poll_ms: Option<u32>,
    stable_ms: Option<u32>,
    actionable: Option<bool>,
    focused: Option<bool>
});

pub(super) fn decode<'de, T: Deserialize<'de>>(
    args: impl serde::Deserializer<'de, Error = serde_json::Error>,
) -> Result<T> {
    T::deserialize(args).map_err(|e| invalid(format!("invalid tool arguments: {e}")))
}

/// The catalog drives scheduling, slot creation and wake-up policy together.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolKind {
    HostRead,
    HostWrite,
    Start,
    Passive,
    Action,
    /// The handler validates its arguments before it resumes a device.
    CheckedAction,
}

impl ToolKind {
    pub(crate) fn is_global(self) -> bool {
        matches!(self, Self::HostRead | Self::HostWrite)
    }

    /// Whether a call resumes a paused device before it does anything there.
    pub(crate) fn resumes(self, name: &str, args: &Value) -> bool {
        matches!(self, Self::Start | Self::Action | Self::CheckedAction)
            && !(name == "android_action"
                && matches!(args["action"].as_str(), Some("list" | "trim_memory")))
            && !(name == "x86sim_action" && args["tool"] == "list")
    }
}

impl Runner {
    fn dispatch<T: DeserializeOwned>(
        &mut self,
        name: &str,
        args: Value,
        kind: ToolKind,
        handler: fn(&mut Self, T) -> Result<Reply>,
    ) -> Result<Reply> {
        let interactive = kind.resumes(name, &args);
        let parsed = decode(args)?;
        if interactive && kind != ToolKind::CheckedAction {
            self.resume_if_paused()?;
        }
        let result = handler(self, parsed);
        let rejected = result
            .as_ref()
            .is_err_and(|e| crate::tool_error::code(e) == Some("INVALID_ARGUMENT"));
        if interactive && !rejected {
            // A cold boot can take longer than the idle timeout.
            self.last_active = Instant::now();
        }
        result
    }
}

type StepValidator = fn(&Value) -> Result<()>;

pub(crate) fn matrix_names() -> impl Iterator<Item = &'static str> {
    MATRIX_STEPS.iter().map(|&(name, _)| name)
}

pub(crate) fn matrix_step(name: &str) -> Result<StepValidator> {
    MATRIX_STEPS
        .iter()
        .find(|&&(step, _)| step == name)
        .map(|&(_, validate)| validate)
        .ok_or_else(|| invalid(format!("unsupported matrix step: {name}")))
}

macro_rules! catalog {
    ($( $name:ident ($args:ty, $kind:ident $(, matrix $(($check:ident))?)?) => $doc:literal ),+ $(,)?) => {
        // Matrix steps borrow the original arguments for preflight. The
        // optional method runs the handler's own cross-field checks.
        const MATRIX_STEPS: &[(&str, StepValidator)] = &[
            $($(
                (stringify!($name), |args| {
                    let _input: $args = decode(args)?;
                    $(_input.$check()?;)?
                    Ok(())
                }),
            )?)+
        ];

        pub(crate) fn tool_kind(name: &str) -> ToolKind {
            match name {
                $(stringify!($name) => ToolKind::$kind,)+
                // Unknown tools follow the normal target checks until dispatch rejects them.
                _ => ToolKind::Action,
            }
        }

        pub fn catalog() -> Value {
            json!([$(json!({
                "name": stringify!($name),
                "description": $doc,
                "inputSchema": schema_for!($args)
            })),+])
        }

        impl Runner {
            pub fn call(&mut self, name: &str, args: Value) -> Result<Reply> {
                match name {
                    $(stringify!($name) => self.dispatch::<$args>(
                        name, args, ToolKind::$kind, Self::$name,
                    ),)+
                    _ => bail!("unknown tool: {name}"),
                }
            }
        }
    };
}

catalog! {
    devices(Empty, HostRead) => "Discover Android serials, installed Android AVDs, local vphone VMs, and configured iOS backends.",
    list_x86sim(X86List, HostRead) => "List x86Sim models, model specs, installed runtimes and existing devices (phones) on Linux or WSL2. Set live for power state and device kind when available. Set include_firmware for offered experimental firmwares on x86Sim 0.21.0, 0.22.0, 0.22.1 or 0.23.0. Pass cache_for with exact profile names to compare prepared code images in code_groups. Does not build code or boot a device.",
    clone_x86sim(CloneX86Sim, HostWrite) => "Copy one powered-off independent x86Sim test profile, including all apps and private data. Use an account-free template. Supply its exact source name from list_x86sim(live=true) and a unique new name. No boot, no ongoing synchronization. Check the catalog before retrying.",
    create_x86sim(NewX86Sim, HostWrite) => "Create a named x86Sim device. Choose a simulator model with an optional installed runtime, or supply an installed experimental firmware ID and its matching model from list_x86sim.firmwares. No download or boot. Use start_ios with x86sim set to the name.",
    x86sim_action(X86Action, Action) => "Control an attached x86Sim target. Use tool=list to see supported session tools and their input schemas. Pass a tool name and its arguments without phone. For all native tools including host operations, use mobile-runner x86sim mcp.",
    check_x86sim(Empty, HostRead) => "Check the configured x86Sim host and runtime prerequisites on Linux or Windows with WSL2. Does not start a phone. Inspect ready and individual checks.",
    inspect_x86sim(App, HostRead) => "Inspect metadata for a trusted local iOS build with x86Sim on Linux or WSL2. Accepts .app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz. No runtime, conversion, installation or launch. Metadata alone does not establish app compatibility.",
    check_vphone(CheckVm, HostRead) => "Check local vphone launcher and VM files. Optionally pass path for one VM directory. Read-only, no boot or downloads. Inspect ready, checks and phones. This cannot verify iOS startup.",
    device_catalog(Empty, HostRead) => "List all local Android SDK hardware profiles by family, installed system images, common Android versions and iPhone vphone presets.",
    android_images(AndroidImages, HostWrite) => "Query SDK Manager for available system images, including previews. Supply install with an exact system-images package only to download it. Does not accept licenses.",
    android_stats(Empty, Passive) => "Read Android guest memory, CPU, uptime, processes and display without waking a paused session.",
    android_action(AndroidAction, CheckedAction) => "Control an Android session. Use action=list for per-device controls and each action's inputSchema. Supply arguments matching that schema (for gps, latitude and longitude as numbers) or the legacy value string, never both. Discovery does not wake a paused device. On managed Windows emulators, trim_memory requests a one-time working set trim after warm-up. It takes no input and can cause page faults. It never wakes a paused device.",
    create_android_avd(NewAvd, HostWrite) => "Create an Android AVD. Choose device from device_catalog and either an installed package or api, api_minor, preview and variant. Use android_images to install a specialized image. Only downloads if requested.",
    delete_android_avd(AvdName, HostWrite) => "Delete an Android AVD by name.",
    clone_vphone(CloneVm, HostWrite) => "Clone a prepared vphone iOS VM (instant CoW snapshot on Btrfs) with a new vsock CID and optional iPhone screen profile.",
    start_android(Avd, Start) => "Boot an Android AVD. Set window for the native emulator controls, read_only for disposable instances. Optional options include gpu, cores, memory_mb, scale, audio, camera, vulkan and quick_boot. Use options.compact for high-density headless tests or options.low_ram for a cold boot with the emulator's low RAM setting. For compact Quick Boot, prepare one writable AVD, stop it cleanly and reuse matching settings with read_only copies.",
    start_ios(LocalIos, Start) => "Start local iOS. Use path for a prepared vphone VM. On Windows or Linux, disposable=true shares a powered-off template read-only and discards changes on stop. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Use x86sim for an existing x86Sim device by name on Linux or WSL2, or device/udid for Xcode Simulator on Mac. For source compatibility use isim with a preset like iphone15, then install and launch an isim-built .app. Choose one engine.",
    wait_ready(Ready, Action, matrix) => "Wait for vphoned and first-boot migration on iPhone. For Android, optionally set android to package_manager before installing, or foreground for a stable screen as well. Without android, Android startup checks suffice. Default 180s, max 5400s. Read-only and safe to repeat.",
    attach_android(Serial, Start) => "Reuse a running Android emulator or device by exact adb serial.",
    boot_vphone(Vm, Start) => "Boot a local vphone VM folder containing Disk.img. Omit port to allocate automatically. On Windows or Linux, disposable=true shares a powered-off template read-only. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Stop shuts down disposable instances and discards changes. Normal instances detach on stop.",
    attach_vphone(Endpoint, Start) => "Attach a running local vphone iOS VM by QMP Unix socket or loopback TCP, plus optional vphoned control (CID, vsock:CID on Linux, vsock port, tcp:/unix:).",
    connect_ios(Remote, Start) => "Use the configured Appium XCUITest server for a simulator or physical iPhone. For Windows/Linux iPhones with iOS 18+, prepare RemoteXPC and provide udid, platform_version and preinstalled_wda_bundle_id for the signed WebDriverAgent. Use distinct udid, wda_local_port and mjpeg_server_port values for parallel devices.",
    install(App, Action, matrix) => "Install a local Android APK, compatible IPA on vphone, x86Sim build (.app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz), or Appium app, or stage a trusted .app directory built with isim.",
    app_status(AppStatus, Passive) => "Check one installed app by exact Android package or x86Sim bundle id on a live session. Does not launch, install or resume. Returns installed, running when known, and optional Android main-process guest PSS or x86Sim process RSS in MiB. Paused devices return only id and paused. Android only, pass verify_apk_sha256 as 64 hex digits to compare one installed APK. apk_matches is omitted for split APKs and unavailable reads.",
    launch(Launch, Action, matrix) => "Launch an installed Android package or iOS bundle ID on the selected target.",
    reload_app(ReloadApp, Action) => "Fast app-testing loop: install APK/IPA, launch by package/bundle id, wait briefly, and return a screenshot in one call.",
    vphone_apps(Empty, Action) => "List installed iOS apps on a connected vphone instance via native vphoned.",
    vphone_unlock(Empty, Action) => "Unlock the iOS lock screen on a connected vphone instance via native vphoned.",
    vphone_trim_services(Empty, Action) => "Disable ~137 unused background iOS daemons (Siri, Find My, telemetry, ads) via native vphoned to cut RAM and CPU on next boot.",
    vphone_logs(VphoneLogs, Action) => "Collect live iOS unified logs for an app process via native Rust vphoned (ported from vphone-linux app-logs.py).",
    vphone_top(VphoneTop, Action) => "Profile live iOS guest CPU usage per process via native Rust vphoned (ported from vphone-linux guest-top.py).",
    pause_device(Empty, Passive) => "Pause a running Android emulator, vphone VM or x86Sim device.",
    resume_device(Empty, Action) => "Resume a paused Android emulator, vphone VM or x86Sim device.",
    pause_vphone(Empty, Passive) => "Pause a running vphone iOS VM via QMP stop (drops host CPU to 0% while idle).",
    resume_vphone(Empty, Action) => "Resume a paused vphone iOS VM via QMP cont.",
    screenshot(Empty, Action) => "Capture the current app/device as a PNG image.",
    tap(Tap, Action, matrix) => "Tap at screenshot pixel coordinates.",
    swipe(Swipe, Action, matrix) => "Drag from x,y to to_x,to_y. Coordinates use the same units as tap.",
    scroll_until(ScrollUntil, CheckedAction) => "Search visible snapshot rows for an exact selector before and after each swipe from x,y to to_x,to_y in screenshot pixels. Never taps. Stops on a match, a stationary screen, timeout, max_swipes or an observation error. Check found, reason, swipes and observation.element. No gesture is retried on error.",
    source(Empty, Action) => "Return the Android or Appium native UI hierarchy as XML.",
    snapshot(Snapshot, CheckedAction) => "Inspect visible controls. Optional selector filters exact id, label, value, role (case-insensitive), actionable and focused before pagination. Use the same filter with tap_element. Pass previous from the last tag to omit unchanged results. Default limit 80, max 250. Coordinates are screenshot pixels when available. bounds is [x, y, width, height] in those pixels.",
    type_text(Text, CheckedAction, matrix) => "Type into the focused field. Android supports printable ASCII with spaces. Appium accepts Unicode. vphone requires a guest supporting input.paste.",
    press_key(Key, CheckedAction, matrix) => "Press a device hardware/navigation key: home, back, recents, power, lock, volume_up, volume_down, enter, backspace.",
    logcat(Logs, Action) => "Read the latest Android logcat lines. Defaults to 80, capped at 1000.",
    device_logs(DeviceLogs, Action) => "Read the latest device or application logs for this session. Defaults to 80 lines, capped at 1000 and 64 KiB. Android logcat and Appium syslog can include other apps. Appium may consume buffered entries. vphone requires process and samples for two seconds.",
    tap_element(Element, CheckedAction, matrix(validate)) => "Tap by legacy exact label or by selector matching snapshot fields. Selector taps require coordinates and exactly one enabled match by default. Use occurrence (zero-based) or strict=false to select among duplicates. On vphone use label.",
    tap_and_observe(TapAndObserve, CheckedAction, matrix(validate)) => "Tap once by label, selector or x,y. With selector and a pinned session, if_tag requires the same fresh snapshot page and a match on that page. Without expect, wait for the page to change. With expect, wait for visible, absent, enabled or disabled with a snapshot filter, even outside the returned page. Returns tapped, changed, snapshot and, with expect, matched and observation. Never replay a tap after an observation_error. Default timeout_ms 3000, max 15000.",
    wait_for(Wait, CheckedAction, matrix(validate)) => "Wait for an exact label or use expect with one of visible, absent, enabled or disabled and a snapshot filter. Default timeout 10s. Poll at 100–500 ms or fixed poll_ms (50–5000). Android label waits also support stable_ms, actionable and focused. vphoned label waits use guest polling and a maximum 60s timeout.",
    stop(Empty, Passive) => "Close a session. Shut down disposable vphones and discard their changes. Attached devices and persistent vphones stay running. Shut down Android and x86Sim devices started by this session."
}
