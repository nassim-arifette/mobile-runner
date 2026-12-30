mod scale;

use self::scale::{height_for, resize_rgb};
use crate::proc::LIMIT;
use anyhow::{ensure, Context, Result};
use std::{fs::File, io::Read, path::Path};

#[derive(Clone)]
pub enum Frame {
    Png(Vec<u8>),
    Ppm(Vec<u8>),
    Rgb {
        w: u32,
        h: u32,
        rgb: Vec<u8>,
    },
    /// Frame was confirmed unchanged on the backend (e.g., VNC dirty-rect timeout,
    /// Android Reader.java in-guest hash match, or x86Sim ring seq match).
    Unchanged,
    /// Already downscaled and tagged preview PNG produced on the backend/guest.
    PreviewReady {
        tag: String,
        png: Vec<u8>,
        native: Option<(u32, u32)>,
    },
}

pub type Preview = (String, Vec<u8>, Option<(u32, u32)>);

fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

impl Frame {
    // vphoned can answer apps.list while the installation bar is still on
    // screen. Inspect the borrowed QEMU pixels only, without decoding PNGs.
    pub(crate) fn vphone_installing(&self) -> Result<bool> {
        let (w, h, rgb) = match self {
            Self::Ppm(bytes) => ppm(bytes)?,
            Self::Rgb { w, h, rgb } => checked_rgb(*w, *h, rgb)?,
            Self::Png(_) | Self::Unchanged | Self::PreviewReady { .. } => return Ok(false),
        };
        let (w, h) = (u64::from(w), u64::from(h));
        if w < 300 || h < 600 || !(450 * h..=480 * h).contains(&(1000 * w)) {
            return Ok(false);
        }

        // Positions in thousandths of the frame keep the same landmarks
        // across display scales. Both raw formats have an exact pixel count.
        let range = |x: u64, y: u64| {
            let i = ((y * h / 1000 * w + x * w / 1000) * 3) as usize;
            let (r, g, b) = (rgb[i], rgb[i + 1], rgb[i + 2]);
            (r.min(g).min(b), r.max(g).max(b))
        };
        let black = |x, y| range(x, y).1 <= 16;
        let mark = [(450, 480), (500, 480), (540, 480), (518, 447)];
        let gaps = [(480, 447), (562, 480), (500, 540), (500, 580)];
        if !mark.iter().all(|&(x, y)| range(x, y).0 >= 224)
            || !gaps.iter().all(|&(x, y)| black(x, y))
            || ![70, 250, 375, 675, 900]
                .iter()
                .all(|&y| (50..1000).step_by(100).all(|x| black(x, y)))
        {
            return Ok(false);
        }

        // A thin horizontal bar, white fill followed by a neutral gray track.
        // Allow one blended sample at the boundary, and empty or full bars.
        let bar = |y| {
            let mut track = false;
            black(170, y)
                && black(830, y)
                && (210..=790).step_by(20).all(|x| {
                    let (lo, hi) = range(x, y);
                    if hi - lo > 12 || lo < 56 || (track && hi > 100) {
                        return false;
                    }
                    track |= lo < 224;
                    black(x, y - 6) && black(x, y + 6)
                })
        };
        Ok((558..=564).any(|y| bar(y) && bar(y + 2)))
    }

    pub fn png(self) -> Result<Vec<u8>> {
        match self {
            Self::Png(bytes) => Ok(bytes),
            Self::Ppm(bytes) => {
                let (w, h, rgb) = ppm(&bytes)?;
                encode(w, h, rgb)
            }
            Self::Rgb { w, h, rgb } => {
                checked_rgb(w, h, &rgb)?;
                encode(w, h, &rgb)
            }
            Self::PreviewReady { png, .. } => Ok(png),
            Self::Unchanged => anyhow::bail!("cannot encode unchanged frame marker as PNG"),
        }
    }

    // Only opt-in thumbnails resize compressed screenshots on the host.
    // Compare the compressed bytes first so idle cards skip the decoder.
    pub fn thumbnail(self, width: u32, previous: Option<&str>) -> Result<Option<Preview>> {
        let Self::Png(bytes) = self else {
            return self.preview(Some(width), previous);
        };
        let tag = format!("thumb-{width}-{:016x}", fingerprint(&bytes));
        if previous == Some(tag.as_str()) {
            return Ok(None);
        }
        Ok(Some(match scale::thumbnail(&bytes, width)? {
            Some((png, native)) => (tag, png, Some(native)),
            None => (tag, bytes, None),
        }))
    }

