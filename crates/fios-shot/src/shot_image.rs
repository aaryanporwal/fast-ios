//! Shrinks a screenshot for agents: a full iPhone 18 Pro PNG is 1206×2622
//! pixels, far more than a model needs to read a screen.

use std::path::{Path, PathBuf};

use fios_core::FiosError;

use crate::png_io;

/// The PNG as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// The width to scale to, or None to keep the image as it is. Never
/// enlarges; `scale` and `max_width` together take the smaller result.
pub fn target_width(width: u32, max_width: Option<u32>, scale: Option<f64>) -> Option<u32> {
    let mut target = width as i64;
    if let Some(m) = max_width
        && m > 0
    {
        target = target.min(m as i64);
    }
    if let Some(s) = scale
        && s > 0.0
        && s < 1.0
    {
        target = target.min((width as f64 * s).round() as i64);
    }
    if target < width as i64 { Some(target.max(1) as u32) } else { None }
}

/// The size ImageIO's thumbnailer produced for a target width: the Swift
/// version asked `CGImageSourceCreateThumbnailAtIndex` for a longest side of
/// `max(target, targetHeight)`, and the thumbnailer scales the other side
/// in proportion, rounded.
pub fn scaled_size(width: u32, height: u32, target: u32) -> (u32, u32) {
    let target_height = ((height as f64 * target as f64 / width as f64).round() as u32).max(1);
    let max_side = target.max(target_height);
    if width >= height {
        let h = ((height as f64 * max_side as f64 / width as f64).round() as u32).max(1);
        (max_side, h)
    } else {
        let w = ((width as f64 * max_side as f64 / height as f64).round() as u32).max(1);
        (w, max_side)
    }
}

fn err(m: String) -> FiosError {
    FiosError::internal(m)
}

/// Scales `png` in place if asked, and returns its final size.
pub fn finish(png: &Path, max_width: Option<u32>, scale: Option<f64>) -> Result<Size, FiosError> {
    let unreadable = || err(format!("Cannot read the screenshot {}.", png.display()));
    let bytes = std::fs::read(png).map_err(|_| unreadable())?;
    let (width, height) = png_io::dimensions(&bytes).ok_or_else(unreadable)?;
    let Some(target) = target_width(width, max_width, scale) else {
        return size(png, width, height);
    };
    let (w, h) = scaled_size(width, height, target);
    let cannot_scale = || err(format!("Cannot scale the screenshot {}.", png.display()));
    let bitmap = png_io::decode(&bytes).ok_or_else(cannot_scale)?;
    let small = png_io::resize(&bitmap, w, h, png_io::QUALITY).ok_or_else(cannot_scale)?;
    let name = png.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = png.parent().unwrap_or(Path::new(".")).join(format!(".{name}.scaled"));
    let cannot_write = || err(format!("Cannot write {}.", temp.display()));
    let encoded = png_io::encode(&small).ok_or_else(cannot_write)?;
    std::fs::write(&temp, encoded).map_err(|_| cannot_write())?;
    if std::fs::rename(&temp, png).is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(err(format!("Cannot replace {}.", png.display())));
    }
    size(png, small.width, small.height)
}

/// JPEG quality: no visible artefacts around text.
const JPEG_QUALITY: u8 = 92;

/// Writes the finished PNG as a JPEG next to it (same name, `.jpg`) and
/// removes the PNG. Returns the new path and size.
pub fn to_jpeg(png: &Path) -> Result<(PathBuf, Size), FiosError> {
    let cannot = |why: String| err(format!("Cannot save the screenshot {} as a JPEG: {why}.", png.display()));
    let bitmap = png_io::decode(&std::fs::read(png)?).ok_or_else(|| cannot("it cannot be read".into()))?;
    let (Ok(w), Ok(h)) = (u16::try_from(bitmap.width), u16::try_from(bitmap.height)) else {
        return Err(cannot("it is too large".into()));
    };
    // JPEG has no alpha: around a frame the picture is white.
    let mut page = png_io::Bitmap::clear(bitmap.width, bitmap.height);
    page.data.fill(255);
    page.draw(&bitmap, 0, 0);
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, JPEG_QUALITY)
        .encode(&page.data, w, h, jpeg_encoder::ColorType::Rgba)
        .map_err(|e| cannot(e.to_string()))?;
    let jpeg = png.with_extension("jpg");
    std::fs::write(&jpeg, out)?;
    let _ = std::fs::remove_file(png);
    let size = size(&jpeg, bitmap.width, bitmap.height)?;
    Ok((jpeg, size))
}

