#!/usr/bin/env python3
"""Build native desktop icons from scripts/icon_master.png.

Usage (from repo root):
  python3 scripts/icons.py              # slice master -> native/packaging/icons
  python3 scripts/icons.py --regenerate # redraw master, then slice

PNG and ICO are written on every platform. macOS .icns needs `iconutil`
and is skipped with a warning when that tool is missing. Pillow is required.

Design follows the Danmo Novel / DanQing family mode: one rounded square
plus a few circles of different colour and size. The ground is the deep
plum ink shared with Danmo Novel, inside a porcelain squircle bezel; the
mark is a cluster of the three
traditional pigments (朱砂 vermilion, 石青 azurite, 赭石 ochre) descending
in size, so the rhythm survives at 16pt where a detailed scene collapses.
The macOS continuous-curvature squircle is kept because this icon ships
as a desktop .icns / .ico, not as a full-bleed mobile asset.

Everything is drawn at 4x and downsampled once.
"""
from __future__ import annotations

import argparse
import math
import os
import shutil
import subprocess
import sys
import tempfile

from PIL import Image, ImageDraw, ImageFilter

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
MASTER = os.path.join(SCRIPT_DIR, "icon_master.png")
ICON_DIR = os.path.join(SCRIPT_DIR, "..", "native", "packaging", "icons")
PREVIEW = os.path.join(SCRIPT_DIR, "..", "out", "app-icon-preview.png")
SIZE = 1024
SS = 4

# Pigments and ink ground shared with Danmo Novel so the apps read as
# one set: same plum ink, different mark.
INK = (58, 22, 32)          # #3A1620  deep plum ink ground
VERMILION = (201, 55, 86)   # #C93756  朱砂 — the lead orb
AZURITE = (42, 122, 130)    # #2A7A82  石青 — the second orb
OCHRE = (200, 172, 128)     # #C8AC80  赭石 — the small orb
RIM_LIGHT = (250, 250, 251)  # porcelain bezel, lit from above
RIM_SHADE = (196, 196, 199)

# Squircle tuning: 824px artwork centred in the 1024 canvas. The inner
# squircle leaves a bezel of ~8% of the tile, as in the family reference.
SQUIRCLE_HALF = 412
SQUIRCLE_N = 5.0
INNER_HALF = 348

# Orb cluster: (cx, cy, radius, pigment). Sizes descend so the triangle
# reads as one gesture; gaps stay ~25-35px so orbs never fuse at 32pt.
ORBS = [
    (404, 438, 118, VERMILION),
    (642, 484, 96, AZURITE),
    (518, 624, 66, OCHRE),
]


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def _squircle_mask(size: int, half: float = SQUIRCLE_HALF) -> Image.Image:
    cx = cy = size / 2
    a = half * (size / SIZE)
    n = SQUIRCLE_N
    pts = []
    for i in range(720):
        t = 2 * math.pi * i / 720
        c, s = math.cos(t), math.sin(t)
        pts.append(
            (
                cx + a * math.copysign(abs(c) ** (2.0 / n), c),
                cy + a * math.copysign(abs(s) ** (2.0 / n), s),
            )
        )
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).polygon(pts, fill=255)
    return mask


def _wash(size: int, base, light, vertical: bool = False) -> Image.Image:
    """Low-contrast wash on a small grid, upscaled so it stays cheap at 4x.

    A flat fill looks dead at 1024 and muddy at 20pt; the wash keeps depth
    without reading as a gradient. Diagonal for the ink ground, vertical
    for the porcelain bezel.
    """
    n = 64
    img = Image.new("RGB", (n, n), base)
    px = img.load()
    for y in range(n):
        for x in range(n):
            d = y / n if vertical else (x + y) / (2 * n)
            t = max(0.0, 1.0 - d * 1.55) ** 2
            px[x, y] = lerp(base, light, t * 0.55)
    return img.resize((size, size), Image.BICUBIC)


def _ground(size: int) -> Image.Image:
    return _wash(size, INK, (76, 34, 48))


def _rim(size: int) -> Image.Image:
    return _wash(size, RIM_SHADE, RIM_LIGHT, vertical=True)


