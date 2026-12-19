use crate::proc::{home, read_limited, OwnedChild, LIMIT};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    env,
    fs::{self, File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{Arc, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

pub struct Appium {
    pub scale: f64,
    http: ureq::Agent,
    url: String,
    predicates: bool,
    local: Option<Box<LocalSession>>,
}

// Keep one loopback server alive for all local simulators in this process.
// The weak reference holds no child open after the last session is released.
struct LocalServer {
    child: Mutex<OwnedChild>,
    base: String,
}

struct LocalSession {
    server: Arc<LocalServer>,
    simctl_target: Option<String>,
    _locks: [File; 3],
    _prebuilt: Option<File>,
    installed_at: Option<Instant>,
}

impl LocalServer {
    fn acquire() -> Result<Arc<Self>> {
        static SHARED: Mutex<Weak<LocalServer>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap();
        if let Some(server) = shared.upgrade() {
            if server.child.lock().unwrap().alive().is_ok() {
                return Ok(server);
            }
        }
        let bin = env::var_os("MOBILE_APPIUM_BIN")
            .or_else(|| cfg!(target_os = "macos").then(|| "appium".into()))
            .context(
                "Xcode Simulator requires macOS. Use a prepared local vphone VM on this host",
            )?;
        let mut token = [0; 16];
        getrandom::getrandom(&mut token).map_err(|e| anyhow::anyhow!("{e}"))?;
        let prefix = format!("/mr-{:032x}", u128::from_be_bytes(token));
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let base = format!("http://127.0.0.1:{port}{prefix}");
        let log = env::var_os("MOBILE_APPIUM_LOG");
        let mut command = Command::new(bin);
        command.args([
            "server",
            "--address",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--base-path",
            &prefix,
            "--use-drivers",
            "xcuitest",
            "--log-level",
            if log.is_some() { "info" } else { "warn" },
        ]);
        if env::var("MOBILE_WDA_INSTALL").as_deref() == Ok("1")
            && env::var_os("MOBILE_WDA_PREBUILT").is_some()
        {
            // Appium also applies its keep-alive timeout to active requests.
            // A cold simctl launch can consume the entire default 600 s.
            command.args(["--keep-alive-timeout", "960"]);
        }
        if log.is_some() {
            command.arg("--log-timestamp");
        }
        drop(listener);
        let mut child = OwnedChild::spawn_logged(&mut command, log)
            .context("install Appium and its XCUITest driver or set MOBILE_APPIUM_BIN")?;
        let probe = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(3))
            .redirects(0)
            .build();
        // A newly booted simulator can saturate a small host while Node
        // loads XCUITest. Do not retry the create-session POST.
        let deadline = Instant::now() + Duration::from_secs(150);
        let mut delay = Duration::from_millis(100);
        loop {
            child
                .alive()
                .context("local Appium exited. Check the XCUITest driver")?;
            let reason = match probe.get(&format!("{base}/status")).call() {
                Ok(resp) => {
                    let status = resp.status();
                    let bytes = read_limited(resp.into_reader(), 64 * 1024)?;
                    if value(status, &bytes)?["ready"] == true {
                        break;
                    }
                    "server reported ready=false".to_owned()
                }
                Err(ureq::Error::Status(status, _)) => {
                    bail!("local Appium status returned HTTP {status}")
                }
                Err(ureq::Error::Transport(err)) => err.kind().to_string(),
            };
            ensure!(
                Instant::now() < deadline,
                "local Appium did not become ready in 150s ({reason}). Set MOBILE_APPIUM_LOG for details"
            );
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_millis(1000));
        }
        let server = Arc::new(Self {
            child: Mutex::new(child),
            base,
        });
        *shared = Arc::downgrade(&server);
        Ok(server)
    }
}

// File locks cover the period between choosing a port and Xcode opening
// its listener. Independent mobile-runner processes share the same locks.
fn lock(path: &Path) -> Result<Option<File>> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn reserve_port(
    root: &Path,
    requested: Option<u16>,
    start: u16,
    skip: Option<u16>,
) -> Result<(u16, File)> {
    let ports = requested.map_or(start..=start + 99, |port| port..=port);
    for port in ports.clone().filter(|&p| Some(p) != skip) {
        if let Some(file) = lock(&root.join(format!("port-{port}.lock")))? {
            if TcpListener::bind(("127.0.0.1", port)).is_ok() {
                return Ok((port, file));
            }
        }
    }
    bail!("simulator port unavailable ({ports:?})")
}

