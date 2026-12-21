#!/usr/bin/env python3
"""Draws the DMG install window art: the dusk slingshot scene and the crate
icon for the Applications alias. All art here is original.

    python3 packaging/dmg/art/draw_scene.py [--font-bold F] [--font F] [--out DIR]

Writes background.png (800x560 pt), background@2x.png and
applications.icns into --out (default packaging/dmg). `cargo xtask dmg`
merges the two backgrounds into one HiDPI TIFF with tiffutil.

The window size and icon places below must match packaging/dmg/layout.py;
after changing them, regenerate the DS_Store with make_layout.sh.
Needs Pillow.
"""

import argparse
import math
import os
import random
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

# Window content size in points, and icon places (icon centres).
W, H = 800, 560
ICON = 128
APP = (178, 330)
APPS = (612, 352)
# Finder draws an icon's name centred below it; the name boards sit there.
LABEL_DY = 82

TITLE = "Ready, aim, install!"
HINT = "Drag the app into the crate to install it"

FONT_CANDIDATES_BOLD = [
    "/System/Library/Fonts/SFNSRounded.ttf",
    "/Library/Fonts/Inter-Bold.otf",
    "/usr/share/fonts/opentype/inter/InterDisplay-Bold.otf",
    "/System/Library/Fonts/Supplemental/Arial Rounded Bold.ttf",
]
FONT_CANDIDATES = [
    "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf",
    "/Library/Fonts/Inter-SemiBold.otf",
    "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
]


def pick(cands, given):
    if given:
        return given
    for c in cands:
        if os.path.exists(c):
            return c
    raise SystemExit("no font found; pass --font-bold and --font")


def lerp(a, b, t):
    return tuple(int(round(x + (y - x) * t)) for x, y in zip(a, b))


def gradient(size, stops):
    """Vertical gradient; stops are (y fraction, rgb)."""
    w, h = size
    col = Image.new("RGB", (1, h))
    px = col.load()
    for y in range(h):
        f = y / (h - 1)
        for (f0, c0), (f1, c1) in zip(stops, stops[1:]):
            if f0 <= f <= f1:
                px[0, y] = lerp(c0, c1, (f - f0) / (f1 - f0 or 1))
                break
    return col.resize((w, h))


def hill(draw, s, base, amp, phase, freq, color, w):
    pts = [(0, H * s)]
    for x in range(0, w + 1, 4):
        xf = x / s
        y = base + amp * math.sin(xf * freq + phase) + amp * 0.45 * math.sin(xf * freq * 2.3 + phase * 1.7)
        pts.append((x, y * s))
    pts.append((w, H * s))
    draw.polygon(pts, fill=color)