def _orb(size_scale: int, cx: int, cy: int, r: int, color):
    """One pigment orb with a soft top-left lift, as a (layer, mask) pair."""
    s = size_scale
    light = lerp(color, (255, 255, 255), 0.16)
    dark = lerp(color, (0, 0, 0), 0.14)
    n = 48
    grid = Image.new("RGB", (n, n), color)
    px = grid.load()
    for gy in range(n):
        for gx in range(n):
            x = cx - r + (gx + 0.5) * (2 * r / n)
            y = cy - r + (gy + 0.5) * (2 * r / n)
            d = ((x - cx) + (y - cy)) / (2 * r)
            t = (1 - d) / 2
            px[gx, gy] = lerp(dark, light, t ** 1.25)
    layer = grid.resize((2 * r * s, 2 * r * s), Image.BICUBIC)
    mask = Image.new("L", (2 * r * s, 2 * r * s), 0)
    ImageDraw.Draw(mask).ellipse([0, 0, 2 * r * s - 1, 2 * r * s - 1], fill=255)
    return layer, mask


def _draw_mark(img: Image.Image) -> None:
    """The circle cluster: contact shadow first, then the three orbs."""
    s = SS

    # Soft contact shadow computed at 1x (already smooth) and lifted to 4x.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    d = ImageDraw.Draw(shadow)
    for cx, cy, r, _ in ORBS:
        d.ellipse([cx - r, cy - r + 12, cx + r, cy + r + 12], fill=(0, 0, 0, 88))
    shadow = shadow.filter(ImageFilter.GaussianBlur(12))
    shadow = shadow.resize((SIZE * s, SIZE * s), Image.BICUBIC)
    img.paste(shadow, (0, 0), shadow)

    for cx, cy, r, color in ORBS:
        layer, mask = _orb(s, cx, cy, r, color)
        img.paste(layer, ((cx - r) * s, (cy - r) * s), mask)


def generate_master(path: str) -> None:
    big = SIZE * SS
    art = _rim(big)
    art.paste(_ground(big), (0, 0), _squircle_mask(big, INNER_HALF))
    _draw_mark(art)
    art = art.resize((SIZE, SIZE), Image.LANCZOS).convert("RGBA")

    mask = _squircle_mask(SIZE)
    img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    img.paste(art, (0, 0), mask)
    img.save(path, "PNG")
    print(f"Saved {path}")


def write_preview(master: Image.Image) -> None:
    """Contact sheet so the mark can be judged at real sizes."""
    sizes = [256, 180, 120, 80, 40, 20]
    pad = 24
    width = sum(sizes) + pad * (len(sizes) + 1)
    height = 256 + pad * 2
    sheet = Image.new("RGBA", (width, height), (244, 244, 246, 255))
    x = pad
    for s in sizes:
        small = master.resize((s, s), Image.LANCZOS)
        sheet.paste(small, (x, pad + (256 - s) // 2), small)
        x += s + pad
    os.makedirs(os.path.dirname(PREVIEW), exist_ok=True)
    sheet.save(PREVIEW, "PNG")
    print(f"  preview {PREVIEW}")


def slice_icons() -> None:
    if not os.path.isfile(MASTER):
        print(f"Master icon not found: {MASTER}", file=sys.stderr)
        sys.exit(1)

    os.makedirs(ICON_DIR, exist_ok=True)
    master = Image.open(MASTER).convert("RGBA")

    resized = master.resize((256, 256), Image.LANCZOS)
    resized.save(os.path.join(ICON_DIR, "128x128@2x.png"), "PNG")
    print("  128x128@2x.png (256x256)")

    tmpdir = tempfile.mkdtemp()
    try:
        iconset = os.path.join(tmpdir, "icon.iconset")
        os.makedirs(iconset)
        icns_sizes = [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ]
        for fname, size in icns_sizes:
            master.resize((size, size), Image.LANCZOS).save(
                os.path.join(iconset, fname), "PNG"
            )

        icns_path = os.path.join(ICON_DIR, "icon.icns")
        if shutil.which("iconutil"):
            subprocess.run(
                ["iconutil", "-c", "icns", iconset, "-o", icns_path], check=True
            )
            print("  icon.icns")
        else:
            print("  skip icon.icns (iconutil is macOS-only)")
    finally:
        shutil.rmtree(tmpdir)

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    ico_path = os.path.join(ICON_DIR, "icon.ico")
    master.save(ico_path, format="ICO", sizes=[(s, s) for s in ico_sizes])
    print("  icon.ico")
    write_preview(master)
    print(f"\nDone! Native icons in {ICON_DIR}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--regenerate",
        action="store_true",
        help="redraw scripts/icon_master.png before slicing",
    )
    args = parser.parse_args()
    if args.regenerate or not os.path.isfile(MASTER):
        generate_master(MASTER)
    slice_icons()


if __name__ == "__main__":
    main()