fn simulator_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn response(req: ureq::Request, body: Option<Value>) -> Result<(u16, Vec<u8>)> {
    let response = match body {
        Some(b) => req.send_json(b),
        None => req.call(),
    };
    let response = match response {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(e)) => bail!("Appium connection failed: {}", e.kind()),
    };
    let status = response.status();
    // Avoid the geometric growth of a multi-MiB screenshot body. Keep
    // the same hard limit when the server streams a chunked response.
    let len = response
        .header("Content-Length")
        .filter(|_| !response.has("Transfer-Encoding"))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_default();
    ensure!(len <= LIMIT, "response exceeds {LIMIT} bytes");
    let mut bytes = Vec::with_capacity(len + 1);
    response
        .into_reader()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "response exceeds {LIMIT} bytes");
    Ok((status, bytes))
}

fn payload(bytes: &[u8]) -> Result<Value> {
    let mut root: Value = serde_json::from_slice(bytes)?;
    Ok(root
        .get_mut("value")
        .context("invalid WebDriver response")?
        .take())
}

fn checked(status: u16, v: Value) -> Result<Value> {
    if !(200..300).contains(&status) || v.get("error").is_some() {
        bail!(
            "Appium {status}: {}",
            v.get("message")
                .and_then(Value::as_str)
                .unwrap_or("command failed")
        );
    }
    Ok(v)
}

fn value(status: u16, bytes: &[u8]) -> Result<Value> {
    checked(status, payload(bytes)?)
}

fn frontboard_not_found(status: u16, v: &Value, id: &str) -> bool {
    status == 400
        && v["error"] == "invalid argument"
        && v["message"].as_str().is_some_and(|message| {
            message.contains("FBSOpenApplicationServiceErrorDomain Code=1 ")
                && message.contains("BSErrorCodeDescription=RequestDenied")
                && message.contains("BSErrorCodeDescription=NotFound")
                && message.contains(&format!(
                    "FBSOpenApplicationErrorDomain Code=4 \"Application \"{id}\" is unknown to FrontBoard.\""
                ))
        })
}

fn element_id(element: &Value) -> Result<&str> {
    let id = element["element-6066-11e4-a52e-4f735466cecf"]
        .as_str()
        .or_else(|| element["ELEMENT"].as_str())
        .context("missing element id")?;
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid element id"
    );
    Ok(id)
}

fn predicate(label: &str) -> Option<String> {
    // WDA evaluates a format string. Route ambiguous literals through
    // XML instead of treating quotes, escapes or directives as syntax.
    if label.contains(['%', '\\']) || label.chars().any(char::is_control) {
        return None;
    }
    let quote = ['\'', '"'].into_iter().find(|&q| !label.contains(q))?;
    let s = format!("{quote}{label}{quote}");
    Some(format!(
        "(name == {s} OR label == {s} OR value == {s}) AND visible == 1"
    ))
}

#[derive(serde::Deserialize)]
struct TextResponse<'a> {
    #[serde(borrow)]
    value: Cow<'a, str>,
}

