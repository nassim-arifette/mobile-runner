//! Optional loopback RFB 3.8 screen capture. Input always goes through QMP.

use crate::proc::LIMIT;
use anyhow::{bail, ensure, Result};
use std::{
    io::{BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const READ_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) fn configured_address() -> Option<SocketAddr> {
    std::env::var("MOBILE_VPHONE_VNC").ok()?.trim().parse().ok()
}

fn frame_bytes(w: u32, h: u32) -> Result<usize> {
    let len = u64::from(w) * u64::from(h) * 3;
    ensure!(
        len > 0 && len <= LIMIT as u64 && w <= 8192 && h <= 8192,
        "invalid VNC geometry {w}x{h}"
    );
    Ok(len as usize)
}

pub(super) struct VncFrame {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
    pub tag: String,
}

pub(super) struct VncClient {
    stream: BufReader<TcpStream>,
    w: u32,
    h: u32,
    rgb: Vec<u8>,
    has_frame: bool,
    generation: u64,
    pending: bool,
}

impl VncClient {
    pub(super) fn connect(addr: SocketAddr, timeout: Duration) -> Result<Self> {
        ensure!(addr.ip().is_loopback(), "VNC endpoint must be loopback");
        let s = TcpStream::connect_timeout(&addr, timeout)?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(timeout))?;
        s.set_write_timeout(Some(timeout))?;
        let mut stream = BufReader::new(s);
        let mut ver = [0u8; 12];
        stream.read_exact(&mut ver)?;
        ensure!(
            &ver == b"RFB 003.008\n",
            "unexpected VNC greeting: {:?}",
            String::from_utf8_lossy(&ver)
        );
        stream.get_mut().write_all(b"RFB 003.008\n")?;
        stream.get_mut().flush()?;

        // Negotiate SecurityType::None (1).
        let mut count = [0u8; 1];
        stream.read_exact(&mut count)?;
        ensure!(count[0] > 0, "VNC server rejected handshake");
        let mut types = vec![0u8; usize::from(count[0])];
        stream.read_exact(&mut types)?;
        ensure!(
            types.contains(&1),
            "VNC server requires unsupported authentication"
        );
        stream.get_mut().write_all(&[1u8])?;
        stream.get_mut().flush()?;
        let mut sec_res = [0u8; 4];
        stream.read_exact(&mut sec_res)?;
        ensure!(u32::from_be_bytes(sec_res) == 0, "VNC security failed");

        // ClientInit (shared = 1) -> ServerInit.
        stream.get_mut().write_all(&[1u8])?;
        stream.get_mut().flush()?;
        let mut init = [0u8; 24];
        stream.read_exact(&mut init)?;
        let w = u32::from(u16::from_be_bytes([init[0], init[1]]));
        let h = u32::from(u16::from_be_bytes([init[2], init[3]]));
        let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
        let bytes = frame_bytes(w, h)?;
        ensure!(name_len <= 4096, "oversized VNC display name");
        let mut name = vec![0u8; name_len];
        stream.read_exact(&mut name)?;

        // SetPixelFormat: 32bpp true-color little-endian RGBX (R=0, G=8, B=16).
        let mut spf = [0u8; 20];
        spf[0] = 0; // SetPixelFormat
        spf[4] = 32; // bits-per-pixel
        spf[5] = 24; // depth
        spf[6] = 0; // little-endian
        spf[7] = 1; // true-colour
        spf[8..10].copy_from_slice(&255u16.to_be_bytes());
        spf[10..12].copy_from_slice(&255u16.to_be_bytes());
        spf[12..14].copy_from_slice(&255u16.to_be_bytes());
        spf[14] = 0; // red shift
        spf[15] = 8; // green shift
        spf[16] = 16; // blue shift
                      // Request Raw pixels and DesktopSize changes as the guest leaves firmware.
        let mut enc = [0u8; 12];
        enc[0] = 2; // SetEncodings
        enc[2..4].copy_from_slice(&2u16.to_be_bytes());
        enc[8..12].copy_from_slice(&(-223i32).to_be_bytes());
        stream.get_mut().write_all(&spf)?;
        stream.get_mut().write_all(&enc)?;
        stream.get_mut().flush()?;

        Ok(Self {
            stream,
            w,
            h,
            rgb: vec![0u8; bytes],
            pending: false,
            has_frame: false,
            generation: 0,
        })
    }

    // Incremental requests may wait indefinitely on a still display. After a
    // short poll timeout, continue waiting on the same request next time.
    fn request(&mut self) -> Result<()> {
        if !self.pending {
            let mut req = [0u8; 10];
            req[0] = 3;
            req[1] = u8::from(self.has_frame);
            req[6..8].copy_from_slice(&(self.w as u16).to_be_bytes());
            req[8..10].copy_from_slice(&(self.h as u16).to_be_bytes());
            self.stream.get_mut().write_all(&req)?;
            self.pending = true;
        }
        Ok(())
    }

    fn rectangles(&mut self, deadline: Instant) -> Result<()> {
        let mut hdr = [0u8; 3];
        self.stream.read_exact(&mut hdr)?;
        let rects = u16::from_be_bytes([hdr[1], hdr[2]]);
        ensure!(rects > 0 || self.has_frame, "empty initial VNC frame");
        let mut row_buf = Vec::new();
        let mut remaining = 2 * LIMIT;
        for i in 0..rects {
            ensure!(Instant::now() < deadline, "VNC frame read timed out");
            let mut rh = [0u8; 12];
            self.stream.read_exact(&mut rh)?;
            let x = u16::from_be_bytes([rh[0], rh[1]]) as usize;
            let y = u16::from_be_bytes([rh[2], rh[3]]) as usize;
            let w = u16::from_be_bytes([rh[4], rh[5]]) as usize;
            let h = u16::from_be_bytes([rh[6], rh[7]]) as usize;
            let encoding = i32::from_be_bytes([rh[8], rh[9], rh[10], rh[11]]);
            if encoding == -223 {
                ensure!(i + 1 == rects, "VNC resize must end the update");
                self.rgb = vec![0; frame_bytes(w as u32, h as u32)?];
                self.w = w as u32;
                self.h = h as u32;
                self.has_frame = false;
                return Ok(());
            }
            ensure!(encoding == 0, "unexpected VNC encoding {encoding}");
            ensure!(
                w > 0 && h > 0 && x + w <= self.w as usize && y + h <= self.h as usize,
                "VNC dirty rect out of bounds"
            );
            let bytes = w * h * 4;
            ensure!(bytes <= remaining, "oversized VNC update");
            remaining -= bytes;
            row_buf.resize(w * 4, 0);
            for row in y..y + h {
                ensure!(Instant::now() < deadline, "VNC row read timed out");
                self.stream.read_exact(&mut row_buf)?;
                let start = (row * self.w as usize + x) * 3;
                let (pixels, _) = self.rgb[start..start + w * 3].as_chunks_mut::<3>();
                for (out, pixel) in pixels.iter_mut().zip(row_buf.as_chunks::<4>().0) {
                    out.copy_from_slice(&pixel[..3]);
                }
            }
        }
        self.has_frame = true;
        if rects > 0 {
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    fn poll_update(&mut self) -> Result<()> {
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            self.request()?;
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "VNC display timed out");
            let wait = if self.has_frame {
                left.min(Duration::from_millis(30))
            } else {
                left
            };
            self.stream.get_ref().set_read_timeout(Some(wait))?;
            let mut msg_type = [0u8; 1];
            match self.stream.read_exact(&mut msg_type) {
                Ok(()) => {}
                Err(e)
                    if self.has_frame
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                {
                    return Ok(())
                }
                Err(e) => return Err(e.into()),
            }
            self.stream.get_ref().set_read_timeout(Some(left))?;
            match msg_type[0] {
                0 => {
                    self.pending = false;
                    self.rectangles(deadline)?;
                    if self.has_frame {
                        return Ok(());
                    }
                }
                1 => {
                    // Ignore the color map for true-color pixels.
                    let mut hdr = [0u8; 5];
                    self.stream.read_exact(&mut hdr)?;
                    let n = u16::from_be_bytes([hdr[3], hdr[4]]);
                    std::io::copy(
                        &mut self.stream.by_ref().take(u64::from(n) * 6),
                        &mut std::io::sink(),
                    )?;
                }
                2 => {} // Bell
                3 => {
                    // Discard clipboard updates without storing their contents.
                    let mut hdr = [0u8; 7];
                    self.stream.read_exact(&mut hdr)?;
                    let len = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]);
                    ensure!(len <= 1024 * 1024, "oversized VNC clipboard update");
                    std::io::copy(
                        &mut self.stream.by_ref().take(u64::from(len)),
                        &mut std::io::sink(),
                    )?;
                }
                other => bail!("unexpected VNC server message type {other}"),
            }
        }
    }

    /// Check the generation before copying pixels for Studio.
    pub(super) fn grab(
        &mut self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Option<VncFrame>> {
        self.poll_update()?;
        let width = max_width.filter(|&n| n > 0 && n < self.w).unwrap_or(self.w);
        let tag = format!("vnc-{}x{}-{width}-{}", self.w, self.h, self.generation);
        Ok((previous != Some(tag.as_str())).then(|| VncFrame {
            w: self.w,
            h: self.h,
            rgb: self.rgb.clone(),
            tag,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture;
    use std::{net::TcpListener, thread};

    #[test]
    fn vnc_accepts_only_local_endpoints_and_bounded_frames() {
        assert!(
            VncClient::connect("192.0.2.1:5900".parse().unwrap(), Duration::from_secs(2)).is_err()
        );
        assert!(frame_bytes(0, 100).is_err());
        assert!(frame_bytes(8192, 8192).is_err());
        assert_eq!(frame_bytes(1206, 2622).unwrap(), 1206 * 2622 * 3);
    }

    #[test]
    fn vnc_dirty_rect_updates_framebuffer_without_disk() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = thread::spawn(move || -> Result<()> {
            let (mut s, _) = listener.accept()?;
            s.write_all(b"RFB 003.008\n")?;
            let mut client_ver = [0u8; 12];
            s.read_exact(&mut client_ver)?;
            assert_eq!(&client_ver, b"RFB 003.008\n");
            // Security types: [1 = None]
            s.write_all(&[1, 1])?;
            let mut chosen = [0u8; 1];
            s.read_exact(&mut chosen)?;
            assert_eq!(chosen, [1]);
            s.write_all(&0u32.to_be_bytes())?; // OK
            let mut client_init = [0u8; 1];
            s.read_exact(&mut client_init)?;
            // The firmware starts with a placeholder display.
            let mut init = [0u8; 26];
            init[0..2].copy_from_slice(&1u16.to_be_bytes());
            init[2..4].copy_from_slice(&1u16.to_be_bytes());
            init[20..24].copy_from_slice(&2u32.to_be_bytes());
            init[24..26].copy_from_slice(b"vp");
            s.write_all(&init)?;
            // Consume SetPixelFormat (20) + SetEncodings (12)
            let mut setup = [0u8; 32];
            s.read_exact(&mut setup)?;
            assert_eq!(setup[28..], (-223i32).to_be_bytes());
            let mut req = [0u8; 10];
            s.read_exact(&mut req)?;
            assert_eq!(req[6..], [0, 1, 0, 1]);
            let mut resize = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 2];
            resize.extend_from_slice(&(-223i32).to_be_bytes());
            s.write_all(&resize)?;
            // Frame 1 (full 2x2, red pixels)
            s.read_exact(&mut req)?;
            assert_eq!(req[6..], [0, 2, 0, 2]);
            assert_eq!(req[1], 0); // non-incremental
            let mut upd1 = vec![0, 0, 0, 1];
            upd1.extend_from_slice(&0u16.to_be_bytes());
            upd1.extend_from_slice(&0u16.to_be_bytes());
            upd1.extend_from_slice(&2u16.to_be_bytes());
            upd1.extend_from_slice(&2u16.to_be_bytes());
            upd1.extend_from_slice(&0i32.to_be_bytes());
            for _ in 0..4 {
                upd1.extend_from_slice(&[200, 10, 20, 0]);
            }
            s.write_all(&upd1)?;
            // Frame 2 (incremental dirty rect: only pixel (1,1) changes to green)
            s.read_exact(&mut req)?;
            assert_eq!(req[1], 1); // incremental
            let mut upd2 = vec![0, 0, 0, 1];
            upd2.extend_from_slice(&1u16.to_be_bytes());
            upd2.extend_from_slice(&1u16.to_be_bytes());
            upd2.extend_from_slice(&1u16.to_be_bytes());
            upd2.extend_from_slice(&1u16.to_be_bytes());
            upd2.extend_from_slice(&0i32.to_be_bytes());
            upd2.extend_from_slice(&[0, 255, 0, 0]);
            s.write_all(&upd2)?;
            // Frame 3: client sends incremental update request, server stays silent
            // so client hits incremental timeout and returns None without cloning.
            s.read_exact(&mut req)?;
            assert_eq!(req[1], 1);
            // The client keeps a single request outstanding while idle.
            s.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut probe = [0u8; 1];
            assert_eq!(s.read(&mut probe)?, 0);
            Ok(())
        });

        let mut vnc = VncClient::connect(addr, Duration::from_secs(2))?;
        let f1 = vnc.grab(None, None)?.expect("initial frame");
        assert_eq!((f1.w, f1.h), (2, 2));
        assert_eq!(&f1.rgb[0..3], &[200, 10, 20]);
        assert_eq!(&f1.rgb[9..12], &[200, 10, 20]);
        let deadline = Instant::now() + Duration::from_secs(2);
        let f2 = loop {
            if let Some(frame) = vnc.grab(None, Some(&f1.tag))? {
                break frame;
            }
            assert!(Instant::now() < deadline, "missing dirty rect frame");
        };
        assert_ne!(f1.tag, f2.tag);
        assert_eq!(&f2.rgb[0..3], &[200, 10, 20]);
        assert_eq!(&f2.rgb[9..12], &[0, 255, 0]);
        assert!(vnc.grab(None, Some(&f2.tag))?.is_none());
        let small = vnc
            .grab(Some(1), Some(&f2.tag))?
            .expect("different preview width");
        assert_ne!(small.tag, f2.tag);
        drop(vnc);
        let frame = capture::Frame::Rgb {
            w: f2.w,
            h: f2.h,
            rgb: f2.rgb,
        };
        let png = frame.png()?;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        server.join().unwrap()?;
        Ok(())
    }
}
