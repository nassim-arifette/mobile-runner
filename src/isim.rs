//! isim runs apps built against its independent SDK. A session owns private
//! app data and a single control FIFO, and never starts an Apple runtime.
use crate::linux_engine::{self, Engine, Installation};
use crate::{
    local_rpc::{self, Rpc},
    snapshot::{self, Snapshot},
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub struct Isim {
    rpc: Rpc,
    distro: Option<String>,
    pub preset: String,
    pub ready: bool,
    scale: Option<f64>,
}

struct Row<'a> {
    role: &'a str,
    id: &'a str,
    label: &'a str,
    value: &'a str,
    flags: &'a str,
    rect: [f64; 4],
}

impl<'a> Row<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut f = line.split('\t');
        let _level = f.next()?.parse::<u32>().ok()?;
        let role = f.next()?;
        let mut rect = [0.0_f64; 4];
        for n in &mut rect {
            *n = f.next()?.parse().ok()?;
            if !n.is_finite() {
                return None;
            }
        }
        let id = f.next()?;
        let label = f.next()?;
        let value = f.next()?;
        let _hint = f.next()?;
        let flags = f.next()?;
        let secure = role.to_ascii_lowercase().contains("secure");
        Some(Self {
            role,
            id,
            label: if secure { "" } else { label },
            value: if secure { "" } else { value },
            flags,
            rect,
        })
    }

    fn matches(&self, label: &str) -> bool {
        !label.is_empty() && [self.id, self.label, self.value].contains(&label)
    }

    fn center(&self) -> (f64, f64) {
        let [x, y, w, h] = self.rect;
        (x + w / 2., y + h / 2.)
    }

    fn element(&self, scale: f64) -> Option<Value> {
        let action = self.flags.contains('h')
            && !matches!(self.role, "application" | "window" | "other" | "staticText");
        let mut row = snapshot::element(
            self.role,
            self.id,
            self.label,
            self.value,
            action,
            self.role.to_ascii_lowercase().contains("secure"),
        )?;
        if self.flags.contains('s') {
            row["selected"] = json!(true);
        }
        let (x, y) = self.center();
        if x >= 0. && y >= 0. {
            row["x"] = json!((x * scale).round() as u32);
            row["y"] = json!((y * scale).round() as u32);
        }
        let [x, y, w, h] = self.rect;
        if let Some(bounds) = snapshot::pixel_bounds(x, y, w, h, scale) {
            row["bounds"] = json!(bounds);
        }
        Some(row)
    }
}

fn visible(tree: &str) -> impl Iterator<Item = Row<'_>> {
    let bounds = tree
        .lines()
        .next()
        .and_then(Row::parse)
        .map(|row| row.rect)
        .unwrap_or_default();
    tree.lines().filter_map(Row::parse).filter(move |r| {
        let [x, y, w, h] = r.rect;
        w > 0. && h > 0. && x + w > 0. && y + h > 0. && x < bounds[2] && y < bounds[3]
    })
}

fn safe_parameter(s: &str) -> Result<()> {
    ensure!(
        !s.is_empty() && !s.contains([';', '\\']) && !s.contains(char::is_control),
        "isim expects one non-empty command argument without separators"
    );
    Ok(())
}

