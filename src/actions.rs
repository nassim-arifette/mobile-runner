use crate::{
    android::{self, Android},
    appium::Appium,
    isim::Isim,
    proc::output,
    snapshot::{self, Snapshot},
    vphone::{self, Vphone},
    x86sim::{self, X86Sim},
};
use anyhow::{bail, ensure, Context, Result};
use schemars::{schema_for, JsonSchema};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

macro_rules! params { ($name:ident { $($field:ident:$ty:ty),* }) => {
    #[derive(Deserialize,JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct $name { $(pub $field:$ty),* }
};}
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
    isim: Option<String>,
    /// Name of an existing x86Sim phone on Linux or in WSL2. Exclusive with other engines.
    x86sim: Option<String>,
    path: Option<String>,
    /// On Windows or Linux, start vphone from a powered-off template and discard changes on stop.
    /// Linux requires qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios.
    disposable: Option<bool>,
    port: Option<u16>,
    device: Option<String>,
    udid: Option<String>,
    wda_local_port: Option<u16>,
    mjpeg_server_port: Option<u16>,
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

enum Device {
    Android(Box<Android>),
    Isim(Box<Isim>),
    Remote(Appium),
    Vphone(Vphone),
    X86Sim(Box<X86Sim>),
}
pub enum Reply {
    Text(String),
    Image(Vec<u8>),
}
impl From<Value> for Reply {
    fn from(v: Value) -> Self {
        Self::Text(v.to_string())
    }
}
pub struct Runner {
    device: Option<Device>,
    last_active: Instant,
    installed_apps: std::collections::HashSet<String>,
}

enum WaitObservation {
    Xml(String),
    X86Sim(x86sim::WaitScreen),
}

/// One target's uninterrupted steps, under its session lock. A final wait
/// can supply the snapshot. Only Android can reuse a match for the next tap.
/// Never keep observations on Runner across agent calls.
pub(crate) struct MatrixRun<'a> {
    runner: &'a mut Runner,
    matched: Option<(String, WaitObservation)>,
}

impl<'a> MatrixRun<'a> {
    pub(crate) fn new(runner: &'a mut Runner) -> Self {
        Self {
            runner,
            matched: None,
        }
    }

    pub(crate) fn step(&mut self, name: &str, args: Value) -> Result<()> {
        let last = self.matched.take();
        let r = &mut self.runner;
        if name == "wait_for" && matches!(r.device, Some(Device::Android(_) | Device::X86Sim(_))) {
            let wait: Wait = serde_json::from_value(args).context("invalid tool arguments")?;
            r.resume_if_paused()?;
            let observation = r.await_label(&wait)?;
            r.last_active = Instant::now();
            self.matched = observation.map(|screen| (wait.label, screen));
            return Ok(());
        }
        match (name, last) {
            ("tap_element", Some((label, WaitObservation::Xml(xml)))) => {
                let element: Element =
                    serde_json::from_value(args).context("invalid tool arguments")?;
                if element.label == label {
                    let (x, y) = android::center(&xml, &label)?;
                    let Device::Android(device) = r.current()? else {
                        bail!("Android session changed during matrix")
                    };
                    device.tap(x, y)?;
                } else {
                    r.tap_element(element)?;
                }
                r.last_active = Instant::now();
                return Ok(());
            }
            ("tap_element", Some((label, WaitObservation::X86Sim(screen)))) => {
                let element: Element =
                    serde_json::from_value(args).context("invalid tool arguments")?;
                if element.label == label {
                    if let Some((x, y)) = screen.center(&label) {
                        let Device::X86Sim(device) = r.current()? else {
                            bail!("x86Sim session changed during matrix")
                        };
                        device.tap(x, y)?;
                    } else {
                        r.tap_element(element)?;
                    }
                } else {
                    r.tap_element(element)?;
                }
                r.last_active = Instant::now();
                return Ok(());
            }
            _ => {}
        }
        r.call(name, args)?;
        Ok(())
    }

    pub(crate) fn finish(self, options: &Snapshot) -> Result<Value> {
        match self.matched {
            Some((_, WaitObservation::Xml(xml))) => snapshot::xml(&xml, None, options),
            Some((_, WaitObservation::X86Sim(screen))) => screen.snapshot(options),
            None => self.runner.inspect(options),
        }
    }
}
impl Default for Runner {
    fn default() -> Self {
        Self {
            device: None,
            last_active: Instant::now(),
            installed_apps: std::collections::HashSet::new(),
        }
    }
}