    // Regular previews pass compressed frames through. MCP screenshots use png().
    pub fn preview(
        self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Option<Preview>> {
        let (w, h, rgb) = match self {
            Self::Unchanged => return Ok(None),
            Self::PreviewReady { tag, png, native } => {
                return Ok((previous != Some(tag.as_str())).then_some((tag, png, native)));
            }
            Self::Png(bytes) => {
                let tag = format!("png-{:016x}", fingerprint(&bytes));
                return Ok((previous != Some(&tag)).then_some((tag, bytes, None)));
            }
            Self::Ppm(ref bytes) => ppm(bytes)?,
            Self::Rgb { w, h, ref rgb } => checked_rgb(w, h, rgb)?,
        };
        let width = max_width.filter(|&n| n > 0 && n < w).unwrap_or(w);
        let height = height_for(w, h, width);

        // For small cards even resizing and hashing the visible pixels costs
        // less than hashing the entire dump. At larger sizes, first check if
        // the frame changed so idle cards do not pay for interpolation.
        let small =
            (width <= w / 4 && height <= h / 4).then(|| resize_rgb(rgb, w, h, width, height));
        let hash = fingerprint(small.as_deref().unwrap_or(rgb));
        let tag = format!("ppm-{w}x{h}-{width}-{hash:016x}");
        if previous == Some(&tag) {
            return Ok(None);
        }
        if width == w {
            return Ok(Some((tag, encode(w, h, rgb)?, None)));
        }
        let small = small.unwrap_or_else(|| resize_rgb(rgb, w, h, width, height));
        drop(self);
        Ok(Some((tag, encode(width, height, &small)?, Some((w, h)))))
    }
}

pub fn directory() -> std::io::Result<tempfile::TempDir> {
    #[cfg(target_os = "linux")]
    if let Ok(dir) = tempfile::tempdir_in("/dev/shm") {
        return Ok(dir);
    }
    tempfile::tempdir()
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    ensure!(size <= LIMIT as u64, "screen image too large");
    let mut bytes = vec![0; size as usize];
    (&file).read_exact(&mut bytes)?;
    Ok(bytes)
}

// QEMU emits a fixed P6 header. Do not trim whitespace from the binary pixels.
pub fn ppm(bytes: &[u8]) -> Result<(u32, u32, &[u8])> {
    let mut lines = bytes.splitn(4, |&b| b == b'\n');
    ensure!(lines.next() == Some(&b"P6"[..]), "expected P6");
    let (width, height) = std::str::from_utf8(lines.next().context("missing size")?)?
        .split_once(' ')
        .context("invalid size")?;
    let (w, h) = (width.parse::<u32>()?, height.parse::<u32>()?);
    ensure!(lines.next() == Some(&b"255"[..]), "expected 8-bit RGB");
    checked_rgb(w, h, lines.next().context("missing pixels")?)
}

fn checked_rgb(w: u32, h: u32, rgb: &[u8]) -> Result<(u32, u32, &[u8])> {
    ensure!(
        w > 0
            && h > 0
            && rgb.len().is_multiple_of(3)
            && u64::from(w) * u64::from(h) == (rgb.len() / 3) as u64,
        "invalid pixel count"
    );
    Ok((w, h, rgb))
}

pub fn encode(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    encode_pixels(w, h, rgb, png::ColorType::Rgb)
}

fn encode_pixels(w: u32, h: u32, pixels: &[u8], color: png::ColorType) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(color);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(pixels)?;
        writer.finish()?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Plain rectangles stand in for the bright areas of the startup screen.
    fn progress_frame(mark: bool, fill: Option<usize>, track: [u8; 3]) -> Frame {
        let mut bytes = b"P6\n320 700\n255\n".to_vec();
        let header = bytes.len();
        bytes.resize(header + 320 * 700 * 3, 0);
        let pixels = bytes[header..].as_chunks_mut::<3>().0;
        if mark {
            for y in 324..360 {
                pixels[y * 320 + 140..y * 320 + 176].fill([255; 3]);
            }
            for y in 308..318 {
                pixels[y * 320 + 163..y * 320 + 170].fill([255; 3]);
            }
        }
        if let Some(end) = fill {
            for y in 392..395 {
                let row = &mut pixels[y * 320..(y + 1) * 320];
                row[62..end].fill([255; 3]);
                row[end..258].fill(track);
                if end < 258 {
                    row[end] = [180; 3];
                }
            }
        }
        Frame::Ppm(bytes)
    }

