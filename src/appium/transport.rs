//! WebDriver wire protocol, bounded response bodies and session URLs.
use crate::proc::LIMIT;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{borrow::Cow, io::Read, time::Duration};

pub(super) struct Session {
    http: ureq::Agent,
    url: String,
}

pub(super) fn valid_route_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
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

pub(super) fn checked(status: u16, v: Value) -> Result<Value> {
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

pub(super) fn value(status: u16, bytes: &[u8]) -> Result<Value> {
    checked(status, payload(bytes)?)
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

impl Session {
    pub(super) fn open(base: &str, caps: Value) -> Result<(Self, Value)> {
        let http = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(180))
            .redirects(0)
            .build();
        let url = format!("{}/session", base.trim_end_matches('/'));
        let mut request = http.post(&url);
        if let Some(timeout) = session_timeout(&caps) {
            request = request.timeout(timeout);
        }
        let (status, bytes) =
            response(request, Some(json!({"capabilities":{"alwaysMatch":caps}})))?;
        let v = value(status, &bytes)?;
        let id = v["sessionId"]
            .as_str()
            .context("missing Appium session id")?;
        ensure!(valid_route_id(id), "invalid Appium session id");
        let session = Self {
            http,
            url: format!("{url}/{id}"),
        };
        Ok((session, v))
    }

    // Only the callers with a specific WebDriver error to handle should
    // inspect a reply before checking its status.
    pub(super) fn post(
        &self,
        route: &str,
        body: Value,
        timeout: Option<Duration>,
    ) -> Result<(u16, Value)> {
        let mut request = self.http.post(&format!("{}{route}", self.url));
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let (status, bytes) = response(request, Some(body))?;
        Ok((status, payload(&bytes)?))
    }

    pub(super) fn call(&self, method: &str, route: &str, body: Option<Value>) -> Result<Value> {
        let (status, bytes) = response(
            self.http.request(method, &format!("{}{route}", self.url)),
            body,
        )?;
        value(status, &bytes)
    }

    pub(super) fn screenshot(&self) -> Result<Vec<u8>> {
        let (status, bytes) = response(self.http.get(&format!("{}/screenshot", self.url)), None)?;
        Ok(STANDARD.decode(text_response(status, &bytes)?.as_bytes())?)
    }
    pub(super) fn source(&self) -> Result<String> {
        let (status, bytes) = response(self.http.get(&format!("{}/source", self.url)), None)?;
        Ok(text_response(status, &bytes)?.into_owned())
    }

    pub(super) fn close(&self) -> Result<()> {
        let (status, bytes) = response(self.http.delete(&self.url), None)?;
        let data = payload(&bytes)?;
        if status != 404 || data["error"] != "invalid session id" {
            checked(status, data)?;
        }
        Ok(())
    }
}

// A cold Xcode build or preinstalled WDA can outlive the normal command timeout.
fn session_timeout(caps: &Value) -> Option<Duration> {
    let preinstalled = caps["appium:usePreinstalledWDA"] == true;
    let local = caps.get("appium:derivedDataPath").is_some();
    let headless_xctest =
        caps["appium:usePrebuiltWDA"] == true && caps["appium:isHeadless"] == true;
    if local && headless_xctest {
        return Some(Duration::from_secs(900));
    }
    let seconds = match (preinstalled, local) {
        (true, true) => 900,
        (true, false) => 600,
        (false, true) => 420,
        (false, false) => return None,
    };
    Some(Duration::from_secs(seconds))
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

    #[test]
    fn only_session_creation_extends_the_default_timeout() {
        for (local, preinstalled, expected) in [
            (false, false, None),
            (false, true, Some(600)),
            (true, false, Some(420)),
            (true, true, Some(900)),
        ] {
            let mut caps = json!({"appium:usePreinstalledWDA": preinstalled});
            if local {
                caps["appium:derivedDataPath"] = json!("local");
            }
            assert_eq!(session_timeout(&caps), expected.map(Duration::from_secs));
        }
        let mut caps = json!({"appium:usePrebuiltWDA":true, "appium:isHeadless":true});
        assert_eq!(session_timeout(&caps), None);
        caps["appium:derivedDataPath"] = json!("local");
        assert_eq!(session_timeout(&caps), Some(Duration::from_secs(900)));
        for key in ["appium:isHeadless", "appium:usePrebuiltWDA"] {
            let mut plain = caps.clone();
            plain[key] = json!(false);
            assert_eq!(session_timeout(&plain), Some(Duration::from_secs(420)));
        }
    }
}