macro_rules! catalog {
    ($( $name:ident ($args:ty) => $doc:literal ),+ $(,)?)=>{
        pub fn catalog()->Value {json!([$(json!({"name":stringify!($name),"description":$doc,"inputSchema":schema_for!($args)})),+])}
        impl Runner {pub fn call(&mut self,name:&str,args:Value)->Result<Reply>{
            let interactive = !matches!(name, "pause_device" | "pause_vphone" | "stop" | "devices" | "device_catalog" | "list_x86sim" | "check_x86sim" | "inspect_x86sim" | "check_vphone" | "create_android_avd" | "delete_android_avd" | "clone_vphone");
            if interactive {
                self.resume_if_paused()?;
            }
            let result = match name {$(stringify!($name)=>self.$name(serde_json::from_value::<$args>(args).context("invalid tool arguments")?),)+
                _=>bail!("unknown tool: {name}")};
            // A cold boot can take longer than the idle timeout.
            if interactive {
                self.last_active = Instant::now();
            }
            result
        }}
    }
}
catalog! {
    devices(Empty)=>"Discover Android serials, installed Android AVDs, local vphone VMs, and configured iOS backends.",
    list_x86sim(Empty)=>"List phones in the configured local x86Sim installation on Linux or Windows with WSL2. Does not boot a device.",
    check_x86sim(Empty)=>"Check the configured x86Sim host and runtime prerequisites on Linux or Windows with WSL2. Does not start a phone. Inspect ready and individual checks.",
    inspect_x86sim(App)=>"Inspect metadata for a trusted local iOS build with x86Sim on Linux or WSL2. Accepts .app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz. No runtime, conversion, installation or launch. Metadata alone does not establish app compatibility.",
    check_vphone(CheckVm)=>"Check local vphone launcher and VM files. Optionally pass path for one VM directory. Read-only, no boot or downloads. Inspect ready, checks and phones. This cannot verify iOS startup.",
    device_catalog(Empty)=>"List available Android phone/tablet hardware profiles, installed/downloadable Android versions, and iPhone vphone presets.",
    create_android_avd(NewAvd)=>"Create an Android AVD. Choose api, api_minor, preview and variant from device_catalog. Android 17 QPR2 uses api 37, api_minor 2 and google_apis_ps16k (4 GiB minimum). Android 18 Beta 1 requires api 38 and preview beta1. Only downloads if requested.",
    delete_android_avd(AvdName)=>"Delete an Android AVD by name.",
    clone_vphone(CloneVm)=>"Clone a prepared vphone iOS VM (instant CoW snapshot on Btrfs) with a new vsock CID and optional iPhone screen profile.",
    start_android(Avd)=>"Boot an Android AVD and wait until ready. Pass read_only: true to launch additional concurrent instances of the same AVD.",
    start_ios(LocalIos)=>"Start local iOS. Use path for a prepared vphone VM. On Windows or Linux, disposable=true shares a powered-off template read-only and discards changes on stop. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Use x86sim for an existing x86Sim phone by name on Linux or WSL2, or device/udid for Xcode Simulator on Mac. For source compatibility use isim with a preset like iphone15, then install and launch an isim-built .app. Choose one engine.",
    wait_ready(Ready)=>"Wait for vphoned and first-boot migration on iPhone. For Android, optionally set android to package_manager before installing, or foreground for a stable screen as well. Without android, Android startup checks suffice. Default 180s, max 5400s. Read-only and safe to repeat.",
    attach_android(Serial)=>"Reuse a running Android emulator or device by exact adb serial.",
    boot_vphone(Vm)=>"Boot a local vphone VM folder containing Disk.img. Omit port to allocate automatically. On Windows or Linux, disposable=true shares a powered-off template read-only. Temporary copies on Linux need qemu-img, vphone QEMU with Unix or kernel vsock and the managed launcher from mobile-runner setup ios. Stop shuts down disposable instances and discards changes. Normal instances detach on stop.",
    attach_vphone(Endpoint)=>"Attach a running local vphone iOS VM by QMP Unix socket or loopback TCP, plus optional vphoned control (CID, vsock:CID on Linux, vsock port, tcp:/unix:).",
    connect_ios(Remote)=>"Use the configured Appium XCUITest server for a simulator or physical iPhone. For Windows/Linux iPhones with iOS 18+, prepare RemoteXPC and provide udid, platform_version and preinstalled_wda_bundle_id for the signed WebDriverAgent. Use distinct udid, wda_local_port and mjpeg_server_port values for parallel devices.",
    install(App)=>"Install a local Android APK, compatible IPA on vphone, x86Sim build (.app, .xcarchive, .ipa, .zip, .tar, .tar.gz or .tgz), or Appium app, or stage a trusted .app directory built with isim.",
    launch(Launch)=>"Launch an installed Android package or iOS bundle ID on the selected target.",
    reload_app(ReloadApp)=>"Fast app-testing loop: install APK/IPA, launch by package/bundle id, wait briefly, and return a screenshot in one call.",
    vphone_apps(Empty)=>"List installed iOS apps on a connected vphone instance via native vphoned.",
    vphone_unlock(Empty)=>"Unlock the iOS lock screen on a connected vphone instance via native vphoned.",
    vphone_trim_services(Empty)=>"Disable ~137 unused background iOS daemons (Siri, Find My, telemetry, ads) via native vphoned to cut RAM and CPU on next boot.",
    vphone_logs(VphoneLogs)=>"Collect live iOS unified logs for an app process via native Rust vphoned (ported from vphone-linux app-logs.py).",
    vphone_top(VphoneTop)=>"Profile live iOS guest CPU usage per process via native Rust vphoned (ported from vphone-linux guest-top.py).",
    pause_device(Empty)=>"Pause a running Android emulator, vphone iOS VM or x86Sim phone to drop idle CPU to ~0% and reclaim idle memory.",
    resume_device(Empty)=>"Resume a paused Android emulator, vphone iOS VM or x86Sim phone.",
    pause_vphone(Empty)=>"Pause a running vphone iOS VM via QMP stop (drops host CPU to 0% while idle).",
    resume_vphone(Empty)=>"Resume a paused vphone iOS VM via QMP cont.",
    screenshot(Empty)=>"Capture the current app/device as a PNG image.",
    tap(Tap)=>"Tap at screenshot pixel coordinates.",
    swipe(Swipe)=>"Drag from x,y to to_x,to_y. Coordinates use the same units as tap.",
    source(Empty)=>"Return the Android or Appium native UI hierarchy as XML.",
    snapshot(Snapshot)=>"Inspect the visible Android, iOS Simulator, x86Sim, isim or vphoned UI as compact JSON. Use tap_element with id or label. Pass previous from the last tag to omit unchanged results. Default limit 80, max 250. Coordinates when available are screenshot pixels. bounds, when known, is [x, y, width, height] in the same pixels.",
    type_text(Text)=>"Type into the focused field. Android supports printable ASCII with spaces. Appium accepts Unicode. vphone requires a guest supporting input.paste.",
    press_key(Key)=>"Press a device hardware/navigation key: home, back, recents, power, lock, volume_up, volume_down, enter, backspace.",
    logcat(Logs)=>"Read the latest Android logcat lines. Defaults to 80, capped at 1000.",
    device_logs(DeviceLogs)=>"Read the latest device or application logs for this session. Defaults to 80 lines, capped at 1000 and 64 KiB. Android logcat and Appium syslog can include other apps. Appium may consume buffered entries. vphone requires process and samples for two seconds.",
    tap_element(Element)=>"Tap first exact Android text, resource-id or content-desc, iOS Appium accessibility id, or vphoned label or identifier.",
    tap_and_observe(TapAndObserve)=>"Tap once by label or by x,y, then compare the visible UI page until it changes or timeout_ms (default 3000, max 15000). Pass snapshot.previous from a matching page to save the initial read. Returns tapped, changed and snapshot. An observation_error after a tap must not trigger a replay.",
    wait_for(Wait)=>"Wait for a visible label or identifier. Default timeout 10s. Android, Appium and x86Sim poll at 100–500 ms or fixed poll_ms (50–5000). On Android, stable_ms requires the same target and bounds across reads. Set actionable for an enabled click target or focused for input focus. vphoned uses guest polling and a maximum 60s timeout.",
    stop(Empty)=>"Close a session. Shut down disposable vphones and discard their changes. Attached devices and persistent vphones stay running. Shut down Android and x86Sim phones started by this session."
}