    #[test]
    fn vphone_detects_a_thin_progress_bar_at_any_fill() -> Result<()> {
        for end in [62, 144, 258] {
            assert!(progress_frame(true, Some(end), [77; 3]).vphone_installing()?);
        }
        Ok(())
    }

    #[test]
    fn vphone_requires_the_mark_and_a_neutral_track() -> Result<()> {
        assert!(!progress_frame(false, Some(144), [77; 3]).vphone_installing()?);
        assert!(!progress_frame(true, None, [77; 3]).vphone_installing()?);
        assert!(!progress_frame(true, Some(144), [77, 120, 77]).vphone_installing()?);
        for level in [0, 77, 255] {
            let mut bytes = b"P6\n320 700\n255\n".to_vec();
            bytes.resize(bytes.len() + 320 * 700 * 3, level);
            assert!(!Frame::Ppm(bytes).vphone_installing()?);
        }
        assert!(!Frame::Png(vec![]).vphone_installing()?);
        assert!(Frame::Ppm(b"P6\n320 700\n255\n".to_vec())
            .vphone_installing()
            .is_err());
        Ok(())
    }

    #[test]
    fn lossless_qemu_pixels() -> Result<()> {
        let (w, h, rgb) = ppm(b"P6\n2 1\n255\n\n \t\x00\xff\x80")?;
        let encoded = encode(w, h, rgb)?;
        let mut reader = png::Decoder::new(encoded.as_slice()).read_info()?;
        let mut pixels = vec![0; reader.output_buffer_size()];
        reader.next_frame(&mut pixels)?;
        assert_eq!(pixels, rgb);
        assert!(ppm(b"P6\n2 1\n255\n12345").is_err());
        assert!(ppm(b"P6\n4294967295 4294967295\n255\n").is_err());
        Ok(())
    }

    #[test]
    fn guest_previews_and_rgb_frames_preserve_the_change_contract() -> Result<()> {
        let rgb = || Frame::Rgb {
            w: 2,
            h: 2,
            rgb: vec![73; 12],
        };
        let (tag, png, native) = rgb().preview(Some(1), None)?.unwrap();
        assert_eq!(native, Some((2, 2)));
        assert!(rgb().preview(Some(1), Some(&tag))?.is_none());
        let ready = || Frame::PreviewReady {
            tag: tag.clone(),
            png: png.clone(),
            native,
        };
        assert!(ready().preview(Some(1), Some(&tag))?.is_none());
        assert_eq!(ready().preview(None, None)?, Some((tag, png, native)));
        assert!(Frame::Unchanged.preview(None, None)?.is_none());
        assert!(Frame::Unchanged.png().is_err());
        let invalid = || Frame::Rgb {
            w: u32::MAX,
            h: u32::MAX,
            rgb: Vec::new(),
        };
        assert!(invalid().preview(None, None).is_err());
        assert!(invalid().png().is_err());
        assert!(invalid().vphone_installing().is_err());
        Ok(())
    }

    #[test]
    fn preview_downsamples_only_raw_frames_and_reports_native_size() -> Result<()> {
        let bytes = b"P6\n2 2\n255\n\xff\0\0\0\xff\0\0\0\xff\xff\xff\xff".to_vec();
        let frame = || Frame::Ppm(bytes.clone());
        let (tag, small, native) = frame().preview(Some(1), None)?.unwrap();
        assert!(frame().preview(Some(1), Some(&tag))?.is_none());
        assert_eq!(native, Some((2, 2)));
        let mut reader = png::Decoder::new(small.as_slice()).read_info()?;
        let mut pixels = [0; 3];
        let info = reader.next_frame(&mut pixels)?;
        assert_eq!((info.width, info.height), (1, 1));
        assert_eq!(pixels, [128; 3]);
        let full = frame().png()?;
        for width in [None, Some(0), Some(2), Some(4)] {
            let (full_tag, png, native) = frame().preview(width, Some(&tag))?.unwrap();
            assert_eq!(native, None);
            assert_eq!(png, full);
            assert!(frame().preview(width, Some(&full_tag))?.is_none());
        }
        let (tag, png, native) = Frame::Png(full.clone()).preview(Some(1), None)?.unwrap();
        assert_eq!(png, full);
        assert_eq!(native, None);
        assert!(Frame::Png(full).preview(None, Some(&tag))?.is_none());
        Ok(())
    }

