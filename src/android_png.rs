//! Check Android display captures before passing them to a client. A valid
//! compressed PNG can still contain transparent strips from the host renderer.
use anyhow::{bail, ensure, Result};
use png::{chunk, BitDepth, ColorType, Decoded, StreamingDecoder};

/// Android Emulator and screencap produce non-interlaced RGB(A) screenshots.
/// Decode incrementally so a 4K capture doesn't allocate a second 32 MiB frame.
pub(crate) fn validate(mut bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= crate::proc::LIMIT, "Android PNG too large");
    let mut decoder = StreamingDecoder::new();
    decoder.set_ignore_adler32(false);
    decoder.set_skip_ancillary_crc_failures(false);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut buffer = Vec::new();
    let mut stride = 0;
    let mut remaining = 0;
    let mut alpha = Vec::new();
    let mut missing = 0;
    let mut clear_rows = 0;
    let mut limit = 0;
    while !bytes.is_empty() {
        let (used, event) = decoder.update(bytes, &mut buffer)?;
        bytes = &bytes[used..];
        match event {
            Decoded::ChunkBegin(len, kind) => {
                ensure!(len as usize <= bytes.len(), "truncated Android PNG chunk");
                match kind {
                    chunk::IHDR => ensure!(len == 13, "invalid Android PNG header"),
                    chunk::IEND => ensure!(len == 0, "invalid Android PNG trailer"),
                    chunk::IDAT => {}
                    chunk::acTL | chunk::fcTL | chunk::fdAT | chunk::tRNS => {
                        bail!("unsupported Android PNG chunk {kind:?}")
                    }
                    _ => ensure!(len <= 1024 * 1024, "Android PNG metadata too large"),
                }
            }
            Decoded::Header(w, h, depth, color, interlaced) => {
                ensure!(
                    w <= 16384 && h <= 16384 && u64::from(w) * u64::from(h) <= 16_777_216,
                    "Android PNG dimensions too large"
                );
                ensure!(
                    !interlaced
                        && depth == BitDepth::Eight
                        && matches!(color, ColorType::Rgb | ColorType::Rgba),
                    "unsupported Android PNG encoding"
                );
                stride = w as usize * color.samples() + 1;
                remaining = h as usize * stride;
                if color == ColorType::Rgba {
                    alpha.resize(w as usize, 0);
                    limit = w as usize * h as usize / 4;
                }
            }
            Decoded::ImageData | Decoded::ImageDataFlushed => {
                ensure!(
                    stride != 0 && buffer.len() <= remaining,
                    "excess Android PNG data"
                );
                let rows = buffer.chunks_exact(stride);
                let consumed = buffer.len() - rows.remainder().len();
                for row in rows {
                    ensure!(row[0] <= 4, "invalid Android PNG filter");
                    if !alpha.is_empty() {
                        let count = transparent(row, &mut alpha);
                        missing += count;
                        // Allow small cutouts. Broken frames have large transparent
                        // regions or repeated bands across almost the entire width.
                        clear_rows += usize::from(count * 100 >= alpha.len() * 95);
                        ensure!(
                            missing <= limit && clear_rows < 4,
                            "Android screenshot contains transparent regions or bands"
                        );
                    }
                }
                remaining -= consumed;
                buffer.drain(..consumed);
            }
            Decoded::ImageEnd => {
                ensure!(
                    stride != 0 && remaining == 0 && bytes.is_empty(),
                    "invalid Android PNG size"
                );
                return Ok(());
            }
            _ => {}
        }
    }
    bail!("incomplete Android PNG")
}

