//! A screenshot reduced to a small RGBA grid, to tell "a spinner turned"
//! from "the screen changed".

use std::path::Path;

use crate::png_io;

/// A screenshot scaled to [`ScreenPixels::WIDTH`] pixels wide (aspect kept),
/// RGBA with premultiplied alpha, like the CoreGraphics bitmap the Swift
/// version drew into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenPixels {
    pub pixels: Vec<u8>,
    pub height: usize,
}

impl ScreenPixels {
    /// Share of the screen that may change while it still counts as settled.
    pub const SMALL_CHANGE: f64 = 0.01;
    pub const WIDTH: usize = 200;
    /// A cell counts as changed when R, G and B moved by more than this in total.
    pub const TOLERANCE: i32 = 24;

    /// Reads and reduces a PNG file; None when it cannot be read.
    pub fn from_file(png: &Path) -> Option<Self> {
        Self::from_png(&std::fs::read(png).ok()?)
    }

    /// Reduces PNG bytes; None when they are not a readable image.
    pub fn from_png(bytes: &[u8]) -> Option<Self> {
        let bitmap = png_io::decode(bytes)?;
        let w = Self::WIDTH;
        let h = (bitmap.height as usize * w / bitmap.width as usize).max(1);
        let small = png_io::resize(&bitmap, w as u32, h as u32, png_io::FAST)?;
        let mut pixels = small.to_rgba();
        for px in pixels.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            if a != 255 {
                for c in &mut px[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
        }
        Some(Self { pixels, height: h })
    }

    /// A grid from raw RGBA cells, [`Self::WIDTH`] wide (for tests and
    /// callers that already hold a reduced frame).
    pub fn from_rgba(pixels: Vec<u8>) -> Self {
        let height = pixels.len() / 4 / Self::WIDTH;
        Self { pixels, height }
    }

    /// Share of grid cells whose colour moved by more than a small
    /// tolerance. 1 when the grids differ in size.
    pub fn changed_fraction(&self, other: &ScreenPixels) -> f64 {
        if other.height != self.height || other.pixels.len() != self.pixels.len() || self.pixels.is_empty() {
            return 1.0;
        }
        let changed = self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<4>().0.iter())
            .filter(|(a, b)| {
                let d = (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs();
                d > Self::TOLERANCE
            })
            .count();
        changed as f64 / (self.pixels.len() / 4) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png_io::testing::solid;

    #[test]
    fn grid_is_200_wide_and_keeps_the_aspect() {
        let p = ScreenPixels::from_png(&solid(1206, 2622, [10, 20, 30], None)).unwrap();
        assert_eq!(p.height, 2622 * 200 / 1206);
        assert_eq!(p.pixels.len(), 200 * p.height * 4);
        assert_eq!(&p.pixels[..4], &[10, 20, 30, 255]);
        // A very wide image still gets one row.
        assert_eq!(ScreenPixels::from_png(&solid(1000, 2, [0, 0, 0], None)).unwrap().height, 1);
        assert!(ScreenPixels::from_png(b"nope").is_none());
    }

    #[test]
    fn identical_frames_do_not_change() {
        let a = ScreenPixels::from_png(&solid(400, 800, [200, 200, 200], None)).unwrap();
        assert_eq!(a.changed_fraction(&a.clone()), 0.0);
    }

    #[test]
    fn a_small_spinner_is_a_small_change_and_a_new_screen_is_not() {
        let base = ScreenPixels::from_png(&solid(400, 800, [255, 255, 255], None)).unwrap();
        let spinner =
            ScreenPixels::from_png(&solid(400, 800, [255, 255, 255], Some((190, 390, 20, 20, [0, 0, 0])))).unwrap();
        let f = spinner.changed_fraction(&base);
        assert!(f > 0.0 && f <= ScreenPixels::SMALL_CHANGE, "{f}");
        let other = ScreenPixels::from_png(&solid(400, 800, [0, 0, 255], None)).unwrap();
        assert_eq!(other.changed_fraction(&base), 1.0);
    }

    #[test]
    fn tiny_colour_noise_is_tolerated() {
        let a = ScreenPixels::from_png(&solid(400, 800, [100, 100, 100], None)).unwrap();
        let b = ScreenPixels::from_png(&solid(400, 800, [108, 108, 108], None)).unwrap();
        assert_eq!(a.changed_fraction(&b), 0.0, "8+8+8 = 24 is within the tolerance");
        let c = ScreenPixels::from_png(&solid(400, 800, [109, 108, 108], None)).unwrap();
        assert_eq!(a.changed_fraction(&c), 1.0);
    }

    #[test]
    fn different_sizes_count_as_all_changed() {
        let a = ScreenPixels::from_png(&solid(400, 800, [0, 0, 0], None)).unwrap();
        let b = ScreenPixels::from_png(&solid(800, 400, [0, 0, 0], None)).unwrap();
        assert_eq!(a.changed_fraction(&b), 1.0);
    }

    #[test]
    fn alpha_is_premultiplied() {
        let p = ScreenPixels::from_png(&crate::png_io::testing::half_filled(400, 10)).unwrap();
        // The right half is transparent black: premultiplied, all zero.
        let last = &p.pixels[p.pixels.len() - 4..];
        assert_eq!(last, &[0, 0, 0, 0]);
    }
}
