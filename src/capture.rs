use crate::proc::LIMIT;
use anyhow::{ensure, Context, Result};
use std::{fs::File, io::Read, path::Path};

pub enum Frame {
    Png(Vec<u8>),
    Ppm(Vec<u8>),
}

pub type Preview = (String, Vec<u8>, Option<(u32, u32)>);

fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

impl Frame {
    pub fn png(self) -> Result<Vec<u8>> {
        match self {
            Self::Png(bytes) => Ok(bytes),
            Self::Ppm(bytes) => {
                let (w, h, rgb) = ppm(&bytes)?;
                encode(w, h, rgb)
            }
        }
    }

    // Only downsample raw Studio frames. MCP screenshots always use png(), and
    // already compressed frames do not warrant a decode + re-encode on the host.
    pub fn preview(
        self,
        max_width: Option<u32>,
        previous: Option<&str>,
    ) -> Result<Option<Preview>> {
        let bytes = match self {
            Self::Png(bytes) => {
                let tag = format!("png-{:016x}", fingerprint(&bytes));
                return Ok((previous != Some(&tag)).then_some((tag, bytes, None)));
            }
            Self::Ppm(bytes) => bytes,
        };
        let (w, h, rgb) = ppm(&bytes)?;
        let width = max_width.filter(|&n| n > 0 && n < w).unwrap_or(w);
        let height =
            ((u64::from(h) * u64::from(width) + u64::from(w / 2)) / u64::from(w)).max(1) as u32;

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
        drop(bytes);
        Ok(Some((tag, encode(width, height, &small)?, Some((w, h)))))
    }
}

// Bilinear sampling at pixel centres, with work proportional to the card
// size even when a guest renders at 3x. Keep just one output buffer.
fn resize_rgb(rgb: &[u8], w: u32, h: u32, width: u32, height: u32) -> Vec<u8> {
    let sample = |i: u32, src: u32, dst: u32| {
        let pos = (2 * u64::from(i) + 1) * u64::from(src) * 128 / u64::from(dst) - 128;
        ((pos >> 8) as usize, (pos & 255) as u32)
    };
    let columns: Vec<_> = (0..width)
        .map(|x| {
            let (col, dx) = sample(x, w, width);
            (col * 3, dx)
        })
        .collect();
    let stride = w as usize * 3;
    let mut out = vec![0; width as usize * height as usize * 3];
    for (y, line) in out.chunks_exact_mut(width as usize * 3).enumerate() {
        let (row, dy) = sample(y as u32, h, height);
        let next = (row + 1).min(h as usize - 1);
        let a = &rgb[row * stride..][..stride];
        let b = &rgb[next * stride..][..stride];
        for (pixel, &(offset, dx)) in line.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
            // width < w guarantees the right-hand sample lies inside the row.
            let a = &a[offset..offset + 6];
            let b = &b[offset..offset + 6];
            for i in 0..3 {
                let top = (256 - dx) * u32::from(a[i]) + dx * u32::from(a[i + 3]);
                let bottom = (256 - dx) * u32::from(b[i]) + dx * u32::from(b[i + 3]);
                pixel[i] = (((256 - dy) * top + dy * bottom + 32768) >> 16) as u8;
            }
        }
    }
    out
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
    let rgb = lines.next().context("missing pixels")?;
    ensure!(
        w > 0
            && h > 0
            && rgb.len() % 3 == 0
            && u64::from(w) * u64::from(h) == (rgb.len() / 3) as u64,
        "invalid pixel count"
    );
    Ok((w, h, rgb))
}

pub fn encode(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgb)?;
        writer.finish()?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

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