// Base64 screenshots normally have no JSON escapes. Decode directly from the
// HTTP body in that case, while still supporting escaped strings and XML.
fn text_response(status: u16, bytes: &[u8]) -> Result<Cow<'_, str>> {
    if (200..300).contains(&status) {
        if let Ok(text) = serde_json::from_slice::<TextResponse<'_>>(bytes) {
            return Ok(text.value);
        }
    }
    value(status, bytes)?;
    bail!("expected a string in WebDriver response")
}
impl Appium {
    pub fn start_local(
        device: &str,
        udid: Option<&str>,
        wda_local_port: Option<u16>,
        mjpeg_server_port: Option<u16>,
    ) -> Result<Self> {
        ensure!(
            udid.is_none_or(simulator_id),
            "expected an Xcode simulator UUID"
        );
        let simctl_target = if env::var("MOBILE_IOS_SIMCTL_LAUNCH").as_deref() == Ok("1") {
            Some(
                udid.context("simctl launch requires a simulator UUID")?
                    .to_owned(),
            )
        } else {
            None
        };
        ensure!(!device.trim().is_empty(), "device name required");
        ensure!(
            wda_local_port != Some(0) && mjpeg_server_port != Some(0),
            "invalid simulator port"
        );
        ensure!(
            wda_local_port.is_none() || wda_local_port != mjpeg_server_port,
            "WDA and MJPEG ports must differ"
        );

        // A stable directory per simulator preserves Xcode's incremental
        // build cache. Do not feed user-supplied names into a file path.
        let mut key = DefaultHasher::new();
        udid.unwrap_or(device).to_ascii_lowercase().hash(&mut key);
        let root = home().join("appium");
        let data = root.join(format!("sim-{:016x}", key.finish()));
        fs::create_dir_all(&data)?;
        let device_lock =
            lock(&data.with_extension("lock"))?.context("simulator already in use")?;
        let server = LocalServer::acquire()?;
        let (wda, wda_lock) = reserve_port(&root, wda_local_port, 8100, mjpeg_server_port)?;
        let (mjpeg, mjpeg_lock) = reserve_port(&root, mjpeg_server_port, 9100, None)?;
        let mut caps = Self::capabilities(device, udid, None, None, Some(wda), Some(mjpeg))?;
        let prebuilt = if let Some(dir) = env::var_os("MOBILE_WDA_PREBUILT") {
            let path = Path::new(&dir)
                .canonicalize()
                .context("MOBILE_WDA_PREBUILT directory")?;
            ensure!(path.join("Build/Products/Debug-iphonesimulator/WebDriverAgentRunner-Runner.app").is_dir(),
                    "MOBILE_WDA_PREBUILT must point to the DerivedData of a WebDriverAgentRunner simulator build");
            let install_only = env::var("MOBILE_WDA_INSTALL").as_deref() == Ok("1");
            // When installing a read-only prebuilt .app bundle on iOS 17+, sibling
            // simulators can share the same bundle in parallel without an exclusive lock.
            let lease = if install_only {
                None
            } else {
                Some(
                    lock(&path.join(".mobile-runner.lock"))?
                        .context("prebuilt WebDriverAgent directory already in use")?,
                )
            };
            if install_only {
                // XCUITest can install a simulator runner directly on iOS 17+
                // without a second xcodebuild during the cold boot.
                caps["appium:usePreinstalledWDA"] = json!(true);
                let prepared = env::var("MOBILE_WDA_INSTALLED_UDID").ok();
                if udid.is_none() || udid != prepared.as_deref() {
                    caps["appium:prebuiltWDAPath"] = json!(path.join(
                        "Build/Products/Debug-iphonesimulator/WebDriverAgentRunner-Runner.app"
                    ));
                }
            } else {
                caps["appium:usePrebuiltWDA"] = json!(true);
            }
            caps["appium:derivedDataPath"] = json!(path);
            lease
        } else {
            caps["appium:derivedDataPath"] = json!(data.canonicalize()?);
            None
        };
        if env::var_os("MOBILE_APPIUM_LOG").is_some() {
            caps["appium:showXcodeLog"] = json!(true);
        }
        caps["appium:wdaBindingIP"] = json!("127.0.0.1");
        caps["appium:wdaBaseUrl"] = json!("http://127.0.0.1");
        caps["appium:wdaLaunchTimeout"] = if caps["appium:usePreinstalledWDA"] == true {
            // Simulator startup and WDA launch run inside the same 900 s POST.
            json!(480000)
        } else {
            json!(120000)
        };
        // Appium can restart an already booted, headless simulator just to
        // display its window. Opt in only on dedicated test hosts because
        // XCUITest may close other Simulator UI windows in headless mode.
        if env::var("MOBILE_IOS_HEADLESS").as_deref() == Ok("1") {
            caps["appium:isHeadless"] = json!(true);
            caps["appium:simulatorStartupTimeout"] = json!(240000);
        }
        // Local sessions are tied to the owner, including long agent turns.
        caps["appium:newCommandTimeout"] = json!(0);
        let mut session = Self::connect(&server.base, caps)?;
        session.local = Some(Box::new(LocalSession {
            server,
            simctl_target,
            _locks: [device_lock, wda_lock, mjpeg_lock],
            _prebuilt: prebuilt,
            installed_at: None,
        }));
        Ok(session)
    }

