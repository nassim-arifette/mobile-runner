//! Process lifetime and exclusive simulator, derived data and port leases.
use super::{capabilities::simulator_id, transport::value, Appium};
use crate::proc::{home, read_limited, OwnedChild};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::{
    env,
    fs::{self, File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{Arc, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

// Keep one loopback server alive for all local simulators in this process.
// The weak reference holds no child open after the last session is released.
struct LocalServer {
    child: Mutex<OwnedChild>,
    base: String,
}

pub(super) struct LocalSession {
    server: Arc<LocalServer>,
    simctl_target: Option<String>,
    _locks: [File; 3],
    _prebuilt: Option<File>,
    pub(super) installed_at: Option<Instant>,
}

fn headless() -> bool {
    env::var("MOBILE_IOS_HEADLESS").as_deref() == Ok("1")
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
        if (headless() || env::var("MOBILE_WDA_INSTALL").as_deref() == Ok("1"))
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

impl LocalSession {
    pub(super) fn alive(&self) -> bool {
        self.server.child.lock().unwrap().alive().is_ok()
    }

    pub(super) fn launch_via_simctl(&mut self, id: &str) -> Result<bool> {
        let Some(target) = &self.simctl_target else {
            return Ok(false);
        };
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
        self.installed_at = None;
        crate::proc::output(
            Command::new("xcrun").args(["simctl", "launch", target, id]),
            Duration::from_secs(180),
        )
        .context("xcrun simctl launch")?;
        Ok(true)
    }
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
        let prebuilt = configure_wda(&mut caps, udid, &data)?;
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
}

fn configure_wda(
    caps: &mut serde_json::Value,
    udid: Option<&str>,
    data: &Path,
) -> Result<Option<File>> {
    const RUNNER: &str = "Build/Products/Debug-iphonesimulator/WebDriverAgentRunner-Runner.app";
    let prebuilt = if let Some(dir) = env::var_os("MOBILE_WDA_PREBUILT") {
        let path = Path::new(&dir)
            .canonicalize()
            .context("MOBILE_WDA_PREBUILT directory")?;
        ensure!(path.join(RUNNER).is_dir(),
                    "MOBILE_WDA_PREBUILT must point to the DerivedData of a WebDriverAgentRunner simulator build");
        let lease = if env::var("MOBILE_WDA_INSTALL").as_deref() == Ok("1") {
            // XCUITest can install a simulator runner directly on iOS 17+
            // without a second xcodebuild during the cold boot.
            caps["appium:usePreinstalledWDA"] = json!(true);
            let prepared = env::var("MOBILE_WDA_INSTALLED_UDID").ok();
            if udid.is_none() || udid != prepared.as_deref() {
                caps["appium:prebuiltWDAPath"] = json!(path.join(RUNNER));
            }
            // Direct installation reads an immutable runner. Each simulator
            // still owns its device and port leases.
            None
        } else {
            caps["appium:usePrebuiltWDA"] = json!(true);
            Some(
                lock(&path.join(".mobile-runner.lock"))?
                    .context("prebuilt WebDriverAgent directory already in use")?,
            )
        };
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
    let headless_xctest = headless() && prebuilt.is_some();
    if headless_xctest {
        // On a constrained host the first XCTest launch can still be
        // making progress when a shorter timeout would restart it.
        caps["appium:wdaStartupRetries"] = json!(1);
        caps["appium:skipLogCapture"] = json!(true);
    }
    caps["appium:wdaLaunchTimeout"] =
        if headless_xctest || caps["appium:usePreinstalledWDA"] == true {
            // Simulator startup and WDA launch run inside the same 900 s POST.
            json!(480000)
        } else {
            json!(120000)
        };
    // Appium can restart an already booted, headless simulator just to
    // display its window. Opt in only on dedicated test hosts because
    // XCUITest may close other Simulator UI windows in headless mode.
    if headless() {
        caps["appium:isHeadless"] = json!(true);
        caps["appium:simulatorStartupTimeout"] = json!(240000);
    }
    // Local sessions are tied to the owner, including long agent turns.
    caps["appium:newCommandTimeout"] = json!(0);
    Ok(prebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