fn simulators(timeout: Duration) -> Result<Vec<Value>> {
    let bytes = output(
        std::process::Command::new("xcrun").args([
            "simctl",
            "list",
            "devices",
            "available",
            "--json",
        ]),
        timeout,
    )
    .context(
        "install Xcode, select its developer directory and install an iOS Simulator runtime",
    )?;
    let response: Value = serde_json::from_slice(&bytes)?;
    let runtimes = response["devices"]
        .as_object()
        .context("missing simctl devices")?;
    let mut list = Vec::new();
    for (runtime, devices) in runtimes {
        let Some(version) = runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-") else {
            continue;
        };
        for d in devices.as_array().into_iter().flatten() {
            if d["isAvailable"] != false && d["name"].is_string() && d["udid"].is_string() {
                list.push(json!({"device":d["name"],"udid":d["udid"],"state":d["state"],"version":version.replace('-',".")}));
            }
        }
    }
    Ok(list)
}

fn x86sim_phone() -> Option<String> {
    if cfg!(windows) || cfg!(target_os = "linux") {
        std::env::var("MOBILE_X86SIM_PHONE")
            .ok()
            .filter(|s| !s.trim().is_empty())
    } else {
        None
    }
}

pub fn doctor() -> Value {
    fn probe(result: Result<Vec<u8>>) -> Value {
        match result {
            Ok(v) => json!({"ok":true,"output":String::from_utf8_lossy(&v).trim()}),
            Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
        }
    }
    let launcher = vphone::find_launcher();
    let ios =
        cfg!(target_os = "macos").then(|| thread::spawn(|| simulators(Duration::from_secs(15))));
    let adb = thread::spawn(|| {
        probe(output(
            android::adb().args(["devices", "-l"]),
            Duration::from_secs(10),
        ))
    });
    let avds = probe(output(
        android::emulator().arg("-list-avds"),
        Duration::from_secs(10),
    ));
    let adb = adb.join().unwrap();
    let sims = ios.map(|t| t.join().unwrap()).unwrap_or_else(|| Ok(vec![]));
    let ios_error = sims.as_ref().err().map(|e| format!("{e:#}"));
    let vms = vphone::discover_vms();
    // Studio refreshes this frequently. Never start a WSL distribution or
    // run an AppImage as part of automatic discovery.
    let phone = x86sim_phone();
    json!({
        "host": {"os":std::env::consts::OS,"arch":std::env::consts::ARCH},
        "local_ios": if cfg!(target_os="macos") {"simulator"} else if phone.is_some() {"x86sim"} else {"vphone"},
         "isim_configured":crate::linux_engine::Engine::Isim.configured(),
        "x86sim_configured":crate::linux_engine::Engine::X86Sim.configured(),
        "x86sim_phone":phone,
        "ios_simulators": sims.unwrap_or_default(),
        "ios_simulator_error":ios_error,
        "adb": adb,
        "avds": avds,
        "running_avds": android::running_avds(adb["output"].as_str().unwrap_or_default()),
        "avd_details": android::discover_avds(avds["output"].as_str().unwrap_or_default()),
        "vphone_launcher": launcher.is_some(),
        "vphone_launcher_path": launcher,
        "vphone_vms": vms,
        "appium_configured": std::env::var_os("MOBILE_APPIUM_URL").is_some()
    })
}

