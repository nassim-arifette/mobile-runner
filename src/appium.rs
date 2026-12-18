//! iOS driver backed by a remote Appium server or a managed local simulator.
mod capabilities;
mod local;
mod locators;
mod transport;

use anyhow::{ensure, Context, Result};
use local::LocalSession;
use serde_json::{json, Value};
use std::{
    env,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use transport::{checked, Session};

pub struct Appium {
    pub scale: f64,
    session: Session,
    predicates: bool,
    local: Option<Box<LocalSession>>,
}

impl Appium {
    fn connect(base: &str, caps: Value) -> Result<Self> {
        let (driver, v) = Session::open(base, caps)?;
        let mut session = Self {
            session: driver,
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

    pub fn syslog(&self, lines: u16) -> Result<String> {
        // Appium 3 exposes the Selenium log endpoint. Asking for the log can
        // consume buffered entries, so never retry if the request fails.
        let result = self
            .session
            .call("POST", "/se/log", Some(json!({"type":"syslog"})))?;
        let entries = result.as_array().context("invalid Appium syslog")?;
        Ok(entries[entries.len().saturating_sub(usize::from(lines))..]
            .iter()
            .filter_map(|entry| entry["message"].as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    pub fn launch(&mut self, id: &str) -> Result<()> {
        if let Some(local) = &mut self.local {
            if local.launch_via_simctl(id)? {
                return Ok(());
            }
        }
        self.mobile("launchApp", json!({"bundleId":id}))?;
        Ok(())
    }

    pub fn mobile(&mut self, command: &str, args: Value) -> Result<Value> {
        let installed = self.local.as_mut().and_then(|s| s.installed_at.take());
        if let ("launchApp", Some(at), Some(id)) = (command, installed, args["bundleId"].as_str()) {
            // Retry only an explicit FrontBoard refusal immediately after install.
            // Transport errors and ambiguous responses must never replay a launch.
            let deadline = at + Duration::from_secs(15);
            for delay in [60, 120, 240, 480, 960, 1920, 3840].map(Duration::from_millis) {
                let (status, value) = self.execute_mobile(command, &args)?;
                if !frontboard_not_found(status, &value, id) || Instant::now() + delay >= deadline {
                    return checked(status, value);
                }
                thread::sleep(delay);
            }
        }
        let (status, value) = self.execute_mobile(command, &args)?;
        checked(status, value)
    }

    fn execute_mobile(&self, command: &str, args: &Value) -> Result<(u16, Value)> {
        // A cold CoreSimulator can take several minutes to acknowledge an install.
        let timeout =
            (command == "installApp" && self.local.is_some()).then_some(Duration::from_secs(420));
        self.session.post(
            "/execute/sync",
            json!({"script":format!("mobile: {command}"),"args":[args]}),
            timeout,
        )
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
        self.session.screenshot()
    }

    pub fn source(&self) -> Result<String> {
        self.session.source()
    }

    pub fn close(&self) -> Result<()> {
        if self.local.as_ref().is_some_and(|local| !local.alive()) {
            return Ok(());
        }
        self.session.close()
    }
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
