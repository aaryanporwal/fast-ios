//! `shot --frame`: the picture of the screen inside the device's frame.
//!
//! The frame is Xcode's own flat art, read from this Mac and never copied
//! into fast-ios: a simulator's device type names a "chrome" for each of
//! its screens (an iPhone Duo has one for closed and one for open), a
//! folder with PDFs of the frame and its buttons and a `chrome.json` that
//! says where they go. The rounded corners and the punch hole or Dynamic
//! Island are in the screenshot already, from simctl's `--mask=alpha`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use fios_core::model::SimDevice;
use fios_host::shell::{self, Cmd};
use fios_sim::displays::Display;
use fios_sim::{helpers, simctl};
use serde::Deserialize;
use serde_json::Value;

use crate::png_io::{self, Bitmap};

const CHROME_FOLDER: &str = "/Library/Developer/DeviceKit/Chrome";
const RASTER_SOURCE: &str = include_str!("../helpers/raster.m");

/// Alpha from which art counts as solid rather than shadow.
const SOLID: u8 = 200;

/// Where the screen is in the framed picture: x, y, width and height in pixels.
pub type Rect = [u32; 4];

/// The parts of `chrome.json` a still picture needs. Sizes are in points of
/// the art, whose screen need not be the device's own size in points.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Chrome {
    images: Images,
    #[serde(default)]
    inputs: Vec<Button>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Images {
    /// The whole frame, opaque black where the screen goes.
    composite: String,
    sizing: Sizing,
}

