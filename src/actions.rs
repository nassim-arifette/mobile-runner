use crate::{
    android::{self, Android},
    appium::Appium,
    proc::output,
    vphone::{self, Vphone},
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
params!(App { path: String });
params!(Endpoint {
    endpoint: String,
    control: Option<String>
});
params!(Vm {
    path: String,
    port: Option<u16>
});
params!(Remote {
    device: String,
    udid: Option<String>,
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
params!(Text { text: String });
params!(Key { key: String });
params!(Logs { lines: Option<u16> });
params!(Wait {
    label: String,
    timeout_ms: Option<u32>,
    poll_ms: Option<u32>
});

enum Device {
    Android(Android),
    Remote(Appium),
    Vphone(Vphone),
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
}
impl Default for Runner {
    fn default() -> Self {
        Self {
            device: None,
            last_active: Instant::now(),
        }
    }
}

macro_rules! catalog {
    ($( $name:ident ($args:ty) => $doc:literal ),+ $(,)?)=>{
        pub fn catalog()->Value {json!([$(json!({"name":stringify!($name),"description":$doc,"inputSchema":schema_for!($args)})),+])}
        impl Runner {pub fn call(&mut self,name:&str,args:Value)->Result<Reply>{
            let interactive = !matches!(name, "pause_device" | "pause_vphone" | "stop" | "devices" | "device_catalog" | "create_android_avd" | "delete_android_avd" | "clone_vphone");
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
    device_catalog(Empty)=>"List available Android phone/tablet hardware profiles, installed/downloadable Android versions, and iPhone vphone presets.",
    create_android_avd(NewAvd)=>"Create a new Android AVD with a chosen phone model, Android API level, and image variant (auto-downloading if requested).",
    delete_android_avd(AvdName)=>"Delete an Android AVD by name.",
    clone_vphone(CloneVm)=>"Clone a prepared vphone iOS VM (instant CoW snapshot on Btrfs) with a new vsock CID and optional iPhone screen profile.",
    start_android(Avd)=>"Boot an Android AVD and wait until ready. Pass read_only: true to launch additional concurrent instances of the same AVD.",
    attach_android(Serial)=>"Reuse a running Android emulator or device by exact adb serial.",
    boot_vphone(Vm)=>"Boot a prepared local vphone iOS VM folder (containing Disk.img). Omit port to choose a free port starting at 4455. Detach with stop to keep it running.",
    attach_vphone(Endpoint)=>"Attach a running local vphone iOS VM by QMP Unix socket or loopback TCP, plus optional vphoned control (CID, vsock port, tcp:/unix:).",
    connect_ios(Remote)=>"Start an Appium XCUITest session for a remote macOS Simulator or physical iPhone. Use distinct udid, wda_local_port and mjpeg_server_port values for parallel devices.",
    install(App)=>"Install/update a local Android APK, a local iOS IPA on vphone (via native Rust vphoned), or an app on Appium.",
    launch(Launch)=>"Launch an installed Android package or iOS bundle ID on vphone or Appium.",
    reload_app(ReloadApp)=>"Fast app-testing loop: install APK/IPA, launch by package/bundle id, wait briefly, and return a screenshot in one call.",
    vphone_apps(Empty)=>"List installed iOS apps on a connected vphone instance via native vphoned.",
    vphone_unlock(Empty)=>"Unlock the iOS lock screen on a connected vphone instance via native vphoned.",
    vphone_trim_services(Empty)=>"Disable ~137 unused background iOS daemons (Siri, Find My, telemetry, ads) via native vphoned to cut RAM and CPU on next boot.",
    vphone_logs(VphoneLogs)=>"Collect live iOS unified logs for an app process via native Rust vphoned (ported from vphone-linux app-logs.py).",
    vphone_top(VphoneTop)=>"Profile live iOS guest CPU usage per process via native Rust vphoned (ported from vphone-linux guest-top.py).",
    pause_device(Empty)=>"Pause a running Android emulator or vphone iOS VM to drop idle CPU to ~0%.",
    resume_device(Empty)=>"Resume a paused Android emulator or vphone iOS VM.",
    pause_vphone(Empty)=>"Pause a running vphone iOS VM via QMP stop (drops host CPU to 0% while idle).",
    resume_vphone(Empty)=>"Resume a paused vphone iOS VM via QMP cont.",
    screenshot(Empty)=>"Capture the current app/device as a PNG image.",
    tap(Tap)=>"Tap at screenshot pixel coordinates.",
    swipe(Swipe)=>"Drag from x,y to to_x,to_y. Coordinates use the same units as tap.",
    source(Empty)=>"Return the Android or Appium native UI hierarchy as XML.",
    type_text(Text)=>"Type printable ASCII into the focused Android field. Spaces are supported.",
    press_key(Key)=>"Press a device hardware/navigation key: home, back, recents, power, lock, volume_up, volume_down, enter, backspace.",
    logcat(Logs)=>"Read the latest Android logcat lines. Defaults to 80, capped at 1000.",
    tap_element(Element)=>"Tap first exact Android text, resource-id or content-desc, or iOS Appium accessibility id.",
    wait_for(Wait)=>"Wait for an exact label or identifier in the Android or Appium hierarchy. Default timeout 10 seconds. Automatic polling backs off from 100 to 500 ms. Set poll_ms for a fixed interval (50–5000 ms).",
    stop(Empty)=>"End the session. An attached Android device or booted vphone VM remains running."
}

pub fn doctor() -> Value {
    fn probe(result: Result<Vec<u8>>) -> Value {
        match result {
            Ok(v) => json!({"ok":true,"output":String::from_utf8_lossy(&v).trim()}),
            Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
        }
    }
    let launcher = vphone::find_launcher();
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
    json!({
        "adb": adb,
        "avds": avds,
        "running_avds": android::running_avds(adb["output"].as_str().unwrap_or_default()),
        "avd_details": android::discover_avds(avds["output"].as_str().unwrap_or_default()),
        "vphone_launcher": launcher.is_some(),
        "vphone_launcher_path": launcher,
        "vphone_vms": vphone::discover_vms(),
        "appium_configured": std::env::var_os("MOBILE_APPIUM_URL").is_some()
    })
}

impl Runner {
    fn type_text(&mut self, a: Text) -> Result<Reply> {
        ensure!(
            a.text.bytes().all(|b| matches!(b, 32..=126)) && !a.text.contains("%s"),
            "use printable ASCII without literal %s"
        );
        let Device::Android(d) = self.current()? else {
            bail!("type_text requires Android")
        };
        let quoted = format!("'{}'", a.text.replace('\'', "'\\''").replace(' ', "%s"));
        d.text(&["shell", "input", "text", &quoted])?;
        Ok(done())
    }
    fn press_key(&mut self, a: Key) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.key(&a.key)?,
            Device::Vphone(d) => d.key(&a.key)?,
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
    fn boot_vphone(&mut self, a: Vm) -> Result<Reply> {
        self.free()?;
        let (phone, port) = Vphone::boot(Path::new(&a.path), a.port)?;
        self.device = Some(Device::Vphone(phone));
        let control = (u32::from(port) + u32::from(cfg!(windows))).to_string();
        Ok(json!({"engine":"vphone","endpoint":format!("tcp:127.0.0.1:{port}"),"control":control,"coordinates":"pixels"}).into())
    }
    pub fn engine(&self) -> Option<&'static str> {
        self.device.as_ref().map(|d| match d {
            Device::Android(_) => "Android",
            Device::Vphone(_) => "vphone",
            Device::Remote(_) => "Appium",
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
        })
    }
    pub fn profile_id(&self) -> Option<&str> {
        match self.device.as_ref()? {
            Device::Android(a) => a.info.avd.as_deref(),
            Device::Vphone(v) => v.vm.as_ref()?["path"].as_str(),
            Device::Remote(_) => None,
        }
    }
    pub fn is_paused(&self) -> bool {
        match self.device.as_ref() {
            Some(Device::Android(a)) => a.paused,
            Some(Device::Vphone(v)) => v.paused,
            _ => false,
        }
    }
    pub fn resume_if_paused(&mut self) -> Result<()> {
        match self.device.as_mut() {
            Some(Device::Android(a)) if a.paused => a.resume(),
            Some(Device::Vphone(v)) if v.paused => v.resume(),
            _ => Ok(()),
        }
    }
    pub fn pause_if_idle(&mut self, max_idle: Duration) -> bool {
        if self.is_paused() || self.last_active.elapsed() < max_idle {
            return false;
        }
        match self.device.as_mut() {
            Some(Device::Android(a)) => a.pause().is_ok(),
            Some(Device::Vphone(v)) if !v.booting() => v.pause().is_ok(),
            _ => false,
        }
    }
    fn pause_device(&mut self, _: Empty) -> Result<Reply> {
        match self.current()? {
            Device::Android(a) => a.pause()?,
            Device::Vphone(v) => v.pause()?,
            Device::Remote(_) => bail!("pause_device is not supported on remote Appium"),
        }
        Ok(json!({"paused":true}).into())
    }
    fn resume_device(&mut self, _: Empty) -> Result<Reply> {
        self.last_active = Instant::now();
        match self.current()? {
            Device::Android(a) => a.resume()?,
            Device::Vphone(v) => v.resume()?,
            Device::Remote(_) => bail!("resume_device is not supported on remote Appium"),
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
            a.variant.as_deref().unwrap_or("default"),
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
        self.device = Some(Device::Android(d));
        Ok(result.into())
    }
    fn attach_android(&mut self, a: Serial) -> Result<Reply> {
        self.free()?;
        self.device = Some(Device::Android(Android::attach(a.serial)?));
        Ok(json!({"attached":true}).into())
    }
    fn connect_ios(&mut self, a: Remote) -> Result<Reply> {
        self.free()?;
        let d = Appium::start(
            &a.device,
            a.udid.as_deref(),
            a.bundle_id.as_deref(),
            a.app.as_deref(),
            a.wda_local_port,
            a.mjpeg_server_port,
        )?;
        let scale = d.scale;
        self.device = Some(Device::Remote(d));
        Ok(json!({"engine":"appium","coordinates":"pixels","scale":scale}).into())
    }
    fn install(&mut self, a: App) -> Result<Reply> {
        match self.current()? {
            Device::Android(d) => d.install(Path::new(&a.path))?,
            Device::Remote(d) => {
                d.mobile("installApp", json!({"app":a.path}))?;
            }
            Device::Vphone(d) => d.install(Path::new(&a.path))?,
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
            Device::Remote(d) => {
                d.mobile("activateApp", json!({"bundleId":a.id}))?;
            }
            Device::Vphone(d) => d.launch(&a.id)?,
        }
        Ok(done())
    }
    pub fn preview(&mut self, live: bool) -> Result<crate::capture::Frame> {
        let frame = self.frame()?;
        // Only explicit live monitoring keeps a visible device awake.
        if live {
            self.last_active = Instant::now();
        }
        Ok(frame)
    }
    fn frame(&mut self) -> Result<crate::capture::Frame> {
        Ok(crate::capture::Frame::Png(match self.current()? {
            Device::Android(d) => d.screenshot()?,
            Device::Vphone(d) => {
                let booting = d.booting();
                let frame = d.capture()?;
                if booting && !d.booting() {
                    self.last_active = Instant::now();
                }
                return Ok(frame);
            }
            Device::Remote(d) => d.screenshot()?,
        }))
    }
    fn screenshot(&mut self, _: Empty) -> Result<Reply> {
        Ok(Reply::Image(self.frame()?.png()?))
    }
    fn tap(&mut self, a: Tap) -> Result<Reply> {
        let (x, y) = (a.x.into(), a.y.into());
        match self.current()? {
            Device::Android(d) => d.tap(x, y)?,
            Device::Vphone(d) => d.gesture(x, y, None)?,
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
    fn tap_element(&mut self, a: Element) -> Result<Reply> {
        ensure!(!a.label.is_empty(), "label cannot be empty");
        match self.current()? {
            Device::Android(d) => {
                let (x, y) = android::center(&d.source()?, &a.label)?;
                d.tap(x, y)?;
            }
            Device::Remote(d) => d.tap_label(&a.label)?,
            Device::Vphone(_) => bail!("use tap at pixel coordinates on vphone"),
        }
        Ok(done())
    }
    fn wait_for(&mut self, a: Wait) -> Result<Reply> {
        ensure!(!a.label.is_empty(), "label cannot be empty");
        let until = Instant::now()
            + Duration::from_millis(a.timeout_ms.unwrap_or(10000).min(120000).into());
        let mut interval = a.poll_ms.unwrap_or(100).clamp(50, 5000);
        loop {
            let xml = self.xml()?;
            let doc = roxmltree::Document::parse(&xml)?;
            if doc.descendants().any(|n| {
                n.attribute("visible") != Some("false")
                    && [
                        "text",
                        "content-desc",
                        "resource-id",
                        "label",
                        "name",
                        "value",
                    ]
                    .iter()
                    .any(|key| n.attribute(*key) == Some(&a.label))
            }) {
                return Ok(done());
            }
            drop(doc);
            drop(xml);
            let remaining = until.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "timed out waiting for {:?}", a.label);
            thread::sleep(remaining.min(Duration::from_millis(interval.into())));
            if a.poll_ms.is_none() {
                interval = (interval * 2).min(500);
            }
        }
    }
    pub fn close(&mut self) -> Result<()> {
        match self.device.as_mut() {
            Some(Device::Android(d)) => d.stop()?,
            Some(Device::Remote(d)) => d.close()?,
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
