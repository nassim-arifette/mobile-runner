//! Screen capture, touch coordinates and key routing for the current guest.

use super::Vphone;
use crate::capture;
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

fn position((w, h): (u32, u32), x: i32, y: i32, press: bool) -> Value {
    // QEMU validates every event before applying the ordered list, then
    // syncs once. Submit the first position and touch-down in one report.
    let pos = |axis, val: i32, max: u32| json!({"type": "abs", "data": {"axis": axis, "value": val as u64 * 32767 / max as u64}});
    if press {
        json!({"events": [pos("x", x, w), pos("y", y, h), {"type":"btn","data":{"button":"left","down":true}}]})
    } else {
        json!({"events": [pos("x", x, w), pos("y", y, h)]})
    }
}

impl Vphone {
    fn screendump(&mut self, format: &str) -> Result<tempfile::TempPath> {
        // Release tmpfs pages after reading, even on failure. Linux QEMU
        // guests themselves often share the same /dev/shm budget.
        let path =
            tempfile::TempPath::try_from_path(self.frames.path().join(format!("screen.{format}")))?;
        self.qmp
            .command("screendump", json!({"filename": &*path, "format": format}))?;
        Ok(path)
    }

    pub fn preview_capture(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<capture::Frame> {
        self.capture_display(Some((max_width, previous)))
    }

    pub fn capture(&mut self) -> Result<capture::Frame> {
        self.capture_display(None)
    }

    fn capture_display(
        &mut self,
        preview: Option<(Option<u32>, Option<&str>)>,
    ) -> Result<capture::Frame> {
        if let Some(vnc) = self.vnc.as_mut() {
            let (max_width, previous) = preview.unwrap_or_default();
            match vnc.grab(max_width, previous) {
                Ok(None) => return Ok(capture::Frame::Unchanged),
                Ok(Some(update)) => {
                    let super::vnc::VncFrame { w, h, rgb, tag } = update;
                    self.size = (w, h);
                    let frame = capture::Frame::Rgb { w, h, rgb };
                    if self.startup.needs_display() {
                        self.startup
                            .observe(frame.vphone_installing()?, Instant::now());
                    }
                    if preview.is_none() {
                        return Ok(frame);
                    }
                    return Ok(match frame.preview(max_width, None)? {
                        Some((_, png, native)) => capture::Frame::PreviewReady { tag, png, native },
                        None => capture::Frame::Unchanged,
                    });
                }
                // A failed read can leave a partial update on the wire. Retire
                // this display and continue on the independent QMP connection.
                Err(_) => self.vnc = None,
            }
        }

        // Move compression off QEMU's main loop. Large screens use the bounded PNG path.
        let (w, h) = self.size;
        if u64::from(w) * u64::from(h) < (crate::proc::LIMIT as u64 - 64) / 3 {
            if let Ok(bytes) = capture::read(&self.screendump("ppm")?) {
                let (w, h, _) = capture::ppm(&bytes)?;
                self.size = (w, h);
                let frame = capture::Frame::Ppm(bytes);
                if self.startup.needs_display() {
                    self.startup
                        .observe(frame.vphone_installing()?, Instant::now());
                }
                return Ok(frame);
            }
        }
        let bytes = capture::read(&self.screendump("png")?)?;
        let r = png::Decoder::new(bytes.as_slice()).read_info()?;
        self.size = (r.info().width, r.info().height);
        self.startup.observe(false, Instant::now());
        Ok(capture::Frame::Png(bytes))
    }

    fn validate_point(&self, x: i32, y: i32) -> Result<()> {
        let (w, h) = self.size;
        ensure!(
            x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h,
            "point outside vphone display"
        );
        Ok(())
    }

    pub fn gesture(&mut self, x: i32, y: i32, end: Option<(i32, i32, u32)>) -> Result<()> {
        // Reject an invalid swipe before it can touch the guest at all.
        self.validate_point(x, y)?;
        if let Some((tx, ty, _)) = end {
            self.validate_point(tx, ty)?;
        }
        let size = self.size;
        self.qmp.hold("left", position(size, x, y, true), |qmp| {
            if let Some((tx, ty, ms)) = end {
                crate::proc::swipe_steps(x, y, tx, ty, ms, |px, py| {
                    qmp.command("input-send-event", position(size, px, py, false))?;
                    Ok(())
                })?;
            } else {
                thread::sleep(Duration::from_millis(90));
            }
            Ok(())
        })
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        // Home works over QMP even when the guest daemon is still starting.
        if let Some(client) = &self.vphoned {
            let mapped = match key {
                "power" | "lock" => Some("power"),
                "volume_up" => Some("volume-up"),
                "volume_down" => Some("volume-down"),
                _ => None,
            };
            if let Some(btn) = mapped {
                // A failed reply can follow a successful toggle. Never replay
                // it as a QMP power key and undo the user's action.
                client.button(btn)?;
                return Ok(());
            }
        }
        if key == "home" {
            return self.qmp.hold(
                "middle",
                json!({"events": [{"type": "btn", "data": {"button": "middle", "down": true}}]}),
                |_| {
                    thread::sleep(Duration::from_millis(90));
                    Ok(())
                },
            );
        }
        let qcode = match key {
            "enter" => "ret",
            "backspace" => "backspace",
            "power" | "lock" => "power",
            _ => bail!("unsupported vphone key: {key}"),
        };
        self.qmp.command(
            "send-key",
            json!({"keys": [{"type": "qcode", "data": qcode}]}),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    #[test]
    fn qmp_screens_are_released_even_when_invalid() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("tcp:{}", listener.local_addr()?);
        let server = thread::spawn(move || -> Result<()> {
            let (socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut socket = BufReader::new(socket);
            writeln!(socket.get_mut(), "{}", json!({"QMP":{}}))?;
            for (i, name) in [
                "qmp_capabilities",
                "query-status",
                "screendump",
                "screendump",
            ]
            .iter()
            .enumerate()
            {
                let mut line = String::new();
                socket.read_line(&mut line)?;
                let packet: Value = serde_json::from_str(&line)?;
                assert_eq!(packet["execute"], *name);
                if *name == "screendump" {
                    let path = packet["arguments"]["filename"].as_str().unwrap();
                    let data = if i == 2 {
                        &b"P6\n2 1\n255\n123456"[..]
                    } else {
                        b"bad"
                    };
                    fs::write(path, data)?;
                }
                writeln!(
                    socket.get_mut(),
                    "{}",
                    json!({"return":{"status":"running"}})
                )?;
            }
            Ok(())
        });
        let mut phone = Vphone::attach(&endpoint, None)?;
        assert_eq!(phone.size, (2, 1));
        assert_eq!(fs::read_dir(phone.frames.path())?.count(), 0);
        assert!(phone.capture().is_err());
        assert_eq!(fs::read_dir(phone.frames.path())?.count(), 0);
        server.join().unwrap()?;
        Ok(())
    }
}
