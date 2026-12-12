use crate::proc::{read_limited, LIMIT};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{borrow::Cow, env, time::Duration};

pub struct Appium {
    pub scale: f64,
    http: ureq::Agent,
    url: String,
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
    Ok((
        response.status(),
        read_limited(response.into_reader(), LIMIT)?,
    ))
}

fn value(status: u16, bytes: &[u8]) -> Result<Value> {
    let mut root: Value = serde_json::from_slice(bytes)?;
    let v = root
        .get_mut("value")
        .context("invalid WebDriver response")?;
    if status >= 400 || v.get("error").is_some() {
        bail!(
            "Appium {status}: {}",
            v.get("message")
                .and_then(Value::as_str)
                .unwrap_or("command failed")
        );
    }
    Ok(v.take())
}

#[derive(serde::Deserialize)]
struct TextResponse<'a> {
    #[serde(borrow)]
    value: Cow<'a, str>,
}

// Base64 screenshots normally have no JSON escapes. Decode directly from the
// HTTP body in that case, while still supporting escaped strings and XML.
fn text_response(status: u16, bytes: &[u8]) -> Result<Cow<'_, str>> {
    if status < 400 {
        if let Ok(text) = serde_json::from_slice::<TextResponse<'_>>(bytes) {
            return Ok(text.value);
        }
    }
    value(status, bytes)?;
    bail!("expected a string in WebDriver response")
}
impl Appium {
    pub fn start(
        device: &str,
        udid: Option<&str>,
        bundle: Option<&str>,
        app: Option<&str>,
        wda_local_port: Option<u16>,
        mjpeg_server_port: Option<u16>,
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
        for (key, port) in [
            ("appium:wdaLocalPort", wda_local_port),
            ("appium:mjpegServerPort", mjpeg_server_port),
        ] {
            if let Some(port) = port {
                ensure!(port > 0, "invalid {key}");
                caps[key] = json!(port);
            }
        }
        let url = format!("{}/session", base.trim_end_matches('/'));
        let (status, bytes) = response(
            http.post(&url),
            Some(json!({"capabilities":{"alwaysMatch":caps}})),
        )?;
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
        let (status, bytes) = response(
            self.http.request(method, &format!("{}{route}", self.url)),
            body,
        )?;
        value(status, &bytes)
    }
    pub fn mobile(&self, command: &str, args: Value) -> Result<Value> {
        self.call(
            "POST",
            "/execute/sync",
            Some(json!({"script":format!("mobile: {command}"),"args":[args]})),
        )
    }
    pub fn screenshot(&self) -> Result<Vec<u8>> {
        let (status, bytes) = response(self.http.get(&format!("{}/screenshot", self.url)), None)?;
        Ok(STANDARD.decode(text_response(status, &bytes)?.as_bytes())?)
    }
    pub fn source(&self) -> Result<String> {
        let (status, bytes) = response(self.http.get(&format!("{}/source", self.url)), None)?;
        Ok(text_response(status, &bytes)?.into_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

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
