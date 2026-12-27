//! Bilinear sampling for raw displays and PNG-only backends.
//! PNGs need just two saved rows and the thumbnail.

use super::encode_pixels;
use anyhow::{ensure, Context, Result};
use png::{BitDepth, ColorType};

pub(super) fn height_for(w: u32, h: u32, width: u32) -> u32 {
    ((u64::from(h) * u64::from(width) + u64::from(w / 2)) / u64::from(w)).max(1) as u32
}

// Pixel centres, using eight fractional bits for the interpolation weights.
fn sample(i: u32, src: u32, dst: u32) -> (usize, u32) {
    let pos = (2 * u64::from(i) + 1) * u64::from(src) * 128 / u64::from(dst) - 128;
    ((pos >> 8) as usize, (pos & 255) as u32)
}

fn columns(w: u32, width: u32) -> Vec<(usize, u32)> {
    (0..width).map(|x| sample(x, w, width)).collect()
}

fn blend<const N: usize>(line: &mut [u8], columns: &[(usize, u32)], a: &[u8], b: &[u8], dy: u32) {
    for (pixel, &(col, dx)) in line.as_chunks_mut::<N>().0.iter_mut().zip(columns) {
        // width < w guarantees the right-hand sample lies inside the row.
        let a = &a[col * N..(col + 2) * N];
        let b = &b[col * N..(col + 2) * N];
        for i in 0..N {
            let top = (256 - dx) * u32::from(a[i]) + dx * u32::from(a[i + N]);
            let bottom = (256 - dx) * u32::from(b[i]) + dx * u32::from(b[i + N]);
            pixel[i] = (((256 - dy) * top + dy * bottom + 32768) >> 16) as u8;
        }
    }
}

pub(super) fn resize_rgb(rgb: &[u8], w: u32, h: u32, width: u32, height: u32) -> Vec<u8> {
    let columns = columns(w, width);
    let stride = w as usize * 3;
    let mut out = vec![0; width as usize * height as usize * 3];
    for (y, line) in out.chunks_exact_mut(width as usize * 3).enumerate() {
        let (row, dy) = sample(y as u32, h, height);
        let next = (row + 1).min(h as usize - 1);
        let a = &rgb[row * stride..][..stride];
        let b = &rgb[next * stride..][..stride];
        blend::<3>(line, &columns, a, b, dy);
    }
    out
}

type Thumbnail = (Vec<u8>, (u32, u32));

pub(super) fn thumbnail(png: &[u8], width: u32) -> Result<Option<Thumbnail>> {
    ensure!((1..=192).contains(&width), "invalid thumbnail width");
    let mut decoder = png::Decoder::new_with_limits(png, png::Limits { bytes: 2 << 20 });
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    if w <= width || info.interlaced || info.animation_control.is_some() {
        return Ok(None);
    }
    ensure!(
        w <= 16384 && h <= 16384 && u64::from(w) * u64::from(h) <= 16_777_216,
        "oversized PNG preview"
    );
    let height = height_for(w, h, width);
    ensure!(width * height <= 524_288, "oversized thumbnail");
    let (color, BitDepth::Eight) = reader.output_color_type() else {
        return Ok(None);
    };
    let n = color.samples();
    let stride = width as usize * n;
    let columns = columns(w, width);
    let mut pixels = vec![0; height as usize * stride];
    let mut saved = [Vec::new(), Vec::new()];
    let mut src_y = 0;
    for (i, dst) in pixels.chunks_exact_mut(stride).enumerate() {
        let (top, dy) = sample(i as u32, h, height);
        // Consecutive output lines can use the same source row. Skip
        // unwanted rows and keep the latest pair in a two-slot buffer.
        let bottom = (top + 1).min(h as usize - 1);
        while src_y <= bottom {
            let row = reader.next_row()?.context("missing PNG row")?;
            if src_y >= top {
                ensure!(row.data().len() == w as usize * n, "invalid PNG row");
                let slot = &mut saved[src_y % 2];
                slot.clear();
                slot.extend_from_slice(row.data());
            }
            src_y += 1;
        }
        let (a, b) = (&saved[top % 2], &saved[bottom % 2]);
        match color {
            ColorType::Grayscale => blend::<1>(dst, &columns, a, b, dy),
            ColorType::GrayscaleAlpha => blend::<2>(dst, &columns, a, b, dy),
            ColorType::Rgb => blend::<3>(dst, &columns, a, b, dy),
            ColorType::Rgba => blend::<4>(dst, &columns, a, b, dy),
            ColorType::Indexed => return Ok(None),
        }
    }
    reader.finish()?;
    Ok(Some((
        encode_pixels(width, height, &pixels, color)?,
        (w, h),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{encode, Frame};

    #[test]
    fn png_rows_match_raw_sampling_for_thin_and_nearly_full_size_cards() -> Result<()> {
        for (w, h, width) in [(7, 1, 6), (7, 2, 6), (5, 6, 4), (13, 27, 8), (19, 53, 1)] {
            let pixels = (0..w * h * 3).map(|p| (p % 253) as u8).collect::<Vec<_>>();
            let height = height_for(w, h, width);
            let expected = resize_rgb(&pixels, w, h, width, height);
            let (png, native) = thumbnail(&encode(w, h, &pixels)?, width)?.unwrap();
            assert_eq!(native, (w, h));
            assert_eq!(png, encode(width, height, &expected)?);
        }
        Ok(())
    }

    #[test]
    fn thumbnail_preserves_gray_and_alpha_channels() -> Result<()> {
        for color in [
            ColorType::Grayscale,
            ColorType::GrayscaleAlpha,
            ColorType::Rgb,
            ColorType::Rgba,
        ] {
            let n = color.samples();
            let input: Vec<_> = (0..4 * n).map(|i| (i / n * 40 + i % n) as u8).collect();
            let png = encode_pixels(2, 2, &input, color)?;
            let expected: Vec<_> = (0..n).map(|i| 60 + i as u8).collect();
            let (scaled, _) = thumbnail(&png, 1)?.unwrap();
            assert_eq!(scaled, encode_pixels(1, 1, &expected, color)?);
            assert!(thumbnail(&png, 2)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn thumbnail_rejects_bad_inputs_and_skips_unchanged_files_before_decode() -> Result<()> {
        for width in [0, 193, u32::MAX] {
            assert!(thumbnail(&encode(2, 1, &[0; 6])?, width).is_err());
        }
        let truncated = b"short";
        assert!(thumbnail(truncated, 1).is_err());
        let tag = format!("thumb-1-{:016x}", crate::capture::fingerprint(truncated));
        assert!(Frame::Png(truncated.to_vec())
            .thumbnail(1, Some(&tag))?
            .is_none());
        Ok(())
    }
}
