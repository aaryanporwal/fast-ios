//! The fast-ios tiger: the menu bar template image, and tinted copies of it
//! for the panel (white on the accent, or the text colour on grey), as the
//! SwiftUI app tinted its template image with the foreground style.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use gpui::{App, Global, Hsla, Image, ImageFormat, Rgba};
use gpui_status_item::TemplateImage;

/// The 18 pt template image, 1x.
pub const TEMPLATE_1X: &[u8] = include_bytes!("../../../packaging/app/MenuBarIcon.png");
/// The 18 pt template image, 2x.
pub const TEMPLATE_2X: &[u8] = include_bytes!("../../../packaging/app/MenuBarIcon@2x.png");

/// The menu bar image: the tiger template, drawn by AppKit in the menu
/// bar's text colour. Every build shows it, bundled or run from source.
pub fn menu_bar_image() -> TemplateImage {
    TemplateImage::from_pngs([TEMPLATE_1X, TEMPLATE_2X], (18.0, 18.0))
}

/// Recolours a template PNG: every pixel takes `rgba`'s colour and keeps its
/// own alpha (scaled by `rgba`'s). Returns an RGBA PNG.
pub fn tint(png_bytes: &[u8], rgba: [u8; 4]) -> Result<Vec<u8>, String> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().ok_or("image too large")?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let pixels = (info.width * info.height) as usize;
    let alpha: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf.as_chunks::<4>().0.iter().take(pixels).map(|p| p[3]).collect(),
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().take(pixels).map(|p| p[1]).collect(),
        // No alpha: dark pixels are the drawing.
        png::ColorType::Grayscale => buf.iter().take(pixels).map(|v| 255 - v).collect(),
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().take(pixels).map(|p| 255 - p[1]).collect(),
        png::ColorType::Indexed => return Err("indexed PNG was not expanded".into()),
    };
    let mut out_pixels = Vec::with_capacity(pixels * 4);
    for a in alpha {
        let a = (u16::from(a) * u16::from(rgba[3]) / 255) as u8;
        out_pixels.extend_from_slice(&[rgba[0], rgba[1], rgba[2], a]);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, info.width, info.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&out_pixels).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn to_rgba8(color: Hsla) -> [u8; 4] {
    let c: Rgba = color.into();
    let q = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    [q(c.r), q(c.g), q(c.b), q(c.a)]
}

#[derive(Default)]
struct Cache(HashMap<[u8; 4], Arc<Image>>);

impl Global for Cache {}

/// The 2x tiger in `color`, made once per colour.
pub fn image(cx: &mut App, color: Hsla) -> Option<Arc<Image>> {
    let key = to_rgba8(color);
    if let Some(found) = cx.try_global::<Cache>().and_then(|c| c.0.get(&key)) {
        return Some(found.clone());
    }
    let bytes = match tint(TEMPLATE_2X, key) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!("could not tint the tiger: {e}");
            return None;
        }
    };
    let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes));
    cx.default_global::<Cache>().0.insert(key, image.clone());
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        (info.width, info.height, buf)
    }

    #[test]
    fn tint_keeps_the_shape_and_takes_the_colour() {
        let (w, h, original) = decode(TEMPLATE_2X);
        let tinted = tint(TEMPLATE_2X, [255, 0, 0, 255]).unwrap();
        let (tw, th, pixels) = decode(&tinted);
        assert_eq!((tw, th), (w, h));
        let mut drawn = 0;
        for (src, dst) in original.as_chunks::<4>().0.iter().zip(pixels.as_chunks::<4>().0) {
            assert_eq!(src[3], dst[3], "alpha is kept");
            assert_eq!(&dst[..3], &[255, 0, 0]);
            if dst[3] > 0 {
                drawn += 1;
            }
        }
        assert!(drawn > 0, "the tiger has visible pixels");
    }

    #[test]
    fn tint_scales_alpha() {
        let tinted = tint(TEMPLATE_1X, [0, 0, 0, 128]).unwrap();
        let (_, _, original) = decode(TEMPLATE_1X);
        let (_, _, pixels) = decode(&tinted);
        let max_src = original.as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap();
        let max_dst = pixels.as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap();
        assert!(max_dst <= max_src / 2 + 1);
    }

    #[test]
    fn rejects_garbage() {
        assert!(tint(b"not a png", [0, 0, 0, 255]).is_err());
    }
}
