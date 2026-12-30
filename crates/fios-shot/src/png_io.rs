//! PNG reading, writing and resizing with the `png` and
//! `fast_image_resize` crates (the Swift version used ImageIO and
//! CoreGraphics).

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

/// A decoded image, 8 bits per channel: RGB, or RGBA when the PNG has alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// 3 (RGB) or 4 (RGBA).
    pub channels: u8,
    pub data: Vec<u8>,
}

impl Bitmap {
    fn pixel_type(&self) -> PixelType {
        if self.channels == 4 { PixelType::U8x4 } else { PixelType::U8x3 }
    }

    /// All transparent.
    pub fn clear(width: u32, height: u32) -> Self {
        Self { width, height, channels: 4, data: vec![0; width as usize * height as usize * 4] }
    }

    /// Draws `top` over this RGBA image, its left upper corner at (x, y).
    /// What falls outside is left out.
    pub fn draw(&mut self, top: &Bitmap, x: i64, y: i64) {
        let n = top.channels as usize;
        for ty in 0..top.height as i64 {
            for tx in 0..top.width as i64 {
                let (px, py) = (x + tx, y + ty);
                if px < 0 || py < 0 || px >= self.width as i64 || py >= self.height as i64 {
                    continue;
                }
                let from = (ty as usize * top.width as usize + tx as usize) * n;
                let over = &top.data[from..from + n];
                let alpha = if n == 4 { over[3] as u32 } else { 255 };
                if alpha == 0 {
                    continue;
                }
                let to = (py as usize * self.width as usize + px as usize) * 4;
                let under = &mut self.data[to..to + 4];
                // "Over", with colours not multiplied by alpha, as in a PNG.
                let below = under[3] as u32 * (255 - alpha);
                let total = alpha * 255 + below;
                for c in 0..3 {
                    let sum = over[c] as u32 * alpha * 255 + under[c] as u32 * below;
                    under[c] = ((sum + total / 2) / total) as u8;
                }
                under[3] = ((total + 127) / 255) as u8;
            }
        }
    }

    /// The part of this RGBA image with at least this alpha: x, y, width, height.
    pub fn drawn(&self, alpha: u8) -> [u32; 4] {
        let (mut left, mut top, mut right, mut bottom) = (self.width, self.height, 0, 0);
        for (i, px) in self.data.as_chunks::<4>().0.iter().enumerate() {
            if px[3] >= alpha {
                let (x, y) = (i as u32 % self.width, i as u32 / self.width);
                (left, top) = (left.min(x), top.min(y));
                (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
            }
        }
        if right == 0 { [0, 0, self.width, self.height] } else { [left, top, right - left, bottom - top] }
    }

    /// One part of the image.
    pub fn cut(&self, [x, y, width, height]: [u32; 4]) -> Self {
        let n = self.channels as usize;
        let mut data = Vec::with_capacity(width as usize * height as usize * n);
        for row in y..y + height {
            let from = (row as usize * self.width as usize + x as usize) * n;
            data.extend_from_slice(&self.data[from..from + width as usize * n]);
        }
        Self { width, height, channels: self.channels, data }
    }

    /// RGBA, 4 bytes per pixel, alpha 255 where the image had none.
    pub fn to_rgba(&self) -> Vec<u8> {
        if self.channels == 4 {
            return self.data.clone();
        }
        let mut out = Vec::with_capacity(self.data.len() / 3 * 4);
        for px in self.data.as_chunks::<3>().0 {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        out
    }
}

/// Width and height from the PNG header, without decoding the pixels.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
    let info = reader.info();
    Some((info.width, info.height))
}

/// Decodes any PNG (palette, grey, 16-bit, with or without alpha) to 8-bit
/// RGB or RGBA.
pub fn decode(bytes: &[u8]) -> Option<Bitmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    buf.truncate(frame.buffer_size());
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 {
        return None;
    }
    let (channels, data) = match frame.color_type {
        png::ColorType::Rgb => (3, buf),
        png::ColorType::Rgba => (4, buf),
        png::ColorType::Grayscale => (3, buf.iter().flat_map(|&g| [g, g, g]).collect()),
        png::ColorType::GrayscaleAlpha => {
            (4, buf.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect())
        }
        png::ColorType::Indexed => return None, // EXPAND turns palettes into RGB(A)
    };
    if data.len() != w as usize * h as usize * channels as usize {
        return None;
    }
    Some(Bitmap { width: w, height: h, channels, data })
}

