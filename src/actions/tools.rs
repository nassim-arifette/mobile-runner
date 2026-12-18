//! Wire schemas, routing and handler registration for single-runner tools.
use super::{Reply, Runner};
use crate::{android, snapshot::Snapshot};
use anyhow::{bail, Context, Result};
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
params!(NewAvd {
    name: String,
    device: String,
    api: u32,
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
    read_only: Option<bool>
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
    /// Name of an existing x86Sim phone on Linux or in WSL2. Exclusive with other engines.
    pub(super) x86sim: Option<String>,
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
params!(ReloadApp { path: String, id: String, wait_ms: Option<u64> });
params!(VphoneLogs { process: String, subsystem: Option<String>, seconds: Option<u64> });
params!(VphoneTop { seconds: Option<u64>, top: Option<usize> });
params!(Tap { x: u16, y: u16 });
params!(Swipe {
    x: u16,
    y: u16,
    to_x: u16,
    to_y: u16,
    duration_ms: Option<u32>
});
params!(Element { label: String });
params!(TapAndObserve {
    label: Option<String>,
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
    label: String,
    timeout_ms: Option<u32>,
    poll_ms: Option<u32>,
    stable_ms: Option<u32>,
    actionable: Option<bool>,
    focused: Option<bool>
});

pub(super) fn decode<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).context("invalid tool arguments")
}

/// The catalog drives scheduling, slot creation and wake-up policy together.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToolKind {
    HostRead,
    HostWrite,
    Start,
    Passive,
    Action,
}

impl ToolKind {
    pub(crate) fn is_global(self) -> bool {
        matches!(self, Self::HostRead | Self::HostWrite)
    }

    fn wakes_device(self) -> bool {
        matches!(self, Self::Start | Self::Action)
    }
}

impl Runner {
    fn dispatch<T: DeserializeOwned>(
        &mut self,
        args: Value,
        interactive: bool,
        handler: fn(&mut Self, T) -> Result<Reply>,
    ) -> Result<Reply> {
        if interactive {
            self.resume_if_paused()?;
        }
        let result = handler(self, decode(args)?);
        if interactive {
            // A cold boot can take longer than the idle timeout.
            self.last_active = Instant::now();
        }
        result
    }
}

macro_rules! catalog {
    ($( $name:ident ($args:ty, $kind:ident) => $doc:literal ),+ $(,)?) => {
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
                        args, ToolKind::$kind.wakes_device(), Self::$name,
                    ),)+
                    _ => {
                        self.resume_if_paused()?;
                        bail!("unknown tool: {name}")
                    }
                }
            }
        }
    };
}