impl Isim {
    pub fn start(preset: &str) -> Result<Self> {
        ensure!(
            cfg!(any(windows, target_os = "linux")),
            "isim requires Linux or WSL2"
        );
        ensure!(
            !preset.is_empty()
                && preset.len() <= 48
                && preset.bytes().all(|c| c.is_ascii_alphanumeric()),
            "expected an isim device preset, for example iphone15"
        );
        let Installation { bin, distro } = Engine::Isim.resolve()?;
        let mut command = linux_engine::command(distro.as_deref(), "python3")?;
        command.args([
            "-I",
            "-u",
            "-c",
            include_str!("isim_bridge.py"),
            &bin,
            preset,
        ]);
        let mut device = Self {
            rpc: Rpc::spawn(command)?,
            distro,
            preset: preset.into(),
            ready: false,
            scale: None,
        };
        device.call("init", json!({}))?;
        Ok(device)
    }
    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let result = self
            .rpc
            .request(method, params, Duration::from_secs(30))
            .with_context(|| format!("isim {method}"))?;
        if let Some(error) = result["error"].as_str() {
            bail!("isim {method}: {error}");
        }
        Ok(result)
    }
    pub fn install(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_dir()
                && path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("app")),
            "select a local .app directory compiled with the isim SDK"
        );
        let path = local_rpc::app_path(path, self.distro.as_deref())?;
        self.call("install", json!({"path":path}))?;
        self.ready = false;
        self.scale = None;
        Ok(())
    }
    pub fn launch(&mut self, id: &str) -> Result<()> {
        self.ready = false;
        self.scale = None;
        self.call("launch", json!({"id":id}))?;
        self.ready = true;
        Ok(())
    }
    /// Merged stdout and stderr of this session's latest app launch only.
    pub fn logs(&mut self, lines: u16) -> Result<String> {
        let mut result = self.call("logs", json!({"lines":lines.clamp(1, 1000)}))?;
        match result["logs"].take() {
            Value::String(text) => Ok(text),
            _ => bail!("invalid isim app output"),
        }
    }
    fn tree(&mut self) -> Result<String> {
        let mut result = self.call("read", json!({}))?;
        match result["tree"].take() {
            Value::String(s) if s.lines().next().and_then(Row::parse).is_some() => Ok(s),
            _ => bail!("invalid isim accessibility tree"),
        }
    }
    fn act(&mut self, cmd: String) -> Result<()> {
        safe_parameter(&cmd)?;
        self.call("act", json!({"command":cmd}))?;
        Ok(())
    }
    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        let reply = self.call("shot", json!({}))?;
        let bytes = STANDARD.decode(reply["png"].as_str().context("missing isim image")?)?;
        ensure!(
            bytes.len() >= 32
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && bytes.ends_with(b"IEND\xaeB\x60\x82"),
            "invalid isim screenshot"
        );
        Ok(bytes)
    }
    fn scale(&mut self, tree: &str) -> Result<f64> {
        if let Some(scale) = self.scale {
            return Ok(scale);
        }
        let png = self.screenshot()?;
        let width = u32::from_be_bytes(png[16..20].try_into()?) as f64;
        let app = tree
            .lines()
            .next()
            .and_then(Row::parse)
            .context("missing isim screen")?;
        let scale = width / app.rect[2];
        ensure!((0.5..=8.0).contains(&scale), "invalid isim pixel scale");
        self.scale = Some(scale);
        Ok(scale)
    }
    pub fn snapshot(&mut self, options: &Snapshot) -> Result<Value> {
        let tree = self.tree()?;
        let scale = self.scale(&tree)?;
        Ok(options.page(
            "isim",
            visible(&tree).filter_map(|row| row.element(scale)),
            false,
        ))
    }
    pub fn tap_label(&mut self, label: &str) -> Result<()> {
        let tree = self.tree()?;
        let mut matches = visible(&tree).filter(|r| r.matches(label) && r.flags.contains('h'));
        let row = matches
            .next()
            .context("no hittable isim element with this exact id or label")?;
        ensure!(
            matches.next().is_none(),
            "ambiguous isim label, use coordinates"
        );
        let (x, y) = row.center();
        self.act(format!("tap {x} {y}"))
    }
    pub fn tap(&mut self, x: i32, y: i32) -> Result<()> {
        let scale = match self.scale {
            Some(scale) => scale,
            None => {
                let tree = self.tree()?;
                self.scale(&tree)?
            }
        };
        self.act(format!("tap {} {}", x as f64 / scale, y as f64 / scale))
    }
    pub fn swipe(&mut self, x: i32, y: i32, tx: i32, ty: i32, ms: u32) -> Result<()> {
        let scale = match self.scale {
            Some(scale) => scale,
            None => {
                let tree = self.tree()?;
                self.scale(&tree)?
            }
        };
        let point = |v: i32| v as f64 / scale;
        self.act(format!(
            "drag {} {} {} {} {}",
            point(x),
            point(y),
            point(tx),
            point(ty),
            ms as f64 / 1000.
        ))
    }
    pub fn key(&mut self, key: &str) -> Result<()> {
        safe_parameter(key)?;
        match key {
            "home" | "activate" => self.act(key.into()),
            "enter" => self.act("key return".into()),
            _ => self.act(format!("key {key}")),
        }
    }
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        safe_parameter(text)?;
        self.act(format!("type {text}"))
    }
    pub fn wait_for(&mut self, label: &str, timeout: Duration, poll: Option<u32>) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let interval = Duration::from_millis(poll.unwrap_or(100).clamp(50, 5000).into());
        loop {
            if visible(&self.tree()?).any(|r| r.matches(label)) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "timed out waiting for {label:?}");
            thread::sleep(remaining.min(interval));
        }
    }
    pub fn stop(&mut self) -> Result<()> {
        self.call("stop", json!({}))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_to_visible_rows_and_uses_screenshot_pixels() {
        let tree="0\tapplication\t0\t0\t393\t852\tapp\tDemo\t\t\teh\t1\n1\tbutton\t1\t10\t8\t30\tgo\tGo\t\t\teh\n1\tbutton\t0\t900\t50\t10\thidden\tHidden\t\t\teh";
        assert_eq!(visible(tree).count(), 2);
        let button = visible(tree).nth(1).unwrap();
        assert!(button.matches("go") && !button.matches("g"));
        let row = button.element(2.).unwrap();
        assert_eq!(row["action"], true);
        assert_eq!(row["x"], 10);
        assert_eq!(row["y"], 50);
        assert_eq!(row["bounds"], json!([2, 20, 16, 60]));
        // A row that starts above the screen keeps only its visible part.
        let top = Row::parse("1\tbutton\t4\t-5\t10\t20\tup\tUp\t\t\teh").unwrap();
        assert_eq!(top.element(3.).unwrap()["bounds"], json!([12, 0, 30, 45]));
    }
    #[test]
    fn rejects_command_separators_and_redacts_secrets() {
        for text in ["", "a; quit", "a\nquit", "a\\", "\0"] {
            assert!(safe_parameter(text).is_err());
        }
        assert!(safe_parameter("Touch screen ✓").is_ok());
        let secret = Row::parse("1\tsecureTextField\t1\t1\t2\t2\tpin\tsecret\t1234\t\teh").unwrap();
        let row = secret.element(2.).unwrap();
        assert_eq!(row["secure"], true);
        assert!(!secret.matches("1234") && !row.to_string().contains("secret"));
    }
}
