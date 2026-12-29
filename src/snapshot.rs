//! Writes decoded frames to PNG, for headless verification and bug reports.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use thiserror::Error;

/// Errors from writing a snapshot.
#[derive(Debug, Error)]
pub enum SnapshotError {
    /// The file could not be created or written.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The PNG encoder failed.
    #[error("PNG error: {0}")]
    Png(#[from] png::EncodingError),
    /// The buffer does not match the dimensions.
    #[error("invalid snapshot image: {0}")]
    Invalid(String),
}

/// Writes tightly packed RGBA pixels (top row first) as an 8-bit PNG.
pub fn write_png_rgba(
    path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), SnapshotError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| SnapshotError::Invalid("image size overflows".into()))?;
    if width == 0 || height == 0 {
        return Err(SnapshotError::Invalid("image has a zero dimension".into()));
    }
    if rgba.len() != expected {
        return Err(SnapshotError::Invalid(format!(
            "expected {expected} bytes for {width}x{height} RGBA, got {}",
            rgba.len()
        )));
    }
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png = encoder.write_header()?;
    png.write_image_data(rgba)?;
    png.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_mismatched_buffers() {
        let path = std::env::temp_dir().join("rustunion-never-written.png");
        assert!(matches!(
            write_png_rgba(&path, 2, 2, &[0u8; 3]),
            Err(SnapshotError::Invalid(_))
        ));
        assert!(matches!(
            write_png_rgba(&path, 0, 2, &[]),
            Err(SnapshotError::Invalid(_))
        ));
        assert!(!path.exists());
    }

    #[test]
    fn writes_a_small_png() {
        let path = std::env::temp_dir().join(format!(
            "rustunion-snapshot-test-{}.png",
            std::process::id()
        ));
        let pixels = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        write_png_rgba(&path, 2, 2, &pixels).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        let _ = std::fs::remove_file(&path);
    }
}