/// From the edge of the composite to the screen.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sizing {
    left_width: f64,
    right_width: f64,
    top_height: f64,
    bottom_height: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Button {
    image: String,
    /// The edge it is on: left, right, top or bottom.
    anchor: String,
    /// Which end of the edge the offset counts from: leading or trailing.
    align: String,
    #[serde(default)]
    on_top: bool,
    offsets: Offsets,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct Offsets {
    normal: Point,
    /// Where Device Hub moves it under the pointer: further out.
    #[serde(default)]
    rollover: Option<Point>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct Point {
    x: f64,
    y: f64,
}

/// The frame of one screen.
struct Art {
    /// The folder with the PDFs.
    resources: PathBuf,
    chrome: Chrome,
}

/// Whether Xcode has a frame for `device`: asked before the app is
/// installed and photographed for nothing.
pub async fn check(device: &SimDevice) -> Result<(), FiosError> {
    load(device, None).await.map(|_| ())
}

async fn load(device: &SimDevice, display: Option<&Display>) -> Result<Art, FiosError> {
    let folder = chrome_folder(device, display).await?;
    let resources = folder.join("Contents/Resources");
    let unreadable = |e: String| FiosError::internal(format!("Cannot read Xcode's frame {}: {e}", folder.display()));
    let json = std::fs::read(resources.join("chrome.json")).map_err(|e| unreadable(e.to_string()))?;
    let json: Value = serde_json::from_slice(&json).map_err(|e| unreadable(e.to_string()))?;
    // Older devices' frames come in nine pieces instead of one picture.
    if json.pointer("/images/composite").is_none() {
        return Err(no_frame(device));
    }
    let chrome = serde_json::from_value(json).map_err(|e| unreadable(e.to_string()))?;
    Ok(Art { resources, chrome })
}

fn no_frame(device: &SimDevice) -> FiosError {
    // A leased simulator has a name of its own, so say the model.
    let model = device.device_type_identifier.as_deref().and_then(|t| t.rsplit('.').next());
    FiosError::simulator(format!(
        "Xcode has no one-piece frame for {}, and fast-ios can use only those. iPhone Duo and iPhone 18 Pro have one. Leave out --frame, or use another simulator.",
        model.map_or_else(|| device.name.clone(), |m| m.replace('-', " "))
    ))
}

/// Puts the screenshot at `png`, taken with `--mask=alpha`, inside the
/// frame of `device`. `display` is the screen photographed, None when
/// devicectl could not be asked. Returns where the screen is in the result.
pub async fn add(png: &Path, device: &SimDevice, display: Option<&Display>) -> Result<Rect, FiosError> {
    let Art { resources, chrome: art } = load(device, display).await?;
    let bad_png = || FiosError::internal(format!("Cannot read the screenshot {}.", png.display()));
    let shot = png_io::decode(&std::fs::read(png)?).ok_or_else(bad_png)?;
    let turn = display.and_then(|d| d.turned).unwrap_or(if shot.width > shot.height { 270 } else { 0 });
    let screen = turned(&shot, 360 - turn);

    // The size of the art tells the scale, so it is drawn once small.
    let folder = tempfile::tempdir()?;
    let pdf = |name: &str| resources.join(format!("{name}.pdf"));
    let measure = rasterize(folder.path(), &[pdf(&art.images.composite)], 1.0).await?;
    let scale = scale(&screen, (measure[0].width, measure[0].height), art.images.sizing);
    let mut files = vec![pdf(&art.images.composite)];
    files.extend(art.inputs.iter().map(|b| pdf(&b.image)));
    let mut images = rasterize(folder.path(), &files, scale).await?;
    let composite = images.remove(0);

    let (framed, rect) = compose(&screen, &composite, &art, &images, scale);
    let rect = turned_rect(rect, (framed.width, framed.height), turn);
    let framed = turned(&framed, turn);
    let encoded = png_io::encode(&framed)
        .ok_or_else(|| FiosError::internal(format!("Cannot write the framed screenshot {}.", png.display())))?;
    std::fs::write(png, encoded)?;
    Ok(rect)
}

/// Pixels per point of the art, so that its screen is at least as large as
/// the real one both ways. The sides can differ by a few pixels.
fn scale(screen: &Bitmap, composite: (u32, u32), s: Sizing) -> f64 {
    let across = screen.width as f64 / (composite.0 as f64 - s.left_width - s.right_width).max(1.0);
    let down = screen.height as f64 / (composite.1 as f64 - s.top_height - s.bottom_height).max(1.0);
    across.max(down)
}

/// The picture with everything upright as the art has it, cut to what is
/// drawn, and where the screen is in it.
fn compose(screen: &Bitmap, composite: &Bitmap, art: &Chrome, buttons: &[Bitmap], scale: f64) -> (Bitmap, Rect) {
    let s = art.images.sizing;
    // Buttons can stick out of the composite.
    let margin = buttons.iter().map(|b| b.width.max(b.height)).max().unwrap_or(0);
    let mut canvas = Bitmap::clear(composite.width + 2 * margin, composite.height + 2 * margin);
    let place = |b: &Button, offset: Point, image: &Bitmap| {
        let (w, h) = (composite.width as f64, composite.height as f64);
        let (bw, bh) = (image.width as f64, image.height as f64);
        let (x, y) = (offset.x * scale, offset.y * scale);
        // Along its edge the offset is where the button starts; across it,
        // where its middle is.
        let along = |offset: f64, edge: f64, size: f64| {
            if b.align == "trailing" { edge + offset - size } else { offset }
        };
        let (left, top) = match b.anchor.as_str() {
            "left" => (x - bw / 2.0, along(y, h, bh)),
            "right" => (w + x - bw / 2.0, along(y, h, bh)),
            "bottom" => (along(x, w, bw), h + y - bh / 2.0),
            _ => (along(x, w, bw), y - bh / 2.0),
        };
        (left.round() as i64 + margin as i64, top.round() as i64 + margin as i64)
    };
    // The open Duo's buttons are flush with the frame until the pointer is
    // on them, so only their shadow would show. Theirs go where they show.
    let edge = composite.drawn(SOLID);
    let hidden = |image: &Bitmap, (x, y): (i64, i64)| {
        let [bx, by, bw, bh] = image.drawn(SOLID).map(i64::from);
        let [ex, ey, ew, eh] = edge.map(|v| v as i64);
        let (x, y) = (x - margin as i64 + bx, y - margin as i64 + by);
        x >= ex && y >= ey && x + bw <= ex + ew && y + bh <= ey + eh
    };
    let draw = |canvas: &mut Bitmap, on_top: bool| {
        for (b, image) in art.inputs.iter().zip(buttons).filter(|(b, _)| b.on_top == on_top) {
            let (mut x, mut y) = place(b, b.offsets.normal, image);
            if let Some(out) = b.offsets.rollover
                && !on_top
                && hidden(image, (x, y))
            {
                (x, y) = place(b, out, image);
            }
            canvas.draw(image, x, y);
        }
    };
    draw(&mut canvas, false);
    canvas.draw(composite, margin as i64, margin as i64);
    // In the middle of the art's own screen, which may be a few pixels larger.
    let middle = |from: f64, to: f64, size: u32| ((from * scale + to - size as f64) / 2.0).round() as i64;
    let x = middle(s.left_width, composite.width as f64 - s.right_width * scale, screen.width) + margin as i64;
    let y = middle(s.top_height, composite.height as f64 - s.bottom_height * scale, screen.height) + margin as i64;
    canvas.draw(screen, x, y);
    draw(&mut canvas, true);

    let [left, top, width, height] = canvas.drawn(1);
    let rect = [(x - left as i64).max(0) as u32, (y - top as i64).max(0) as u32, screen.width, screen.height];
    (canvas.cut([left, top, width, height]), rect)
}

/// `b` turned clockwise by a multiple of 90°.
fn turned(b: &Bitmap, degrees: u32) -> Bitmap {
    let n = b.channels as usize;
    let (w, h) = (b.width as usize, b.height as usize);
    let quarter = degrees / 90 % 4;
    if quarter == 0 {
        return b.clone();
    }
    let (nw, nh) = if quarter == 2 { (w, h) } else { (h, w) };
    let mut data = Vec::with_capacity(b.data.len());
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match quarter {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            let at = (sy * w + sx) * n;
            data.extend_from_slice(&b.data[at..at + n]);
        }
    }
    Bitmap { width: nw as u32, height: nh as u32, channels: b.channels, data }
}

/// Where `rect` is once a picture of `size` is turned clockwise.
fn turned_rect([x, y, w, h]: Rect, (width, height): (u32, u32), degrees: u32) -> Rect {
    match degrees / 90 % 4 {
        1 => [height - y - h, x, h, w],
        2 => [width - x - w, height - y - h, w, h],
        3 => [y, width - x - w, h, w],
        _ => [x, y, w, h],
    }
}

/// Each PDF as a bitmap at `scale` pixels per point.
async fn rasterize(folder: &Path, pdfs: &[PathBuf], scale: f64) -> Result<Vec<Bitmap>, FiosError> {
    let tool = helpers::compiled(
        "raster",
        RASTER_SOURCE,
        &[
            "clang",
            "-fobjc-arc",
            "-Os",
            "-framework",
            "Foundation",
            "-framework",
            "CoreGraphics",
            "-framework",
            "ImageIO",
        ],
    )
    .await?;
    let outputs: Vec<PathBuf> = (0..pdfs.len()).map(|i| folder.join(format!("{i}.png"))).collect();
    let mut cmd = Cmd::new(tool.to_string_lossy()).arg(format!("{scale}")).timeout(Duration::from_secs(60));
    for (pdf, png) in pdfs.iter().zip(&outputs) {
        cmd = cmd.args([pdf.to_string_lossy(), png.to_string_lossy()]);
    }
    shell::run(cmd).await?;
    outputs
        .iter()
        .zip(pdfs)
        .map(|(png, pdf)| {
            png_io::decode(&std::fs::read(png)?)
                .ok_or_else(|| FiosError::internal(format!("Cannot draw Xcode's frame art {}.", pdf.display())))
        })
        .collect()
}

/// The folder of the frame that belongs to the screen photographed.
async fn chrome_folder(device: &SimDevice, display: Option<&Display>) -> Result<PathBuf, FiosError> {
    let none = || no_frame(device);
    let identifier = device.device_type_identifier.as_deref().ok_or_else(none)?;
    let listed: Value =
        serde_json::from_slice(&simctl::simctl(["list", "devicetypes", "-j"]).await?.stdout).unwrap_or_default();
    let bundle = listed["devicetypes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["identifier"] == identifier)
        .and_then(|t| t["bundlePath"].as_str())
        .ok_or_else(none)?;
    let read = |file: &str| -> Option<Value> {
        plist::from_file(Path::new(bundle).join("Contents/Resources").join(file)).ok()
    };
    let name = read("capabilities.plist")
        .and_then(|c| chrome_of(&c, display.map(|d| d.name.as_str())))
        .or_else(|| read("profile.plist")?["chromeIdentifier"].as_str().map(str::to_string))
        .ok_or_else(none)?;
    let folder = name.rsplit('.').next().unwrap_or(&name);
    let folder = Path::new(CHROME_FOLDER).join(format!("{folder}.devicechrome"));
    if folder.is_dir() { Ok(folder) } else { Err(none()) }
}

/// The chrome that capabilities.plist names for a screen (its first
/// built-in one when `screen` is None).
fn chrome_of(capabilities: &Value, screen: Option<&str>) -> Option<String> {
    let displays = capabilities.get("displays").or_else(|| capabilities.pointer("/capabilities/displays"))?;
    let displays: Vec<&Value> = match displays {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) => o.values().collect(),
        _ => return None,
    };
    displays
        .into_iter()
        .filter(|d| d["displayType"] == "integrated")
        .find(|d| screen.is_none_or(|s| d["displayName"] == s))?["chromeIdentifier"]
        .as_str()
        .map(str::to_string)
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;