def scene(s, bold, regular):
    """The background at scale s (1 = points)."""
    w, h = W * s, H * s
    img = gradient((w, h), [
        (0.00, (34, 28, 74)),
        (0.35, (92, 58, 120)),
        (0.58, (196, 102, 118)),
        (0.72, (247, 168, 110)),
        (1.00, (247, 168, 110)),
    ]).convert("RGBA")

    # Stars in the upper sky.
    rnd = random.Random(7)
    stars = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    sd = ImageDraw.Draw(stars)
    for _ in range(70):
        x, y = rnd.uniform(0, W), rnd.uniform(0, H * 0.33)
        r = rnd.choice([0.6, 0.8, 1.0, 1.3])
        a = int(255 * (1 - y / (H * 0.36)) * rnd.uniform(0.5, 1))
        sd.ellipse([(x - r) * s, (y - r) * s, (x + r) * s, (y + r) * s], fill=(255, 244, 220, a))
    img = Image.alpha_composite(img, stars)

    # Low sun with a glow, behind the hills.
    glow = Image.new("RGBA", (w // 4, h // 4), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    sx, sy = 420 * s / 4, 392 * s / 4
    for r, a in [(110, 40), (70, 60), (45, 90)]:
        rr = r * s / 4
        gd.ellipse([sx - rr, sy - rr, sx + rr, sy + rr], fill=(255, 214, 150, a))
    glow = glow.filter(ImageFilter.GaussianBlur(18 * s / 4)).resize((w, h), Image.BILINEAR)
    img = Image.alpha_composite(img, glow)
    d = ImageDraw.Draw(img)
    r = 34 * s
    d.ellipse([420 * s - r, 392 * s - r, 420 * s + r, 392 * s + r], fill=(255, 226, 168, 255))

    # Hills, far to near.
    hill(d, s, 392, 14, 0.4, 0.011, (150, 86, 124, 255), w)
    hill(d, s, 418, 12, 2.1, 0.016, (96, 58, 98, 255), w)
    hill(d, s, 446, 8, 4.0, 0.009, (58, 42, 72, 255), w)
    d.rectangle([0, 470 * s, w, h], fill=(48, 36, 62, 255))

    # Soft landing spot under the crate.
    spot = Image.new("RGBA", (w // 4, h // 4), (0, 0, 0, 0))
    ImageDraw.Draw(spot).ellipse(
        [(APPS[0] - 110) * s / 4, (APPS[1] + 30) * s / 4, (APPS[0] + 110) * s / 4, (APPS[1] + 80) * s / 4],
        fill=(255, 220, 160, 70))
    spot = spot.filter(ImageFilter.GaussianBlur(10 * s / 4)).resize((w, h), Image.BILINEAR)
    img = Image.alpha_composite(img, spot)

    img = slingshot(img, s)
    img = arc(img, s)
    img = boards(img, s)
    img = text(img, s, bold, regular)
    return img.convert("RGB")


def thick_line(d, pts, width, fill):
    d.line(pts, fill=fill, width=int(width), joint="curve")
    r = width / 2
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - r, y - r, x + r, y + r], fill=fill)


def slingshot(img, s):
    """A wooden slingshot drawn back, the app icon sitting in its pouch
    between the fork arms."""
    layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    P = lambda x, y: (x * s, y * s)
    wood, wood_dark, wood_hi = (140, 88, 50, 255), (92, 56, 34, 255), (186, 128, 76, 255)
    twine = (222, 196, 150, 255)
    cx = APP[0]
    crotch = (cx, 424)
    left_tip, right_tip = (cx - 74, 238), (cx + 74, 238)

    # Handle and fork.
    for width, col in [(28, wood_dark), (21, wood)]:
        thick_line(d, [P(cx, 492), P(*crotch)], width * s, col)
        thick_line(d, [P(*crotch), P(cx - 56, 380), P(cx - 72, 300), P(*left_tip)], (width - 4) * s, col)
        thick_line(d, [P(*crotch), P(cx + 56, 380), P(cx + 72, 300), P(*right_tip)], (width - 4) * s, col)
    thick_line(d, [P(cx - 3, 486), P(cx - 3, 432)], 4 * s, wood_hi)
    thick_line(d, [P(cx - 78, 296), P(cx - 77, 248)], 3 * s, wood_hi)
    thick_line(d, [P(cx + 66, 296), P(cx + 69, 248)], 3 * s, wood_hi)
    # Twine wraps at the tips and on the handle.
    for (x, y) in [left_tip, right_tip]:
        for k in range(3):
            yy = y + 10 + k * 5
            d.line([P(x - 9, yy), P(x + 9, yy - 2)], fill=twine, width=int(2.4 * s))
    for k in range(4):
        yy = 444 + k * 6
        d.line([P(cx - 13, yy), P(cx + 13, yy - 2)], fill=twine, width=int(2.6 * s))
    # Bands from the tips down into the pouch, which peeks out below the icon.
    band = (150, 58, 62, 255)
    pouch_c = (cx - 6, 396)
    thick_line(d, [P(left_tip[0], left_tip[1] + 6), P(pouch_c[0] - 26, pouch_c[1])], 7 * s, band)
    thick_line(d, [P(right_tip[0], right_tip[1] + 6), P(pouch_c[0] + 26, pouch_c[1])], 7 * s, band)
    d.rounded_rectangle([P(pouch_c[0] - 40, pouch_c[1] - 18), P(pouch_c[0] + 40, pouch_c[1] + 16)],
                        radius=14 * s, fill=(104, 62, 40, 255))
    d.rounded_rectangle([P(pouch_c[0] - 34, pouch_c[1] - 12), P(pouch_c[0] + 34, pouch_c[1] + 10)],
                        radius=10 * s, outline=(140, 92, 60, 255), width=int(2 * s))
    shadow = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(shadow).ellipse([P(cx - 60, 484), P(cx + 60, 500)], fill=(20, 12, 28, 110))
    img = Image.alpha_composite(img, shadow.filter(ImageFilter.GaussianBlur(4 * s)))
    return Image.alpha_composite(img, layer)


def arc(img, s):
    """Dotted flight path from the pouch over to the crate, with an arrowhead."""
    layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    p0, p2 = (220, 226), (590, 268)
    p1 = (400, 20)
    pts = []
    n = 400
    for i in range(n + 1):
        t = i / n
        x = (1 - t) ** 2 * p0[0] + 2 * (1 - t) * t * p1[0] + t * t * p2[0]
        y = (1 - t) ** 2 * p0[1] + 2 * (1 - t) * t * p1[1] + t * t * p2[1]
        pts.append((x, y))
    # Even spacing along the curve.
    dist, last, dots = 0.0, pts[0], []
    step = 15
    for p in pts[1:]:
        dist += math.dist(p, last)
        last = p
        if dist >= step:
            dots.append(p)
            dist = 0
    for i, (x, y) in enumerate(dots[:-1]):
        r = 2.2 + 1.4 * (i / len(dots))
        d.ellipse([(x - r) * s, (y - r) * s, (x + r) * s, (y + r) * s], fill=(255, 240, 214, 235))
    # Arrowhead along the tangent at the end.
    (x1, y1), (x2, y2) = pts[-12], pts[-1]
    x2, y2 = x2 + math.cos(math.atan2(y2 - y1, x2 - x1)) * 6, y2 + math.sin(math.atan2(y2 - y1, x2 - x1)) * 6
    ang = math.atan2(y2 - y1, x2 - x1)
    L, Wd = 18, 11
    tip = (x2 + math.cos(ang) * 4, y2 + math.sin(ang) * 4)
    back = (tip[0] - math.cos(ang) * L, tip[1] - math.sin(ang) * L)
    left = (back[0] + math.cos(ang + math.pi / 2) * Wd, back[1] + math.sin(ang + math.pi / 2) * Wd)
    right = (back[0] - math.cos(ang + math.pi / 2) * Wd, back[1] - math.sin(ang + math.pi / 2) * Wd)
    d.polygon([(tip[0] * s, tip[1] * s), (left[0] * s, left[1] * s), (right[0] * s, right[1] * s)],
              fill=(255, 240, 214, 240))
    return Image.alpha_composite(img, layer)


def boards(img, s):
    """Wooden name boards where Finder draws the icon names. Their middle tone
    keeps both black (Light Mode) and white (Dark Mode) names readable."""
    layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    for (cx, cy), half in [(APP, 70), (APPS, 74)]:
        y = cy + LABEL_DY
        box = [(cx - half) * s, (y - 12) * s, (cx + half) * s, (y + 12) * s]
        sh = [box[0], box[1] + 3 * s, box[2], box[3] + 3 * s]
        d.rounded_rectangle(sh, radius=7 * s, fill=(24, 14, 30, 120))
        d.rounded_rectangle(box, radius=7 * s, fill=(156, 111, 67, 255))
        d.line([box[0] + 8 * s, y * s, box[2] - 8 * s, y * s], fill=(146, 102, 60, 255), width=max(1, s))
        for nx in (box[0] + 7 * s, box[2] - 7 * s):
            r = 1.6 * s
            d.ellipse([nx - r, y * s - r, nx + r, y * s + r], fill=(110, 76, 46, 255))
    return Image.alpha_composite(img, layer)


def text(img, s, bold, regular):
    layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    tf = ImageFont.truetype(bold, 40 * s)
    hf = ImageFont.truetype(regular, 16 * s)
    shadow = Image.new("RGBA", img.size, (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sd.text((W / 2 * s, 66 * s), TITLE, font=tf, anchor="mm", fill=(30, 16, 46, 170))
    sd.text((W / 2 * s, 528 * s), HINT, font=hf, anchor="mm", fill=(10, 6, 16, 200))
    img = Image.alpha_composite(img, shadow.filter(ImageFilter.GaussianBlur(3 * s)))
    d.text((W / 2 * s, 62 * s), TITLE, font=tf, anchor="mm", fill=(255, 238, 208, 255))
    d.text((W / 2 * s, 526 * s), HINT, font=hf, anchor="mm", fill=(252, 226, 196, 255))
    return Image.alpha_composite(img, layer)


def crate_icon(px=1024):
    """The Applications icon: a wooden crate with a lilac sprout critter
    peeking over the rim. Drawn on a 1024 grid, supersampled."""
    ss = 2
    S = px * ss / 1024
    img = Image.new("RGBA", (px * ss, px * ss), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    P = lambda x, y: (x * S, y * S)
    R = lambda x0, y0, x1, y1: [x0 * S, y0 * S, x1 * S, y1 * S]

    # Critter behind the front of the crate.
    lilac, lilac_dark, lilac_hi = (184, 156, 230, 255), (136, 108, 190, 255), (214, 196, 246, 255)
    leaf, leaf_dark = (120, 196, 110, 255), (76, 150, 78, 255)
    # Sprout stem and two leaves.
    d.line([P(512, 300), P(512, 210)], fill=leaf_dark, width=int(18 * S))
    d.ellipse(R(396, 160, 512, 230), fill=leaf_dark)
    d.ellipse(R(404, 164, 506, 222), fill=leaf)
    d.ellipse(R(512, 132, 640, 210), fill=leaf_dark)
    d.ellipse(R(518, 136, 632, 202), fill=leaf)
    # Head.
    d.ellipse(R(330, 262, 694, 600), fill=lilac_dark)
    d.ellipse(R(344, 270, 680, 586), fill=lilac)
    d.ellipse(R(392, 296, 520, 380), fill=lilac_hi)
    # Ears.
    d.ellipse(R(322, 300, 392, 400), fill=lilac_dark)
    d.ellipse(R(632, 300, 702, 400), fill=lilac_dark)
    # Eyes with shine, blush, small smile.
    for ex in (440, 584):
        d.ellipse(R(ex - 30, 398, ex + 30, 466), fill=(44, 30, 64, 255))
        d.ellipse(R(ex - 14, 408, ex + 4, 428), fill=(255, 255, 255, 255))
    for bx in (392, 632):
        d.ellipse(R(bx - 30, 470, bx + 30, 496), fill=(240, 150, 190, 200))
    d.arc(R(482, 452, 542, 500), 20, 160, fill=(44, 30, 64, 255), width=int(9 * S))

    # Crate body.
    wood, wood_dark, wood_hi, edge = (196, 140, 82, 255), (146, 98, 54, 255), (222, 172, 112, 255), (104, 68, 38, 255)
    d.rounded_rectangle(R(150, 500, 874, 940), radius=34 * S, fill=edge)
    d.rounded_rectangle(R(166, 516, 858, 924), radius=24 * S, fill=wood)
    # Planks.
    for y in (652, 788):
        d.rectangle(R(166, y - 7, 858, y + 7), fill=wood_dark)
    for y0 in (530, 666, 802):
        d.rectangle(R(190, y0, 834, y0 + 14), fill=wood_hi)
    # Corner posts.
    for x0 in (166, 776):
        d.rectangle(R(x0, 516, x0 + 82, 924), fill=wood_dark)
        d.rectangle(R(x0 + 10, 526, x0 + 72, 914), fill=(176, 122, 70, 255))
    # Diagonal brace.
    d.line([P(262, 900), P(762, 540)], fill=edge, width=int(62 * S))
    d.line([P(262, 900), P(762, 540)], fill=wood_hi, width=int(46 * S))
    # Rim with the critter's paws over it.
    d.rounded_rectangle(R(136, 486, 888, 548), radius=20 * S, fill=edge)
    d.rounded_rectangle(R(148, 494, 876, 538), radius=14 * S, fill=(208, 154, 94, 255))
    for px0 in (392, 568):
        d.ellipse(R(px0, 470, px0 + 70, 530), fill=lilac_dark)
        d.ellipse(R(px0 + 6, 474, px0 + 64, 522), fill=lilac)
    # Nails.
    for x in (207, 817):
        for y in (580, 720, 860):
            d.ellipse(R(x - 10, y - 10, x + 10, y + 10), fill=(90, 84, 92, 255))
    return img.resize((px, px), Image.LANCZOS)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--font-bold")
    ap.add_argument("--font")
    ap.add_argument("--out", default=str(Path(__file__).resolve().parent.parent))
    a = ap.parse_args()
    bold, regular = pick(FONT_CANDIDATES_BOLD, a.font_bold), pick(FONT_CANDIDATES, a.font)
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    big = scene(4, bold, regular)
    big.resize((W * 2, H * 2), Image.LANCZOS).save(out / "background@2x.png")
    big.resize((W, H), Image.LANCZOS).save(out / "background.png")
    icon = crate_icon(1024)
    icon.save(out / "applications.icns", sizes=[(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024)])
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