catalog! {
    devices(Empty, HostRead) => "Discover Android serials, installed Android AVDs, local vphone VMs, and configured iOS backends.",
    list_x86sim(Empty, HostRead) => "List phones in the configured local x86Sim installation on Linux or Windows with WSL2. Does not boot a device.",
    check_x86sim(Empty, HostRead) => "Check the configured x86Sim host and runtime prerequisites on Linux or Windows with WSL2. Does not start a phone. Inspect ready and individual checks.",
    inspect_x86sim(App, HostRead) => "Inspect metadata for a trusted local iOS build with x86Sim on Linux or WSL2. Accepts .app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz. No runtime, conversion, installation or launch. Metadata alone does not establish app compatibility.",
    check_vphone(CheckVm, HostRead) => "Check local vphone launcher and VM files. Optionally pass path for one VM directory. Read-only, no boot or downloads. Inspect ready, checks and phones. This cannot verify iOS startup.",
    device_catalog(Empty, HostRead) => "List available Android phone/tablet hardware profiles, installed/downloadable Android versions, and iPhone vphone presets.",
    create_android_avd(NewAvd, HostWrite) => "Create an Android AVD. Choose api, api_minor, preview and variant from device_catalog. Android 17 QPR2 uses api 37, api_minor 2 and google_apis_ps16k (4 GiB minimum). Android 18 Beta 1 requires api 38 and preview beta1. Only downloads if requested.",
    delete_android_avd(AvdName, HostWrite) => "Delete an Android AVD by name.",
    clone_vphone(CloneVm, HostWrite) => "Clone a prepared vphone iOS VM (instant CoW snapshot on Btrfs) with a new vsock CID and optional iPhone screen profile.",
    start_android(Avd, Start) => "Boot an Android AVD and wait until ready. Pass read_only: true to launch additional concurrent instances of the same AVD.",
    start_ios(LocalIos, Start) => "Start local iOS. Use path for a prepared vphone VM. On Windows or Linux, disposable=true shares a powered-off template read-only and discards changes on stop. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Use x86sim for an existing x86Sim phone by name on Linux or WSL2, or device/udid for Xcode Simulator on Mac. For source compatibility use isim with a preset like iphone15, then install and launch an isim-built .app. Choose one engine.",
    wait_ready(Ready, Action) => "Wait for vphoned and first-boot migration on iPhone. For Android, optionally set android to package_manager before installing, or foreground for a stable screen as well. Without android, Android startup checks suffice. Default 180s, max 5400s. Read-only and safe to repeat.",
    attach_android(Serial, Start) => "Reuse a running Android emulator or device by exact adb serial.",
    boot_vphone(Vm, Start) => "Boot a local vphone VM folder containing Disk.img. Omit port to allocate automatically. On Windows or Linux, disposable=true shares a powered-off template read-only. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Stop shuts down disposable instances and discards changes. Normal instances detach on stop.",
    attach_vphone(Endpoint, Start) => "Attach a running local vphone iOS VM by QMP Unix socket or loopback TCP, plus optional vphoned control (CID, vsock:CID on Linux, vsock port, tcp:/unix:).",
    connect_ios(Remote, Start) => "Use the configured Appium XCUITest server for a simulator or physical iPhone. For Windows/Linux iPhones with iOS 18+, prepare RemoteXPC and provide udid, platform_version and preinstalled_wda_bundle_id for the signed WebDriverAgent. Use distinct udid, wda_local_port and mjpeg_server_port values for parallel devices.",
    install(App, Action) => "Install a local Android APK, compatible IPA on vphone, x86Sim build (.app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz), or Appium app, or stage a trusted .app directory built with isim.",
    launch(Launch, Action) => "Launch an installed Android package or iOS bundle ID on the selected target.",
    reload_app(ReloadApp, Action) => "Fast app-testing loop: install APK/IPA, launch by package/bundle id, wait briefly, and return a screenshot in one call.",
    vphone_apps(Empty, Action) => "List installed iOS apps on a connected vphone instance via native vphoned.",
    vphone_unlock(Empty, Action) => "Unlock the iOS lock screen on a connected vphone instance via native vphoned.",
    vphone_trim_services(Empty, Action) => "Disable ~137 unused background iOS daemons (Siri, Find My, telemetry, ads) via native vphoned to cut RAM and CPU on next boot.",
    vphone_logs(VphoneLogs, Action) => "Collect live iOS unified logs for an app process via native Rust vphoned (ported from vphone-linux app-logs.py).",
    vphone_top(VphoneTop, Action) => "Profile live iOS guest CPU usage per process via native Rust vphoned (ported from vphone-linux guest-top.py).",
    pause_device(Empty, Passive) => "Pause a running Android emulator or vphone iOS VM to drop idle CPU to ~0%.",
    resume_device(Empty, Action) => "Resume a paused Android emulator or vphone iOS VM.",
    pause_vphone(Empty, Passive) => "Pause a running vphone iOS VM via QMP stop (drops host CPU to 0% while idle).",
    resume_vphone(Empty, Action) => "Resume a paused vphone iOS VM via QMP cont.",
    screenshot(Empty, Action) => "Capture the current app/device as a PNG image.",
    tap(Tap, Action) => "Tap at screenshot pixel coordinates.",
    swipe(Swipe, Action) => "Drag from x,y to to_x,to_y. Coordinates use the same units as tap.",
    source(Empty, Action) => "Return the Android or Appium native UI hierarchy as XML.",
    snapshot(Snapshot, Action) => "Inspect the visible Android, iOS Simulator, x86Sim, isim or vphoned UI as compact JSON. Use tap_element with id or label. Pass previous from the last tag to omit unchanged results. Default limit 80, max 250. Coordinates when available are screenshot pixels. bounds, when known, is [x, y, width, height] in the same pixels.",
    type_text(Text, Action) => "Type into the focused field. Android supports printable ASCII with spaces. Appium accepts Unicode. vphone requires a guest supporting input.paste.",
    press_key(Key, Action) => "Press a device hardware/navigation key: home, back, recents, power, lock, volume_up, volume_down, enter, backspace.",
    logcat(Logs, Action) => "Read the latest Android logcat lines. Defaults to 80, capped at 1000.",
    device_logs(DeviceLogs, Action) => "Read the latest device or application logs for this session. Defaults to 80 lines, capped at 1000 and 64 KiB. Android logcat and Appium syslog can include other apps. Appium may consume buffered entries. vphone requires process and samples for two seconds.",
    tap_element(Element, Action) => "Tap first exact Android text, resource-id or content-desc, iOS Appium accessibility id, or vphoned label or identifier.",
    tap_and_observe(TapAndObserve, Action) => "Tap once by label or by x,y, then compare the visible UI page until it changes or timeout_ms (default 3000, max 15000). Pass snapshot.previous from a matching page to save the initial read. Returns tapped, changed and snapshot. An observation_error after a tap must not trigger a replay.",
    wait_for(Wait, Action) => "Wait for a visible label or identifier. Default timeout 10s. Android, Appium and x86Sim poll at 100–500 ms or fixed poll_ms (50–5000). On Android, stable_ms requires the same target and bounds across reads. Set actionable for an enabled click target or focused for input focus. vphoned uses guest polling and a maximum 60s timeout.",
    stop(Empty, Passive) => "Close a session. Shut down disposable vphones and discard their changes. Attached devices and persistent vphones stay running. Shut down Android and x86Sim phones started by this session."
}