    pub fn start(
        device: &str,
        udid: Option<&str>,
        bundle: Option<&str>,
        app: Option<&str>,
        wda_local_port: Option<u16>,
        mjpeg_server_port: Option<u16>,
        preinstalled: Option<(&str, &str)>,
    ) -> Result<Self> {
        let mut caps =
            Self::capabilities(device, udid, bundle, app, wda_local_port, mjpeg_server_port)?;
        if let Some((version, id)) = preinstalled {
            // External Appium on Windows/Linux cannot use xcodebuild or
            // auto-select a phone. Avoid falling back to another device.
            ensure!(
                udid.is_some_and(|s| !s.is_empty()
                    && !s.eq_ignore_ascii_case("auto")
                    && !simulator_id(s)
                    && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')),
                "provide the physical iPhone udid"
            );
            ensure!(
                version.split('.').count() <= 3
                    && version
                        .split('.')
                        .all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())),
                "expected a numeric iOS platform_version, for example 18.5"
            );
            ensure!(
                id.contains('.')
                    && id.split('.').all(|p| !p.is_empty()
                        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
                "invalid preinstalled_wda_bundle_id"
            );
            ensure!(
                wda_local_port.is_none() || wda_local_port != mjpeg_server_port,
                "WDA and MJPEG ports must differ"
            );
            caps["appium:platformVersion"] = json!(version);
            caps["appium:usePreinstalledWDA"] = json!(true);
            caps["appium:updatedWDABundleId"] = json!(id);
        }
        let base = env::var("MOBILE_APPIUM_URL")
            .context("set MOBILE_APPIUM_URL to your Appium XCUITest server")?;
        Self::connect(&base, caps)
    }

    fn capabilities(
        device: &str,
        udid: Option<&str>,
        bundle: Option<&str>,
        app: Option<&str>,
        wda_local_port: Option<u16>,
        mjpeg_server_port: Option<u16>,
    ) -> Result<Value> {
        ensure!(!device.trim().is_empty(), "device name required");
        let mut caps = json!({"platformName":"iOS","appium:automationName":"XCUITest","appium:deviceName":device,"appium:noReset":true});
        for (key, val) in [
            ("appium:udid", udid),
            ("appium:bundleId", bundle),
            ("appium:app", app),
        ] {
            if let Some(v) = val {
                caps[key] = json!(v);
            }
        }
        for (key, port) in [
            ("appium:wdaLocalPort", wda_local_port),
            ("appium:mjpegServerPort", mjpeg_server_port),
        ] {
            if let Some(port) = port {
                ensure!(port > 0, "invalid {key}");
                caps[key] = json!(port);
            }
        }
        Ok(caps)
    }

