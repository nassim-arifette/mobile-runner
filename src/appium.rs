use crate::proc::{read_limited, LIMIT};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{env, time::Duration};

pub struct Appium {
    pub scale: f64,
    http: ureq::Agent,
    url: String,
}
fn value(req: ureq::Request, body: Option<Value>) -> Result<Value> {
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
    let root: Value = serde_json::from_slice(&read_limited(response.into_reader(), LIMIT)?)?;
    let v = root.get("value").context("invalid WebDriver response")?;
    if status >= 400 || v.get("error").is_some() {
        bail!(
            "Appium {status}: {}",
            v.get("message")
                .and_then(Value::as_str)
                .unwrap_or("command failed")
        );
    }
    Ok(v.clone())
}
impl Appium {
    pub fn start(
        device: &str,
        udid: Option<&str>,
        bundle: Option<&str>,
        app: Option<&str>,
    ) -> Result<Self> {
        let base = env::var("MOBILE_APPIUM_URL")
            .context("set MOBILE_APPIUM_URL to your Appium XCUITest server")?;
        ensure!(!device.is_empty(), "device name required");
        let http = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(180))
            .redirects(0)
            .build();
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
        let url = format!("{}/session", base.trim_end_matches('/'));
        let v = value(
            http.post(&url),
            Some(json!({"capabilities":{"alwaysMatch":caps}})),
        )?;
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
        };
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
        value(
            self.http.request(method, &format!("{}{route}", self.url)),
            body,
        )
    }
    pub fn mobile(&self, command: &str, args: Value) -> Result<Value> {
        self.call(
            "POST",
            "/execute/sync",
            Some(json!({"script":format!("mobile: {command}"),"args":[args]})),
        )
    }
    pub fn screenshot(&self) -> Result<Vec<u8>> {
        let v = self.call("GET", "/screenshot", None)?;
        Ok(STANDARD.decode(v.as_str().context("expected screenshot")?)?)
    }
    pub fn source(&self) -> Result<String> {
        self.call("GET", "/source", None)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("invalid page source"))
    }
    pub fn tap_label(&self, label: &str) -> Result<()> {
        let el = self.call(
            "POST",
            "/element",
            Some(json!({"using":"accessibility id","value":label})),
        )?;
        let id = el["element-6066-11e4-a52e-4f735466cecf"]
            .as_str()
            .context("missing element id")?;
        ensure!(
            id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid element id"
        );
        self.call("POST", &format!("/element/{id}/click"), Some(json!({})))?;
        Ok(())
    }
    pub fn close(&self) -> Result<()> {
        self.call("DELETE", "", None)?;
        Ok(())
    }
}
