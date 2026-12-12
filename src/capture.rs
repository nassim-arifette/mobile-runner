use crate::proc::LIMIT;
use anyhow::{ensure, Context, Result};
use std::{fs::File, io::Read, path::Path};

pub enum Frame {
    Png(Vec<u8>),
    Ppm(Vec<u8>),
}

impl Frame {
    pub fn fingerprint(&self) -> String {
        use std::hash::{DefaultHasher, Hasher};
        let mut hash = DefaultHasher::new();
        let (kind, bytes) = match self {
            Self::Ppm(bytes) => ("ppm", bytes),
            Self::Png(bytes) => ("png", bytes),
        };
        hash.write(bytes);
        format!("{kind}-{:016x}", hash.finish())
    }

    pub fn png(self) -> Result<Vec<u8>> {
        match self {
            Self::Png(bytes) => Ok(bytes),
            Self::Ppm(bytes) => {
                let (w, h, rgb) = ppm(&bytes)?;
                encode(w, h, rgb)
            }
        }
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
}
