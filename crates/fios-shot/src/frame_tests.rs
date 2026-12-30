use super::*;

const GREY: [u8; 4] = [44, 44, 44, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn filled(width: u32, height: u32, color: [u8; 4]) -> Bitmap {
    Bitmap { width, height, channels: 4, data: color.repeat(width as usize * height as usize) }
}

fn at(b: &Bitmap, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize * b.width as usize + x as usize) * 4;
    b.data[i..i + 4].try_into().unwrap()
}

/// Like the closed Duo's: a volume button on top, the power button right.
fn art() -> Chrome {
    serde_json::from_value(serde_json::json!({
        "identifier": "com.apple.dt.devicekit.chrome.phone15",
        "images": {"composite": "PhoneComposite", "screen": "Screen",
            "sizing": {"leftWidth": 3, "rightWidth": 2, "topHeight": 2, "bottomHeight": 2}},
        "inputs": [
            {"name": "volume-up", "image": "Vol BTN", "onTop": false, "anchor": "top", "align": "leading",
             "offsets": {"normal": {"x": 10, "y": 0}, "rollover": {"x": 10, "y": 2}}},
            {"name": "power", "image": "X_Power BTN", "onTop": false, "anchor": "right", "align": "leading",
             "offsets": {"normal": {"x": 0, "y": 8}, "rollover": {"x": 0, "y": 8}}}]
    }))
    .unwrap()
}

/// A 25 × 34 pt frame around a 20 × 30 pt screen, 2 pixels per point.
fn framed(screen: &Bitmap) -> (Bitmap, Rect) {
    let mut composite = filled(50, 68, GREY);
    composite.draw(&filled(40, 60, BLACK), 6, 4);
    let art = art();
    let scale = scale(screen, (25, 34), art.images.sizing);
    assert_eq!(scale, 2.0);
    compose(screen, &composite, &art, &[filled(12, 4, RED), filled(4, 16, RED)], scale)
}

#[test]
fn the_screen_sits_in_the_frame_and_buttons_stick_out_behind_it() {
    let mut screen = filled(40, 60, BLUE);
    screen.data[..4].fill(0); // a cut corner
    let (picture, rect) = framed(&screen);
    // Cut to what is drawn: half of each button, 2 px, sticks out.
    assert_eq!((picture.width, picture.height), (52, 70));
    assert_eq!(rect, [6, 6, 40, 60]);
    assert_eq!(at(&picture, 6, 6), BLACK, "the frame shows in the screen's cut corner");
    assert_eq!(at(&picture, 7, 6), BLUE);
    assert_eq!(at(&picture, 45, 65), BLUE);
    assert_eq!(at(&picture, 46, 65), GREY);
    // Volume starts 10 pt along the top; power 8 pt down the right side.
    assert_eq!((at(&picture, 19, 0)[3], at(&picture, 20, 0), at(&picture, 31, 1)), (0, RED, RED));
    assert_eq!(at(&picture, 20, 2), GREY, "behind the frame");
    assert_eq!((at(&picture, 51, 17)[3], at(&picture, 51, 18), at(&picture, 51, 33)), (0, RED, RED));
    assert_eq!(at(&picture, 0, 0)[3], 0);
}

#[test]
fn a_button_flush_with_the_frame_moves_out_until_it_shows() {
    // The open Duo's: 0 pt out at rest, 1 pt with the pointer on it.
    let mut art = art();
    art.inputs.truncate(1);
    art.inputs[0].offsets = Offsets { normal: Point { x: 10.0, y: 1.0 }, rollover: Some(Point { x: 10.0, y: 0.0 }) };
    let picture = compose(&filled(40, 60, BLUE), &filled(50, 68, GREY), &art, &[filled(12, 4, RED)], 2.0).0;
    assert_eq!((picture.height, at(&picture, 20, 0)), (70, RED));
}

#[test]
fn turning_moves_pixels_and_the_screens_place_together() {
    // An open Duo held upright: its picture lies 90° clockwise.
    let upright = framed(&filled(40, 60, BLUE));
    let turned_picture = turned(&upright.0, 90);
    let size = (upright.0.width, upright.0.height);
    assert_eq!((turned_picture.width, turned_picture.height), (size.1, size.0));
    for degrees in [0, 90, 180, 270] {
        let picture = turned(&upright.0, degrees);
        let [x, y, w, h] = turned_rect(upright.1, size, degrees);
        assert_eq!(at(&picture, x, y), BLUE);
        assert_eq!(at(&picture, x + w - 1, y + h - 1), BLUE);
        assert_ne!(at(&picture, x - 1, y), BLUE);
        assert_ne!(at(&picture, x, y - 1), BLUE);
        assert_ne!(at(&picture, x + w, y), BLUE);
        assert_ne!(at(&picture, x, y + h), BLUE);
        assert_eq!(turned(&picture, 360 - degrees), upright.0, "and back");
    }
    // Clockwise: the left upper pixel goes to the right upper corner.
    let mut corner = filled(2, 3, BLACK);
    corner.data[..4].copy_from_slice(&RED);
    assert_eq!(at(&turned(&corner, 90), 2, 0), RED);
}

#[test]
fn art_whose_proportions_are_a_little_off_covers_the_screen() {
    // iPhone 18 Pro: 400 × 872 pt of art for 1206 × 2622 pixels.
    let s = Sizing { left_width: 18.0, right_width: 18.0, top_height: 18.0, bottom_height: 18.0 };
    let screen = Bitmap::clear(1206, 2622);
    assert_eq!(scale(&screen, (436, 908), s), 1206.0 / 400.0);
}

#[test]
fn each_screen_of_a_duo_has_its_own_frame() {
    let c = serde_json::json!({"displays": [
        {"displayName": "TVOut", "displayType": "tvOut"},
        {"displayName": "LCD", "displayType": "integrated", "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone15"},
        {"displayName": "LCD-1", "displayType": "integrated", "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone14"}]});
    let name = |screen| chrome_of(&c, screen).unwrap_or_default();
    assert_eq!(name(Some("LCD")), "com.apple.dt.devicekit.chrome.phone15");
    assert_eq!(name(Some("LCD-1")), "com.apple.dt.devicekit.chrome.phone14");
    assert_eq!(name(None), "com.apple.dt.devicekit.chrome.phone15");
    assert_eq!(chrome_of(&serde_json::json!({}), None), None);
}

#[test]
fn transparent_parts_are_white_in_a_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("s.png");
    std::fs::write(&png, png_io::encode(&Bitmap::clear(8, 8)).unwrap()).unwrap();
    let (jpeg, _) = crate::shot_image::to_jpeg(&png).unwrap();
    // A white 8 × 8 block is one grey level, so black would differ.
    let white = std::fs::read(jpeg).unwrap();
    std::fs::write(&png, png_io::encode(&filled(8, 8, [255; 4])).unwrap()).unwrap();
    let (jpeg, _) = crate::shot_image::to_jpeg(&png).unwrap();
    assert_eq!(white, std::fs::read(jpeg).unwrap());
}
