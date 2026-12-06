# /// script
# dependencies = ["opencv-python-headless", "numpy", "pillow"]
# ///
"""Cut the tiger out of its dark background: an alpha PNG and the outer outline.

uv run scripts/trace-tiger.py <art.png> packaging/app/TigerLogo.png crates/fios-bar/src/intro_outline.rs
"""
import sys
import cv2
import numpy as np
from PIL import Image

src, out_png, out_rs = sys.argv[1:4]
img = np.asarray(Image.open(src).convert("RGB")).astype(np.float32)
h, w, _ = img.shape
bg = np.median(np.concatenate([img[:40, :40].reshape(-1, 3), img[:40, -40:].reshape(-1, 3), img[-40:, :40].reshape(-1, 3)]), axis=0)
diff = np.abs(img - bg).max(axis=2)
alpha = np.clip((diff - 30) / 50, 0, 1)
solid = (alpha > 0.5).astype(np.uint8)
n, labels, stats, _ = cv2.connectedComponentsWithStats(solid, 8)
biggest = 1 + int(np.argmax(stats[1:, cv2.CC_STAT_AREA]))
keep = (labels == biggest).astype(np.uint8)
# Holes inside the tiger (eye, stripes, mouth) stay transparent; anything outside it goes.
contours, _ = cv2.findContours(keep, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_NONE)
outer = max(contours, key=cv2.contourArea)
region = np.zeros_like(keep)
cv2.drawContours(region, [outer], -1, 1, thickness=cv2.FILLED)
region = cv2.dilate(region, np.ones((5, 5), np.uint8))
alpha = alpha * region
x, y, bw, bh = cv2.boundingRect(outer)
pad = 8
x0, y0, x1, y1 = max(x - pad, 0), max(y - pad, 0), min(x + bw + pad, w), min(y + bh + pad, h)
a = alpha[y0:y1, x0:x1, None]
rgb = img[y0:y1, x0:x1]
safe = np.where(a > 0.02, a, 1)
rgb = np.clip((rgb - bg * (1 - a)) / safe, 0, 255)
rgba = np.concatenate([rgb, a * 255], axis=2).astype(np.uint8)
logo = Image.fromarray(rgba, "RGBA")
size = 512
scale = size / logo.width
logo = logo.resize((size, round(logo.height * scale)), Image.LANCZOS)
logo.save(out_png, optimize=True)
lw, lh = logo.size
eps = 1.2 / scale  # about 1.2 px at the 512 px logo size
poly = cv2.approxPolyDP(outer, eps, True).reshape(-1, 2).astype(np.float64)
poly[:, 0] = (poly[:, 0] - x0) / (x1 - x0)
poly[:, 1] = (poly[:, 1] - y0) / (y1 - y0)
with open(out_rs, "w") as f:
    f.write("//! The tiger's outer outline for the first-launch intro (made by\n")
    f.write("//! `scripts/trace-tiger.py`; do not edit).\n\n")
    f.write("/// Width over height of `packaging/app/TigerLogo.png`.\n")
    f.write(f"pub const ASPECT: f64 = {lw / lh:.6f};\n")
    f.write("/// The outline: x and y from 0 to 1 across the logo image, y going down.\n")
    f.write(f"pub const OUTLINE: [(f64, f64); {len(poly)}] = [\n")
    for px, py in poly:
        f.write(f"    ({px:.4f}, {py:.4f}),\n")
    f.write("];\n")
print(f"logo {lw}x{lh}, outline {len(poly)} points, bg {bg}")