fn size(png: &Path, width: u32, height: u32) -> Result<Size, FiosError> {
    let bytes = std::fs::metadata(png)?.len();
    Ok(Size { width, height, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png_io::testing::half_filled;

    #[test]
    fn target_width_never_enlarges_and_takes_the_smaller_of_max_width_and_scale() {
        assert_eq!(target_width(1206, None, None), None);
        assert_eq!(target_width(1206, Some(400), None), Some(400));
        assert_eq!(target_width(1206, Some(2000), None), None);
        assert_eq!(target_width(1206, None, Some(0.5)), Some(603));
        assert_eq!(target_width(1206, Some(400), Some(0.5)), Some(400));
        assert_eq!(target_width(1206, None, Some(1.0)), None);
        assert_eq!(target_width(1206, Some(0), Some(0.0)), None);
        assert_eq!(target_width(3, None, Some(0.1)), Some(1), "never below one pixel");
    }

    #[test]
    fn scaled_size_matches_the_thumbnailer() {
        assert_eq!(scaled_size(1206, 2622, 400), (400, 870));
        assert_eq!(scaled_size(1206, 2622, 603), (603, 1311));
        assert_eq!(scaled_size(2622, 1206, 400), (400, 184));
        assert_eq!(scaled_size(100, 100, 10), (10, 10));
    }

    #[test]
    fn finish_scales_the_png_in_place_keeps_the_aspect_ratio_and_reports_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("s.png");
        std::fs::write(&png, half_filled(1206, 2622)).unwrap();
        let full = finish(&png, None, None).unwrap();
        assert_eq!((full.width, full.height), (1206, 2622));
        let small = finish(&png, Some(400), None).unwrap();
        assert_eq!(small.width, 400);
        assert!((small.height as i64 - 870).abs() <= 1);
        assert!(small.bytes > 0 && small.bytes < full.bytes);
        assert_eq!(small.bytes, std::fs::metadata(&png).unwrap().len());
        assert_eq!(png_io::dimensions(&std::fs::read(&png).unwrap()), Some((small.width, small.height)));
        let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(files, vec![std::ffi::OsString::from("s.png")], "no temp file is left behind");
    }

    #[test]
    fn a_jpeg_replaces_the_png() {
        let dir = tempfile::tempdir().unwrap();
        // A name with dots, as in com.example.app-….png.
        let png = dir.path().join("com.example.app-1.png");
        std::fs::write(&png, half_filled(120, 260)).unwrap();
        let (jpeg, size) = to_jpeg(&png).unwrap();
        assert_eq!(jpeg, dir.path().join("com.example.app-1.jpg"));
        assert!(!png.exists());
        let bytes = std::fs::read(&jpeg).unwrap();
        assert_eq!(&bytes[..3], [0xFF, 0xD8, 0xFF]);
        assert_eq!((size.width, size.height, size.bytes), (120, 260, bytes.len() as u64));
    }

    #[test]
    fn finish_reports_an_unreadable_file() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("bad.png");
        std::fs::write(&png, b"nope").unwrap();
        let e = finish(&png, Some(10), None).unwrap_err();
        assert_eq!(e.to_string(), format!("Cannot read the screenshot {}.", png.display()));
        assert_eq!(e.code(), "internal");
    }
}
