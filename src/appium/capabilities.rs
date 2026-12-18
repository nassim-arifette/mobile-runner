//! Capability negotiation for remote phones and local simulators.
use super::Appium;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::env;

pub(super) fn simulator_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

impl Appium {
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

    pub(super) fn capabilities(
        device: &str,
        udid: Option<&str>,
        bundle: Option<&str>,
        app: Option<&str>,
        wda_local_port: Option<u16>,
        mjpeg_server_port: Option<u16>,
    ) -> Result<Value> {
        ensure!(!device.trim().is_empty(), "device name required");
        let mut caps = json!({
            "platformName": "iOS",
            "appium:automationName": "XCUITest",
            "appium:deviceName": device,
            "appium:noReset": true
        });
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_capabilities_are_omitted_unless_specified() -> Result<()> {
        let caps = Appium::capabilities("iPhone", None, None, None, Some(8222), None)?;
        assert_eq!(caps["appium:wdaLocalPort"], 8222);
        for key in [
            "appium:mjpegServerPort",
            "appium:app",
            "appium:bundleId",
            "appium:udid",
        ] {
            assert!(caps.get(key).is_none());
        }
        assert!(Appium::capabilities("iPhone", None, None, None, None, Some(0)).is_err());
        Ok(())
    }
}