impl Runner {
    fn type_text(&mut self, a: Text) -> Result<Reply> {
        let d = match self.current()? {
            Device::Remote(d) => {
                d.type_text(&a.text)?;
                return Ok(done());
            }
            Device::Vphone(d) => {
                d.paste(&a.text)?;
                return Ok(done());
            }
            Device::Isim(d) => {
                d.type_text(&a.text)?;
                return Ok(done());
            }
            Device::X86Sim(d) => {
                d.type_text(&a.text)?;
                return Ok(done());
            }
            Device::Android(d) => d,
        };
        ensure!(
            a.text.bytes().all(|b| matches!(b, 32..=126)) && !a.text.contains("%s"),
            "use printable ASCII without literal %s"
        );
        let quoted = format!("'{}'", a.text.replace('\'', "'\\''").replace(' ', "%s"));
        d.input_text(&a.text, &quoted)?;
        Ok(done())
    }
    fn press_key(&mut self, a: Key) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.key(&a.key)?,
            Device::Vphone(d) => d.key(&a.key)?,
            Device::Isim(d) => d.key(&a.key)?,
            Device::X86Sim(d) => d.key(&a.key)?,
            Device::Remote(d) => {
                let name = match a.key.as_str() {
                    "home" => "home",
                    "volume_up" => "volumeUp",
                    "volume_down" => "volumeDown",
                    _ => bail!("unsupported Appium key: {}", a.key),
                };
                d.mobile("pressButton", json!({"name": name}))?;
            }
        }
        Ok(done())
    }
    fn logcat(&mut self, a: Logs) -> Result<Reply> {
        let Device::Android(d) = self.current()? else {
            bail!("logcat requires Android")
        };
        Ok(Reply::Text(d.text(&[
            "logcat",
            "-d",
            "-t",
            &a.lines.unwrap_or(80).clamp(1, 1000).to_string(),
        ])?))
    }
    fn device_logs(&mut self, a: DeviceLogs) -> Result<Reply> {
        let log = self.recent_logs(a.lines.unwrap_or(80), a.process.as_deref())?;
        Ok(json!({"engine":self.engine(), "log":log}).into())
    }
    pub(crate) fn recent_logs(&mut self, lines: u16, process: Option<&str>) -> Result<String> {
        let lines = lines.clamp(1, 1000);
        let text = match self.current()? {
            Device::Android(d) => d.text(&["shell", "logcat", "-d", "-t", &lines.to_string()])?,
            Device::Isim(d) => d.logs(lines)?,
            Device::X86Sim(d) => d.logs(lines)?,
            Device::Remote(d) => d.syslog(lines)?,
            Device::Vphone(d) => {
                let process = process
                    .filter(|p| !p.trim().is_empty())
                    .context("provide the vphone process name to sample its logs")?;
                let data = d.app_logs(process, None, 2)?;
                data["lines"]
                    .as_array()
                    .context("missing vphone log lines")?
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        Ok(crate::evidence::tail(&text, usize::from(lines)).to_owned())
    }
    fn start_ios(&mut self, a: LocalIos) -> Result<Reply> {
        self.free()?;
        let simulator = a.device.is_some()
            || a.udid.is_some()
            || a.wda_local_port.is_some()
            || a.mjpeg_server_port.is_some();
        let vm = a.path.is_some() || a.port.is_some() || a.disposable.unwrap_or(false);
        if let Some(preset) = a.isim {
            ensure!(
                !simulator && !vm && a.x86sim.is_none(),
                "choose only one local iOS engine"
            );
            let session = Isim::start(&preset)?;
            self.device = Some(Device::Isim(Box::new(session)));
            return Ok(
                json!({"engine":"isim","local":true,"preset":preset,"screen_ready":false,
                "coordinates":"pixels","compatibility_layer":true})
                .into(),
            );
        }
        let default_phone = || {
            if simulator || vm {
                None
            } else {
                x86sim_phone()
            }
        };
        if let Some(phone) = a.x86sim.or_else(default_phone) {
            ensure!(
                !simulator && !vm,
                "choose x86sim, a vphone VM or a local Xcode simulator"
            );
            ensure!(!phone.trim().is_empty(), "x86Sim phone name required");
            let session = X86Sim::start(&phone)?;
            self.device = Some(Device::X86Sim(Box::new(session)));
            return Ok(
                json!({"engine":"x86Sim","local":true,"phone":phone,"coordinates":"pixels"}).into(),
            );
        }
        ensure!(
            !simulator || !vm,
            "choose a vphone VM or a local Xcode simulator"
        );
        if !simulator && (vm || !cfg!(target_os = "macos")) {
            let path = match a.path {
                Some(path) => path,
                None => {
                    let vms = vphone::discover_vms();
                    ensure!(!vms.is_empty(),"no prepared local iOS VM. Run setup ios, prepare Disk.img and set MOBILE_VPHONE_VMS or path");
                    ensure!(
                        vms.len() == 1,
                        "multiple iOS VMs. Choose a path from devices"
                    );
                    vms[0]["path"]
                        .as_str()
                        .context("invalid VM path")?
                        .to_owned()
                }
            };
            return self.boot_vphone(Vm {
                path,
                port: a.port,
                disposable: a.disposable,
            });
        }
        let (device, udid) =
            if let (Some(_), Some(name)) = (std::env::var_os("MOBILE_APPIUM_BIN"), &a.device) {
                (name.clone(), a.udid)
            } else {
                ensure!(
                cfg!(target_os = "macos"),
                "Xcode Simulator requires macOS. On Windows/Linux use start_ios with a vphone path"
            );
                // CoreSimulator can still be bringing up system services after
                // bootstatus reports success, especially on a cold CI runner.
                let sims = simulators(Duration::from_secs(90))?;
                let mut matching = sims.iter().filter(|s| {
                    a.device
                        .as_ref()
                        .is_none_or(|name| s["device"] == name.as_str())
                        && a.udid.as_ref().is_none_or(|id| s["udid"] == id.as_str())
                });
                let sim = matching.next().context(
                    "no matching iOS Simulator. Check devices and installed Xcode runtimes",
                )?;
                ensure!(
                    matching.next().is_none(),
                    "multiple iOS Simulators. Choose a udid from devices"
                );
                (
                    sim["device"].as_str().unwrap().to_owned(),
                    Some(sim["udid"].as_str().unwrap().to_owned()),
                )
            };
        // Reserved before the simulator boots, so no other target attaches it
        // meanwhile.
        if let Some(udid) = &udid {
            crate::fleet::reserve(&crate::fleet::udid_key(udid))?;
        }
        let d = Appium::start_local(
            &device,
            udid.as_deref(),
            a.wda_local_port,
            a.mjpeg_server_port,
        )?;
        let scale = d.scale;
        self.device = Some(Device::Remote(d));
        Ok(json!({"engine":"appium","local":true,"device":device,"udid":udid,"scale":scale,"coordinates":"pixels"}).into())
    }
    fn boot_vphone(&mut self, a: Vm) -> Result<Reply> {
        self.free()?;
        let disposable = a.disposable.unwrap_or(false);
        let (phone, port) = Vphone::boot(Path::new(&a.path), a.port, disposable)?;
        let (endpoint, control) = phone.endpoints(port);
        self.device = Some(Device::Vphone(phone));
        let mut reply =
            json!({"engine":"vphone","endpoint":endpoint,"control":control,"coordinates":"pixels"});
        if disposable {
            reply["disposable"] = json!(true);
        }
        Ok(reply.into())
    }
    pub fn screen_ready(&self) -> Option<bool> {
        match self.device.as_ref()? {
            Device::Isim(d) => Some(d.ready),
            _ => None,
        }
    }
    pub fn engine(&self) -> Option<&'static str> {
        self.device.as_ref().map(|d| match d {
            Device::Android(_) => "Android",
            Device::Vphone(_) => "vphone",
            Device::Remote(_) => "Appium",
            Device::Isim(_) => "isim",
            Device::X86Sim(_) => "x86Sim",
        })
    }
    pub fn detail(&self) -> Option<String> {
        self.device.as_ref().and_then(|d| match d {
            Device::Android(a) => {
                let s = a.info.summary();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
            Device::Vphone(v) => Some(match v.vm.as_ref().and_then(|vm| vm["summary"].as_str()) {
                Some(spec) => format!("iPhone · {spec}"),
                None => "iPhone · iOS (vphone)".to_string(),
            }),
            Device::Remote(_) => Some("iOS · Appium".to_string()),
            Device::Isim(d) => Some(format!("Compatibility · isim · {}", d.preset)),
            Device::X86Sim(d) => Some(format!("iOS · x86Sim · {}", d.phone)),
        })
    }
    pub fn is_disposable_vphone(&self) -> bool {
        matches!(&self.device, Some(Device::Vphone(v)) if v.is_disposable())
    }
    /// An Android device this runner did not start: `stop` disconnects it and
    /// leaves it running.
    pub fn attached_android(&self) -> bool {
        matches!(&self.device, Some(Device::Android(a)) if !a.is_owned())
    }
    /// Whether the device is gone for good: an Android emulator this runner
    /// started whose process has exited. The session can do nothing more.
    pub fn device_gone(&mut self) -> bool {
        match &mut self.device {
            Some(Device::Android(a)) => a.emulator_exited(),
            _ => false,
        }
    }
    /// A runner with an Android device, as a start or attach leaves it. No adb
    /// command runs while it exists or when it is dropped, if the device was
    /// attached or its emulator process has exited.
    #[cfg(test)]
    pub(crate) fn test_android(device: Android) -> Self {
        Self {
            device: Some(Device::Android(Box::new(device))),
            last_active: Instant::now(),
            installed_apps: std::collections::HashSet::new(),
        }
    }
    pub(crate) fn last_active(&self) -> Instant {
        self.last_active
    }
    #[cfg(test)]
    pub(crate) fn set_last_active(&mut self, at: Instant) {
        self.last_active = at;
    }
    pub fn profile_id(&self) -> Option<&str> {
        match self.device.as_ref()? {
            Device::Android(a) => a.info.avd.as_deref(),
            Device::Vphone(v) => v.vm.as_ref()?["path"].as_str(),
            Device::Isim(d) => Some(&d.preset),
            Device::X86Sim(d) => Some(&d.phone),
            Device::Remote(_) => None,
        }
    }
    pub fn is_paused(&self) -> bool {
        match self.device.as_ref() {
            Some(Device::Android(a)) => a.paused,
            Some(Device::Vphone(v)) => v.paused,
            Some(Device::X86Sim(x)) => x.paused,
            _ => false,
        }
    }
    pub fn resume_if_paused(&mut self) -> Result<()> {
        match self.device.as_mut() {
            Some(Device::Android(a)) if a.paused => a.resume(),
            Some(Device::Vphone(v)) if v.paused => v.resume(),
            Some(Device::X86Sim(x)) if x.paused => x.resume(),
            _ => Ok(()),
        }
    }
    /// Runs a read-only tool for an observer, such as an agent watching a
    /// device under manual control. It never resumes a paused device, and it
    /// does not count as activity, so the idle monitor still pauses on time.
    pub fn observe(&mut self, name: &str, args: Value) -> Result<Reply> {
        ensure!(!self.is_paused(), "the device is paused");
        let idle_since = self.last_active;
        let result = self.call(name, args);
        self.last_active = idle_since;
        result
    }
    pub fn pause_if_idle(&mut self, max_idle: Duration) -> bool {
        if self.is_paused() || self.last_active.elapsed() < max_idle {
            return false;
        }
        self.pause_for_budget()
    }
    /// Transparently pauses a running local emulator/simulator to reclaim RAM
    /// and VRAM for another slot in the active fleet budget.
    pub(crate) fn pause_for_budget(&mut self) -> bool {
        if self.is_paused() {
            return false;
        }
        match self.device.as_mut() {
            Some(Device::Android(a)) => a.pause().is_ok(),
            Some(Device::Vphone(v)) if !v.booting() => v.pause().is_ok(),
            Some(Device::X86Sim(x)) => x.pause().is_ok(),
            _ => false,
        }
    }
    fn pause_device(&mut self, _: Empty) -> Result<Reply> {
        match self.current()? {
            Device::Android(a) => a.pause()?,
            Device::Vphone(v) => v.pause()?,
            Device::X86Sim(x) => x.pause()?,
            Device::Remote(_) => bail!("pause_device is not supported on remote Appium"),
            Device::Isim(_) => bail!("pause is unavailable for isim"),
        }
        Ok(json!({"paused":true}).into())
    }
    fn resume_device(&mut self, _: Empty) -> Result<Reply> {
        self.last_active = Instant::now();
        match self.current()? {
            Device::Android(a) => a.resume()?,
            Device::Vphone(v) => v.resume()?,
            Device::X86Sim(x) => x.resume()?,
            Device::Remote(_) => bail!("resume_device is not supported on remote Appium"),
            Device::Isim(_) => bail!("resume is unavailable for isim"),
        }
        Ok(json!({"resumed":true}).into())
    }
    pub fn serial(&self) -> Option<String> {
        match self.device.as_ref() {
            Some(Device::Android(a)) => Some(a.serial.clone()),
            _ => None,
        }
    }
    fn attach_vphone(&mut self, a: Endpoint) -> Result<Reply> {
        self.free()?;
        let mut phone = Vphone::attach(&a.endpoint, a.control.clone())?;
        // A numeric Linux control endpoint is a guest CID. Only use an unambiguous match.
        if cfg!(target_os = "linux") {
            if let Some(cid) = a.control.and_then(|s| s.trim().parse::<u32>().ok()) {
                let mut matches = vphone::discover_vms()
                    .into_iter()
                    .filter(|vm| vm["cid"] == cid);
                if let (Some(vm), None) = (matches.next(), matches.next()) {
                    phone.vm = Some(vm);
                }
            }
        }
        self.device = Some(Device::Vphone(phone));
        Ok(json!({"engine":"vphone","coordinates":"pixels"}).into())
    }
    fn vphone_apps(&mut self, _: Empty) -> Result<Reply> {
        let Device::Vphone(d) = self.current()? else {
            bail!("vphone_apps requires a vphone session")
        };
        Ok(d.list_apps()?.into())
    }
    fn pause_vphone(&mut self, _: Empty) -> Result<Reply> {
        match self.current()? {
            Device::Vphone(d) => {
                d.pause()?;
                Ok(json!({"paused":true}).into())
            }
            _ => bail!("pause_vphone requires a vphone target"),
        }
    }
    fn resume_vphone(&mut self, _: Empty) -> Result<Reply> {
        match self.current()? {
            Device::Vphone(d) => {
                d.resume()?;
                Ok(json!({"resumed":true}).into())
            }
            _ => bail!("resume_vphone requires a vphone target"),
        }
    }
    fn vphone_logs(&mut self, a: VphoneLogs) -> Result<Reply> {
        match self.current()? {
            Device::Vphone(d) => Ok(d
                .app_logs(&a.process, a.subsystem.as_deref(), a.seconds.unwrap_or(5))?
                .into()),
            _ => bail!("vphone_logs requires a vphone target"),
        }
    }
    fn vphone_top(&mut self, a: VphoneTop) -> Result<Reply> {
        match self.current()? {
            Device::Vphone(d) => Ok(d
                .guest_top(a.seconds.unwrap_or(3), a.top.unwrap_or(15))?
                .into()),
            _ => bail!("vphone_top requires a vphone target"),
        }
    }
    fn vphone_trim_services(&mut self, _: Empty) -> Result<Reply> {
        match self.current()? {
            Device::Vphone(d) => Ok(d.trim_services(true)?.into()),
            _ => bail!("vphone_trim_services requires a vphone target"),
        }
    }
    fn vphone_unlock(&mut self, _: Empty) -> Result<Reply> {
        let Device::Vphone(d) = self.current()? else {
            bail!("vphone_unlock requires a vphone session")
        };
        Ok(d.unlock()?.into())
    }
    fn free(&self) -> Result<()> {
        ensure!(self.device.is_none(), "session active; call stop first");
        Ok(())
    }
    fn current(&mut self) -> Result<&mut Device> {
        let d = self
            .device
            .as_mut()
            .context("start or attach a device first")?;
        if let Device::Android(a) = d {
            a.check()?;
        }
        Ok(d)
    }
    fn devices(&mut self, _: Empty) -> Result<Reply> {
        Ok(doctor().into())
    }
    fn list_x86sim(&mut self, _: Empty) -> Result<Reply> {
        Ok(x86sim::list_phones()?.into())
    }
    fn check_x86sim(&mut self, _: Empty) -> Result<Reply> {
        Ok(x86sim::check_host()?.into())
    }
    fn inspect_x86sim(&mut self, a: App) -> Result<Reply> {
        Ok(x86sim::inspect_build(Path::new(&a.path))?.into())
    }
    fn check_vphone(&mut self, a: CheckVm) -> Result<Reply> {
        let vm = a.path.as_deref().map(Path::new);
        Ok(crate::vphone_check::check_host(vm).into())
    }
    fn device_catalog(&mut self, _: Empty) -> Result<Reply> {
        Ok(json!({
            "android": android::catalog(),
            "iphone_presets": vphone::iphone_presets(),
            "vphone_vms": vphone::discover_vms()
        })
        .into())
    }
    fn create_android_avd(&mut self, a: NewAvd) -> Result<Reply> {
        let info = android::create_avd(
            &a.name,
            &a.device,
            a.api,
            a.api_minor.unwrap_or(0),
            a.preview.as_deref(),
            a.variant.as_deref(),
            a.download.unwrap_or(false),
        )?;
        Ok(json!({"created":true,"name":a.name,"info":info}).into())
    }
    fn delete_android_avd(&mut self, a: AvdName) -> Result<Reply> {
        android::delete_avd(&a.name)?;
        Ok(done())
    }
    fn clone_vphone(&mut self, a: CloneVm) -> Result<Reply> {
        let vm = vphone::clone_vm(Path::new(&a.source), &a.name, a.width, a.height)?;
        Ok(json!({"cloned":true,"vm":vm}).into())
    }
    fn start_android(&mut self, a: Avd) -> Result<Reply> {
        self.free()?;
        let d = Android::start(
            &a.avd,
            a.window.unwrap_or(false),
            a.read_only.unwrap_or(false),
        )?;
        let result = json!({"serial":d.serial,"owned":true,"info":d.info});
        self.device = Some(Device::Android(Box::new(d)));
        Ok(result.into())
    }
    fn attach_android(&mut self, a: Serial) -> Result<Reply> {
        self.free()?;
        self.device = Some(Device::Android(Box::new(Android::attach(a.serial)?)));
        Ok(json!({"attached":true}).into())
    }
    fn connect_ios(&mut self, a: Remote) -> Result<Reply> {
        self.free()?;
        let preinstalled = match (
            a.platform_version.as_deref(),
            a.preinstalled_wda_bundle_id.as_deref(),
        ) {
            (None, None) => None,
            (Some(version), Some(id)) => Some((version, id)),
            _ => bail!("provide both platform_version and preinstalled_wda_bundle_id"),
        };
        let d = Appium::start(
            &a.device,
            a.udid.as_deref(),
            a.bundle_id.as_deref(),
            a.app.as_deref(),
            a.wda_local_port,
            a.mjpeg_server_port,
            preinstalled,
        )?;
        let scale = d.scale;
        self.device = Some(Device::Remote(d));
        Ok(json!({"engine":"appium","coordinates":"pixels","scale":scale}).into())
    }
    fn install(&mut self, a: App) -> Result<Reply> {
        let path = Path::new(&a.path);
        let skip_cache = std::env::var("MOBILE_SKIP_INSTALLED_CACHE").as_deref() != Ok("0");
        let cache_key = if skip_cache
            && path.is_file()
            && matches!(
                self.device,
                Some(Device::Android(_) | Device::Vphone(_) | Device::X86Sim(_))
            ) {
            crate::hash::file_sha256(path).ok()
        } else {
            None
        };
        if let Some(sha) = &cache_key {
            if self.installed_apps.contains(sha) {
                return Ok(done());
            }
        }
        match self.current()? {
            Device::Android(d) => d.install(path)?,
            Device::Remote(d) => d.install(&a.path)?,
            Device::Vphone(d) => d.install(path)?,
            Device::Isim(d) => d.install(path)?,
            Device::X86Sim(d) => d.install(path)?,
        }
        if let Some(sha) = cache_key {
            self.installed_apps.insert(sha);
        }
        Ok(done())
    }
    fn reload_app(&mut self, a: ReloadApp) -> Result<Reply> {
        let _ = self.install(App { path: a.path })?;
        let _ = self.launch(Launch { id: a.id })?;
        let wait_ms = a.wait_ms.unwrap_or(800).min(10_000);
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms));
        }
        self.screenshot(Empty {})
    }
    fn launch(&mut self, a: Launch) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.launch(&a.id)?,
            Device::Remote(d) => d.launch(&a.id)?,
            Device::Vphone(d) => d.launch(&a.id)?,
            Device::Isim(d) => d.launch(&a.id)?,
            Device::X86Sim(d) => d.launch(&a.id)?,
        }
        Ok(done())
    }
    pub fn preview_since(
        &mut self,
        live: bool,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<crate::capture::Frame> {
        let frame = match self.current()? {
            Device::Android(d) => d.preview_capture(max_width, previous)?,
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.preview_capture(max_width, previous)?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                frame
            }
            Device::X86Sim(d) => d.preview_capture(max_width, previous)?,
            Device::Remote(d) => crate::capture::Frame::Png(d.screenshot()?),
            Device::Isim(d) => crate::capture::Frame::Png(d.screenshot()?),
        };
        // Only explicit live monitoring keeps a visible device awake.
        if live {
            self.last_active = Instant::now();
        }
        Ok(frame)
    }
    pub(crate) fn frame(&mut self) -> Result<crate::capture::Frame> {
        match self.current()? {
            Device::Android(d) => d.capture(),
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.capture()?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                Ok(frame)
            }
            Device::Remote(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
            Device::Isim(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
            Device::X86Sim(d) => Ok(crate::capture::Frame::Png(d.screenshot()?)),
        }
    }
    fn screenshot(&mut self, _: Empty) -> Result<Reply> {
        Ok(Reply::Image(self.frame()?.png()?))
    }
    fn tap(&mut self, a: Tap) -> Result<Reply> {
        let (x, y) = (a.x.into(), a.y.into());
        match self.current()? {
            Device::Android(d) => d.tap(x, y)?,
            Device::Vphone(d) => d.gesture(x, y, None)?,
            Device::Isim(d) => d.tap(x, y)?,
            Device::X86Sim(d) => d.tap(x, y)?,
            Device::Remote(d) => {
                d.mobile(
                    "tap",
                    json!({"x":f64::from(x)/d.scale,"y":f64::from(y)/d.scale}),
                )?;
            }
        }
        Ok(done())
    }
    fn swipe(&mut self, a: Swipe) -> Result<Reply> {
        let ms = a.duration_ms.unwrap_or(300);
        ensure!((20..=10000).contains(&ms), "duration must be 20..10000 ms");
        let (x, y, tx, ty) = (a.x.into(), a.y.into(), a.to_x.into(), a.to_y.into());
        match self.current()? {
            Device::Android(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::Vphone(d) => d.gesture(x, y, Some((tx, ty, ms)))?,
            Device::Isim(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::X86Sim(d) => d.swipe(x, y, tx, ty, ms)?,
            Device::Remote(d) => {
                d.mobile(
                    "dragFromToForDuration",
                    json!({"fromX":f64::from(x)/d.scale,"fromY":f64::from(y)/d.scale,"toX":f64::from(tx)/d.scale,"toY":f64::from(ty)/d.scale,"duration":ms as f64/1000.0}),
                )?;
            }
        }
        Ok(done())
    }
    fn xml(&mut self) -> Result<String> {
        match self.current()? {
            Device::Android(d) => d.source(),
            Device::Remote(d) => d.source(),
            Device::Vphone(_) => bail!("use screenshot to inspect vphone"),
            Device::Isim(_) => bail!("use snapshot to inspect isim"),
            Device::X86Sim(_) => bail!("use snapshot to inspect x86Sim"),
        }
    }
    fn source(&mut self, _: Empty) -> Result<Reply> {
        let xml = self.xml()?;
        // wait_for and tap_element already parse the Android dump themselves.
        if matches!(self.device, Some(Device::Android(_))) {
            roxmltree::Document::parse(&xml).context("invalid UI hierarchy")?;
        }
        Ok(Reply::Text(xml))
    }
    pub fn inspect(&mut self, a: &Snapshot) -> Result<Value> {
        a.validate()?;
        self.resume_if_paused()?;
        let result = match self.current()? {
            Device::Android(d) => snapshot::xml(&d.source()?, None, a),
            Device::Remote(d) => snapshot::xml(&d.source()?, Some(d.scale), a),
            Device::Vphone(d) => snapshot::guest(d.ui_tree()?, a),
            Device::Isim(d) => d.snapshot(a),
            Device::X86Sim(d) => d.snapshot(a),
        };
        self.last_active = Instant::now();
        result
    }
    fn snapshot(&mut self, a: Snapshot) -> Result<Reply> {
        Ok(self.inspect(&a)?.into())
    }
    fn tap_element(&mut self, a: Element) -> Result<Reply> {
        ensure!(!a.label.is_empty(), "label cannot be empty");
        match self.current()? {
            Device::Android(d) => d.tap_element(&a.label)?,
            Device::Remote(d) => d.tap_label(&a.label)?,
            Device::Vphone(d) => d.tap_label(&a.label)?,
            Device::Isim(d) => d.tap_label(&a.label)?,
            Device::X86Sim(d) => d.tap_label(&a.label)?,
        }
        Ok(done())
    }
    fn tap_and_observe(&mut self, a: TapAndObserve) -> Result<Reply> {
        let timeout = a.timeout_ms.unwrap_or(3000);
        ensure!(timeout <= 15000, "timeout_ms must be 0–15000");
        let mut page = a.snapshot.unwrap_or_default();
        page.validate()?;
        enum Target {
            Label(Element),
            Coordinates(Tap),
        }
        let mut target = match (a.label, a.x, a.y) {
            (Some(label), None, None) if !label.trim().is_empty() => {
                Target::Label(Element { label })
            }
            (None, Some(x), Some(y)) => Target::Coordinates(Tap { x, y }),
            _ => bail!("supply either a non-empty label or both x and y"),
        };
        if let Some(tag) = &page.previous {
            ensure!(
                tag.len() == 16
                    && tag
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "use the tag returned by snapshot as previous"
            );
        } else {
            // Android resolves labels from the XML dump. Use the same dump
            // for the baseline and hit test, so no second device read is needed.
            let before =
                if let (Target::Label(element), Device::Android(d)) = (&target, self.current()?) {
                    let xml = d.source()?;
                    let (x, y) = android::center(&xml, &element.label)?;
                    target = Target::Coordinates(Tap {
                        x: x.try_into()?,
                        y: y.try_into()?,
                    });
                    snapshot::xml(&xml, None, &page)?
                } else {
                    self.inspect(&page)?
                };
            page.previous = Some(before["tag"].as_str().context("missing UI tag")?.to_owned());
        }
        match target {
            Target::Label(element) => self.tap_element(element)?,
            Target::Coordinates(coords) => self.tap(coords)?,
        };
        // Only reads may repeat. The response distinguishes an accepted tap
        // from the resulting UI change, including when a guest disconnects.
        let deadline = Instant::now() + Duration::from_millis(timeout.into());
        let mut interval = Duration::from_millis(100);
        loop {
            let result = match self.inspect(&page) {
                Ok(result) => result,
                Err(e) => {
                    return Ok(json!({"tapped":true,"observation_error":format!("{e:#}")}).into())
                }
            };
            let changed = result["unchanged"] != true;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if changed || remaining < interval {
                return Ok(json!({"tapped":true,"changed":changed,"snapshot":result}).into());
            }
            thread::sleep(interval);
            interval = (interval * 2).min(Duration::from_millis(500));
        }
    }
    fn wait_ready(&mut self, a: Ready) -> Result<Reply> {
        let timeout = Duration::from_millis(a.timeout_ms.unwrap_or(180_000).min(5_400_000).into());
        match (self.current()?, a.android) {
            (Device::Vphone(d), _) => d.wait_ready(timeout)?,
            (Device::Android(d), Some(mode)) => d.wait_ready(mode, timeout)?,
            _ => {}
        }
        Ok(done())
    }
    fn wait_for(&mut self, a: Wait) -> Result<Reply> {
        self.await_label(&a)?;
        Ok(done())
    }
    fn await_label(&mut self, a: &Wait) -> Result<Option<WaitObservation>> {
        ensure!(!a.label.is_empty(), "label cannot be empty");
        let timeout = Duration::from_millis(a.timeout_ms.unwrap_or(10000).min(120000).into());
        let stable = Duration::from_millis(a.stable_ms.unwrap_or_default().into());
        let actionable = a.actionable.unwrap_or_default();
        let focused = a.focused.unwrap_or_default();
        let check_target = actionable || focused || !stable.is_zero();
        if check_target {
            ensure!(
                matches!(self.current()?, Device::Android(_)),
                "stable_ms, actionable and focused require an Android target"
            );
            ensure!(
                stable.is_zero() || stable < timeout,
                "stable_ms must be less than the wait timeout"
            );
        }
        if let Device::Isim(d) = self.current()? {
            d.wait_for(&a.label, timeout, a.poll_ms)?;
            return Ok(None);
        }
        if let Device::X86Sim(d) = self.current()? {
            let screen = d.wait_for(&a.label, timeout, a.poll_ms)?;
            return Ok(Some(WaitObservation::X86Sim(screen)));
        }
        if let Device::Vphone(d) = self.current()? {
            ensure!(
                a.poll_ms.is_none(),
                "vphoned controls the poll interval. Omit poll_ms"
            );
            d.wait_for(&a.label, timeout)?;
            return Ok(None);
        }
        if !check_target {
            if let Device::Android(d) = self.current()? {
                if let Some(found_xml) = d.wait_for_fast(&a.label, timeout)? {
                    return match found_xml {
                        Some(xml) => Ok(Some(WaitObservation::Xml(xml))),
                        None => bail!("timed out waiting for {:?}", a.label),
                    };
                }
            }
        }
        let until = Instant::now() + timeout;
        let mut interval = a.poll_ms.unwrap_or(100).clamp(50, 5000);
        let mut stability = android::Stability::default();
        let timed_out = || {
            let mut conditions = Vec::new();
            if actionable {
                conditions.push("clickable".to_owned());
            }
            if focused {
                conditions.push("focused".to_owned());
            }
            if !stable.is_zero() {
                conditions.push(format!("stable for {} ms", stable.as_millis()));
            }
            let mut reason = format!("timed out waiting for {:?}", a.label);
            if !conditions.is_empty() {
                reason.push_str(" to be ");
                reason.push_str(&conditions.join(" and "));
            }
            anyhow::anyhow!(reason)
        };
        loop {
            let mut delay = Duration::from_millis(interval.into());
            let found = match self.current()? {
                Device::Remote(d) => d.visible_label(&a.label)?,
                _ => None,
            };
            if found == Some(true) {
                return Ok(None);
            }
            if found.is_none() {
                let (xml, interrupted) = match self.current()? {
                    Device::Android(d) => d.source_until(Some(until), true)?,
                    _ => (self.xml()?, false),
                };
                let doc = roxmltree::Document::parse(&xml)?;
                if check_target {
                    let now = Instant::now();
                    if let Some(elapsed) =
                        stability.observe(&doc, &a.label, actionable, focused, interrupted, now)
                    {
                        if elapsed >= stable && (timeout.is_zero() || now <= until) {
                            return Ok(Some(WaitObservation::Xml(xml)));
                        }
                        if a.poll_ms.is_none() {
                            delay = delay.min(stable.saturating_sub(elapsed));
                        }
                    }
                } else if doc.descendants().any(|n| {
                    n.attribute("visible") != Some("false")
                        && n.attribute("displayed") != Some("false")
                        && [
                            "text",
                            "content-desc",
                            "resource-id",
                            "label",
                            "name",
                            "value",
                        ]
                        .iter()
                        .any(|key| n.attribute(*key) == Some(a.label.as_str()))
                }) {
                    return Ok(Some(WaitObservation::Xml(xml)));
                }
            }
            let remaining = until
                .checked_duration_since(Instant::now())
                .ok_or_else(timed_out)?;
            thread::sleep(remaining.min(delay));
            if Instant::now() >= until {
                return Err(timed_out());
            }
            if a.poll_ms.is_none() {
                interval = (interval * 2).min(500);
            }
        }
    }
    pub fn close(&mut self) -> Result<()> {
        self.installed_apps.clear();
        match self.device.as_mut() {
            Some(Device::Vphone(v)) if v.is_disposable() => {
                let result = v.stop_disposable();
                self.device = None;
                return result;
            }
            Some(Device::Android(d)) => d.stop()?,
            Some(Device::Remote(d)) => d.close()?,
            Some(Device::Isim(d)) => {
                let result = d.stop();
                self.device = None;
                return result;
            }
            Some(Device::X86Sim(d)) => {
                // A failed acknowledgement must not retain the phone lock
                // or replay a shutdown when this runner gets dropped.
                let result = d.stop();
                self.device = None;
                return result;
            }
            _ => {}
        }
        self.device = None;
        Ok(())
    }
    fn stop(&mut self, _: Empty) -> Result<Reply> {
        self.close()?;
        Ok(done())
    }
}
impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
fn done() -> Reply {
    json!({"ok":true}).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observing_never_counts_as_activity() {
        let mut runner = Runner::default();
        let idle = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        runner.last_active = idle;
        // No device, so both fail, after the runner records the call or not.
        assert!(runner.observe("screenshot", json!({})).is_err());
        assert_eq!(runner.last_active, idle);
        assert!(runner.call("screenshot", json!({})).is_err());
        assert!(runner.last_active > idle);
    }
}