/// Encodes 8-bit RGB or RGBA as PNG.
pub fn encode(b: &Bitmap) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, b.width, b.height);
        enc.set_color(if b.channels == 4 { png::ColorType::Rgba } else { png::ColorType::Rgb });
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(&b.data).ok()?;
        writer.finish().ok()?;
    }
    Some(out)
}

/// Resizes to `width` × `height` with `alg`.
pub fn resize(b: &Bitmap, width: u32, height: u32, alg: ResizeAlg) -> Option<Bitmap> {
    let src = ImageRef::new(b.width, b.height, &b.data, b.pixel_type()).ok()?;
    let mut dst = Image::new(width.max(1), height.max(1), b.pixel_type());
    let options = ResizeOptions::new().resize_alg(alg);
    Resizer::new().resize(&src, &mut dst, &options).ok()?;
    Some(Bitmap { width: dst.width(), height: dst.height(), channels: b.channels, data: dst.into_vec() })
}

/// High-quality downscaling for screenshots agents read (ImageIO's
/// thumbnailer filters similarly).
pub const QUALITY: ResizeAlg = ResizeAlg::Convolution(FilterType::Lanczos3);

/// Cheap downscaling for comparison grids (CoreGraphics' low interpolation
/// quality).
pub const FAST: ResizeAlg = ResizeAlg::Interpolation(FilterType::Bilinear);

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A PNG of `w` × `h`: the left half one colour, the right half another
    /// (like the Swift tests' half-filled image).
    pub fn half_filled(w: u32, h: u32) -> Vec<u8> {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    data.extend_from_slice(&[26, 153, 77, 255]);
                } else {
                    data.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        encode(&Bitmap { width: w, height: h, channels: 4, data }).unwrap()
    }

    /// A solid RGB PNG with an optional rectangle of another colour.
    pub fn solid(w: u32, h: u32, bg: [u8; 3], rect: Option<(u32, u32, u32, u32, [u8; 3])>) -> Vec<u8> {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = match rect {
                    Some((rx, ry, rw, rh, c)) if x >= rx && x < rx + rw && y >= ry && y < ry + rh => c,
                    _ => bg,
                };
                data.extend_from_slice(&c);
            }
        }
        encode(&Bitmap { width: w, height: h, channels: 3, data }).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_reads_grey() {
        let png = testing::solid(10, 6, [1, 2, 3], None);
        assert_eq!(dimensions(&png), Some((10, 6)));
        let b = decode(&png).unwrap();
        assert_eq!((b.width, b.height, b.channels), (10, 6, 3));
        assert_eq!(&b.data[..3], &[1, 2, 3]);
        assert_eq!(b.to_rgba()[..4], [1, 2, 3, 255]);

        let grey = {
            let mut out = Vec::new();
            let mut enc = png::Encoder::new(&mut out, 2, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[0x80, 0, 0xff, 0xff]).unwrap();
            w.finish().unwrap();
            out
        };
        let g = decode(&grey).unwrap();
        assert_eq!(g.data, vec![0x80, 0x80, 0x80, 0xff, 0xff, 0xff]);
        assert!(decode(b"not a png").is_none());
    }

    #[test]
    fn resizes() {
        let b = decode(&testing::half_filled(40, 20)).unwrap();
        let r = resize(&b, 10, 5, QUALITY).unwrap();
        assert_eq!((r.width, r.height, r.channels, r.data.len()), (10, 5, 4, 200));
    }
}