    #[test]
    fn png_farm_thumbnail_changes_with_size_and_keeps_native_coordinates() -> Result<()> {
        let rgb: Vec<u8> = (0..324 * 576 * 3).map(|i| (i % 251) as u8).collect();
        let original = encode(324, 576, &rgb)?;
        let frame = || Frame::Png(original.clone());
        let (full, _, _) = frame().preview(Some(448), None)?.unwrap();
        let (tag, png, native) = frame().thumbnail(192, Some(&full))?.unwrap();
        assert_eq!(native, Some((324, 576)));
        assert_eq!(
            png,
            encode(192, 341, &resize_rgb(&rgb, 324, 576, 192, 341))?
        );
        assert!(frame().thumbnail(192, Some(&tag))?.is_none());
        assert!(frame().thumbnail(128, Some(&tag))?.is_some());
        assert_eq!(frame().preview(Some(448), Some(&tag))?.unwrap().1, original);
        assert_eq!(frame().png()?, original);
        Ok(())
    }

    #[test]
    fn small_preview_tracks_visible_pixels_and_native_size() -> Result<()> {
        let frame = |size: usize, value| {
            let mut bytes = format!("P6\n{size} {size}\n255\n").into_bytes();
            bytes.resize(bytes.len() + size * size * 3, value);
            Frame::Ppm(bytes)
        };
        let (tag, _, _) = frame(8, 0).preview(Some(2), None)?.unwrap();
        assert!(frame(8, 0).preview(Some(2), Some(&tag))?.is_none());
        assert!(frame(8, 1).preview(Some(2), Some(&tag))?.is_some());
        assert!(frame(12, 0).preview(Some(2), Some(&tag))?.is_some());
        Ok(())
    }

    #[test]
    fn downsample_unusual_aspect_ratios() -> Result<()> {
        for (w, h, width, height) in [(7, 1, 6, 1), (10, 3, 5, 2), (3, 20, 1, 7)] {
            let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
            bytes.resize(bytes.len() + w * h * 3, 127);
            let (_, png, _) = Frame::Ppm(bytes).preview(Some(width), None)?.unwrap();
            let reader = png::Decoder::new(png.as_slice()).read_info()?;
            assert_eq!(reader.info().size(), (width, height));
        }
        Ok(())
    }
    // Reproduce with cargo test --release --locked preview_cost -- --ignored --nocapture
    #[test]
    #[ignore = "synthetic release benchmark"]
    fn preview_cost() -> Result<()> {
        let mut bytes = b"P6\n1290 2796\n255\n".to_vec();
        for y in 0..2796 {
            for x in 0..1290 {
                bytes.extend_from_slice(&[(x / 8) as u8, (y / 16) as u8, ((x + y) / 32) as u8]);
            }
        }
        // Exclude capture and fixture setup. Include the frame hash used to
        // detect duplicate previews, scaling if requested, and PNG encoding.
        for width in [None, Some(320)] {
            let mut timings = Vec::new();
            let mut repeated = Vec::new();
            let mut size = 0;
            for _ in 0..15 {
                let frame = Frame::Ppm(bytes.clone());
                let start = std::time::Instant::now();
                let (tag, png, _) = frame.preview(width, None)?.unwrap();
                timings.push(start.elapsed());
                size = png.len();
                let frame = Frame::Ppm(bytes.clone());
                let start = std::time::Instant::now();
                assert!(frame.preview(width, Some(&tag))?.is_none());
                repeated.push(start.elapsed());
            }
            timings.sort_unstable();
            repeated.sort_unstable();
            println!(
                "preview width {}, median {:?}, {size} bytes, unchanged {:?}",
                width.unwrap_or(1290),
                timings[7],
                repeated[7]
            );
        }
        Ok(())
    }
}