// PNG filters operate independently on each channel. Only reconstruct alpha,
// never infer capture quality from the brightness or the app's color scheme.
fn transparent(row: &[u8], alpha: &mut [u8]) -> usize {
    let pixels = row[1..].as_chunks::<4>().0;
    // For opaque displays the Up and Paeth filters normally store zero
    // residuals. Both reductions vectorize and skip Paeth's serial work.
    if matches!(row[0], 2 | 4)
        && alpha.iter().fold(255, |acc, &a| acc & a) == 255
        && pixels.iter().fold(0, |acc, p| acc | p[3]) == 0
    {
        return 0;
    }
    let mut left = 0u8;
    let mut corner = 0u8;
    let mut count = 0;
    for (p, above) in pixels.iter().zip(alpha) {
        let predict = match row[0] {
            0 => 0,
            1 => left,
            2 => *above,
            3 => ((u16::from(left) + u16::from(*above)) / 2) as u8,
            _ => {
                // Paeth chooses the nearest of left, above and upper left,
                // with ties broken in that order.
                let a = i16::from(*above) - i16::from(corner);
                let b = i16::from(left) - i16::from(corner);
                let c = (a + b).abs();
                if a.abs() <= b.abs() && a.abs() <= c {
                    left
                } else if b.abs() <= c {
                    *above
                } else {
                    corner
                }
            }
        };
        corner = *above;
        left = predict.wrapping_add(p[3]);
        *above = left;
        count += usize::from(left < 32);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use png::FilterType::*;

    fn image(w: u32, h: u32, color: ColorType, filter: png::FilterType, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(color);
        encoder.set_filter(filter);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn accepts_dark_screens_and_cutouts_but_rejects_transparent_frames() {
        validate(&image(1, 1, ColorType::Rgb, NoFilter, &[0; 3])).unwrap();
        for filter in [NoFilter, Sub, Up, Avg, Paeth] {
            let frame =
                |data: &[[u8; 4]]| image(32, 96, ColorType::Rgba, filter, data.as_flattened());
            let mut pixels = vec![[0, 0, 0, 255]; 32 * 96];
            validate(&frame(&pixels)).unwrap();
            for row in pixels.as_chunks_mut::<32>().0 {
                row[1][3] = 0;
            }
            validate(&frame(&pixels)).unwrap();
            let mut bands = pixels.clone();
            bands[32..32 * 5].fill([0; 4]);
            assert!(validate(&frame(&bands)).is_err());
            for row in pixels.as_chunks_mut::<32>().0 {
                row[9..20].fill([32, 128, 255, 0]);
            }
            assert!(validate(&frame(&pixels)).is_err());
        }
    }

    #[test]
    fn rejects_corruption_truncation_and_excess_inflated_data() {
        let small = image(1, 1, ColorType::Rgb, NoFilter, &[0; 3]);
        for n in 0..small.len() {
            assert!(validate(&small[..n]).is_err());
        }
        let mut broken = small.clone();
        for offset in [0, 29, small.len() - 13, small.len() - 1] {
            broken[offset] ^= 1;
            assert!(validate(&broken).is_err());
            broken[offset] ^= 1;
        }
        broken.push(0);
        assert!(validate(&broken).is_err());
        // Keep both the header CRC and the data CRC valid.
        let mut large = image(128, 256, ColorType::Rgb, NoFilter, &vec![0; 128 * 256 * 3]);
        large[..33].copy_from_slice(&small[..33]);
        assert!(validate(&large).is_err());
        let wide = image(16_385, 1, ColorType::Rgb, NoFilter, &vec![0; 16_385 * 3]);
        assert!(validate(&wide).is_err());
    }

    #[test]
    #[ignore = "set MOBILE_ANDROID_PNG_DIR to a local directory containing */step-*.png"]
    fn benchmark() -> Result<()> {
        use std::{env, fs, time::Instant};
        let root = env::var("MOBILE_ANDROID_PNG_DIR")?;
        let mut times = Vec::new();
        let mut rejected = 0;
        for entry in fs::read_dir(root)? {
            let dir = entry?.path();
            if !dir.is_dir() {
                continue;
            }
            for file in fs::read_dir(dir)? {
                let path = file?.path();
                let name = path.file_name().unwrap().to_string_lossy();
                if !name.starts_with("step-") || !name.ends_with(".png") {
                    continue;
                }
                let image = fs::read(&path)?;
                let warm = validate(&image);
                if let Err(e) = &warm {
                    rejected += 1;
                    eprintln!("{}: {e}", path.display());
                }
                for _ in 0..3 {
                    let start = Instant::now();
                    let result = validate(std::hint::black_box(&image));
                    times.push(start.elapsed());
                    assert_eq!(result.is_ok(), warm.is_ok());
                }
            }
        }
        assert!(!times.is_empty());
        times.sort_unstable();
        let n = times.len();
        eprintln!(
            "{} frames, {rejected} rejected, {n} cached samples, median {:?}, p95 {:?}",
            n / 3,
            times[n / 2],
            times[(95 * n).div_ceil(100) - 1]
        );
        Ok(())
    }
}