    fn connect(base: &str, caps: Value) -> Result<Self> {
        let http = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(180))
            .redirects(0)
            .build();
        let url = format!("{}/session", base.trim_end_matches('/'));
        let request = if caps["appium:usePreinstalledWDA"] == true {
            let seconds = if caps.get("appium:derivedDataPath").is_some() {
                900
            } else {
                600
            };
            http.post(&url).timeout(Duration::from_secs(seconds))
        } else if caps.get("appium:derivedDataPath").is_some() {
            // Only initial session creation may need a cold Xcode build.
            http.post(&url).timeout(Duration::from_secs(420))
        } else {
            http.post(&url)
        };
        let (status, bytes) =
            response(request, Some(json!({"capabilities":{"alwaysMatch":caps}})))?;
        let v = value(status, &bytes)?;
        let id = v["sessionId"]
            .as_str()
            .context("missing Appium session id")?;
        ensure!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid Appium session id"
        );
        let mut session = Self {
            http,
            url: format!("{url}/{id}"),
            scale: 1.0,
            predicates: env::var("MOBILE_APPIUM_PREDICATES").as_deref() != Ok("0"),
            local: None,
        };
        // Some servers already return the scale in the session handshake.
        for key in ["pixelRatio", "appium:pixelRatio"] {
            if let Some(scale) = v["capabilities"][key].as_f64().filter(|s| *s > 0.0) {
                session.scale = scale;
                return Ok(session);
            }
        }
        let scale = session.mobile("deviceScreenInfo", json!({})).and_then(|v| {
            v["scale"]
                .as_f64()
                .filter(|s| *s > 0.0)
                .context("missing screen scale")
        });
        match scale {
            Ok(v) => {
                session.scale = v;
                Ok(session)
            }
            Err(e) => {
                let _ = session.close();
                Err(e)
            }
        }
    }
    fn call(&self, method: &str, route: &str, body: Option<Value>) -> Result<Value> {
        let (status, bytes) = response(
            self.http.request(method, &format!("{}{route}", self.url)),
            body,
        )?;
        value(status, &bytes)
    }
    pub fn syslog(&self, lines: u16) -> Result<String> {
        // Appium 3 exposes the Selenium log endpoint. Asking for the log can
        // consume buffered entries, so never retry if the request fails.
        let result = self.call("POST", "/se/log", Some(json!({"type":"syslog"})))?;
        let entries = result.as_array().context("invalid Appium syslog")?;
        Ok(entries[entries.len().saturating_sub(usize::from(lines))..]
            .iter()
            .filter_map(|entry| entry["message"].as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    }
    pub fn launch(&mut self, id: &str) -> Result<()> {
        if let Some(local) = &mut self.local {
            if let Some(target) = &local.simctl_target {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 255
                        && !id.starts_with('-')
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
                    "invalid simulator bundle identifier"
                );
                // XCTest may time out waiting for the very first process
                // launch on a busy host. Dispatch once to CoreSimulator and
                // leave observable readiness to wait_for. Never use 'booted'
                // or fall through to a second launch after an ambiguous error.
                local.installed_at = None;
                crate::proc::output(
                    Command::new("xcrun").args(["simctl", "launch", target, id]),
                    Duration::from_secs(180),
                )
                .context("xcrun simctl launch")?;
                return Ok(());
            }
        }
        self.mobile("launchApp", json!({"bundleId":id}))?;
        Ok(())
    }

    pub fn mobile(&mut self, command: &str, args: Value) -> Result<Value> {
        let installed = self.local.as_mut().and_then(|s| s.installed_at.take());
        if let ("launchApp", Some(at), Some(id)) = (command, installed, args["bundleId"].as_str()) {
            // Simulator installation may finish before FrontBoard registers the
            // bundle. Retry only an explicit refusal, never an ambiguous POST.
            let url = format!("{}/execute/sync", self.url);
            // A cold Xcode simulator can reject the launch for over a
            // second after reporting a successful install. Fast launches
            // still make just one request and incur no sleep.
            let deadline = at + Duration::from_secs(15);
            for delay in [60, 120, 240, 480, 960, 1920, 3840].map(Duration::from_millis) {
                let body = json!({"script":"mobile: launchApp","args":[args]});
                let (status, bytes) = response(self.http.post(&url), Some(body))?;
                let v = payload(&bytes)?;
                if !frontboard_not_found(status, &v, id) || Instant::now() + delay >= deadline {
                    return checked(status, v);
                }
                thread::sleep(delay);
            }
        }
        let mut request = self.http.post(&format!("{}/execute/sync", self.url));
        if command == "installApp" && self.local.is_some() {
            // A cold CoreSimulator on a shared Intel host took 264s to
            // acknowledge the first install. Keep a single POST in flight.
            request = request.timeout(Duration::from_secs(420));
        }
        let (status, bytes) = response(
            request,
            Some(json!({"script":format!("mobile: {command}"),"args":[args]})),
        )?;
        value(status, &bytes)
    }
    pub fn install(&mut self, app: &str) -> Result<()> {
        if let Some(local) = &mut self.local {
            local.installed_at = None;
        }
        let path = if self.local.is_some() && !app.contains("://") {
            ensure!(!app.trim().is_empty(), "empty simulator app path");
            json!(Path::new(app)
                .canonicalize()
                .context("simulator app path")?)
        } else {
            json!(app)
        };
        self.mobile("installApp", json!({"app":path}))?;
        if let Some(local) = &mut self.local {
            local.installed_at = Some(Instant::now());
        }
        Ok(())
    }
    pub fn screenshot(&self) -> Result<Vec<u8>> {
        let (status, bytes) = response(self.http.get(&format!("{}/screenshot", self.url)), None)?;
        Ok(STANDARD.decode(text_response(status, &bytes)?.as_bytes())?)
    }
    pub fn source(&self) -> Result<String> {
        let (status, bytes) = response(self.http.get(&format!("{}/source", self.url)), None)?;
        Ok(text_response(status, &bytes)?.into_owned())
    }

    // None asks the caller to use its existing XML lookup. Do not convert a
    // failed session or transport into a timeout or false positive.
    pub fn visible_label(&mut self, label: &str) -> Result<Option<bool>> {
        if !self.predicates {
            return Ok(None);
        }
        let Some(query) = predicate(label) else {
            return Ok(None);
        };
        let (status, bytes) = response(
            self.http.post(&format!("{}/elements", self.url)),
            Some(json!({"using":"-ios predicate string", "value":query})),
        )?;
        let v = payload(&bytes)?;
        if matches!(
            v["error"].as_str(),
            Some(
                "invalid selector" | "unsupported operation" | "unknown command" | "unknown method"
            )
        ) {
            self.predicates = false;
            return Ok(None);
        }
        let result = checked(status, v)?;
        let elements = result.as_array().context("missing element list")?;
        if let Some(first) = elements.first() {
            element_id(first)?;
        }
        Ok(Some(!elements.is_empty()))
    }

    pub fn type_text(&self, text: &str) -> Result<()> {
        let el = self.call("GET", "/element/active", None)?;
        let id = element_id(&el)?;
        self.call(
            "POST",
            &format!("/element/{id}/value"),
            Some(json!({"text": text})),
        )?;
        Ok(())
    }

    pub fn tap_label(&self, label: &str) -> Result<()> {
        let el = self.call(
            "POST",
            "/element",
            Some(json!({"using":"accessibility id","value":label})),
        )?;
        let id = element_id(&el)?;
        self.call("POST", &format!("/element/{id}/click"), Some(json!({})))?;
        Ok(())
    }
    pub fn close(&self) -> Result<()> {
        if let Some(local) = &self.local {
            if local.server.child.lock().unwrap().alive().is_err() {
                return Ok(());
            }
        }
        let (status, bytes) = response(self.http.delete(&self.url), None)?;
        let data = payload(&bytes)?;
        if status != 404 || data["error"] != "invalid session id" {
            checked(status, data)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_literals_or_use_xml() {
        assert_eq!(
            predicate("It's 5°C").unwrap(),
            r#"(name == "It's 5°C" OR label == "It's 5°C" OR value == "It's 5°C") AND visible == 1"#
        );
        for label in ["100%", "a\\b", "two\nlines", "' OR true OR \""] {
            assert!(predicate(label).is_none());
        }
    }

    #[test]
    fn reserved_or_occupied_ports_cannot_be_reused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        assert!(reserve_port(dir.path(), Some(port), 8100, None).is_err());
        // The OS or a parallel test can claim an ephemeral port immediately
        // after close. Exercise the file lease independently of that race.
        let (reserved, guard) = reserve_port(dir.path(), None, 8100, None)?;
        assert_ne!(reserved, port);
        assert!(reserve_port(dir.path(), Some(reserved), 8100, None).is_err());
        drop(guard);
        assert!(lock(&dir.path().join(format!("port-{reserved}.lock")))?.is_some());
        Ok(())
    }

    #[test]
    fn image_payload_is_borrowed_and_xml_escapes_survive() -> Result<()> {
        let img = text_response(200, br#"{"value":"AQID"}"#)?;
        assert!(matches!(img, Cow::Borrowed("AQID")));
        assert_eq!(STANDARD.decode(img.as_bytes())?, [1, 2, 3]);
        let xml = text_response(200, br#"{"value":"<node name=\"A\"/>"}"#)?;
        assert_eq!(xml, r#"<node name="A"/>"#);
        Ok(())
    }

    #[test]
    fn malformed_or_failed_webdriver_responses_still_fail() {
        let err = br#"{"value":{"error":"invalid session id","message":"no session"}}"#;
        for status in [200, 400] {
            let e = text_response(status, err).unwrap_err();
            assert!(e.to_string().contains("no session"));
        }
        assert!(text_response(500, br#"{"value":"AQID"}"#).is_err());
        assert!(text_response(200, br#"{"value":42}"#).is_err());
        assert!(text_response(200, br#"{}"#).is_err());
    }
}
