#!/usr/bin/env python3
"""Build native desktop icons from scripts/icon_master.png.

Usage (from repo root):
  python3 scripts/icons.py              # slice master -> native/packaging/icons
  python3 scripts/icons.py --regenerate # redraw master, then slice

PNG and ICO are written on every platform. macOS .icns needs `iconutil`
and is skipped with a warning when that tool is missing. Pillow is required.

Design (modern productivity-tool style): a single geometric "D" monogram
(Danmo) with a four-point spark in its counter (the AI agent), on a macOS
continuous-curvature squircle with a soft drop shadow. Palette is the app's
system blue (light #007AFF / dark #0A84FF), not the old indigo network motif.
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
SIZE = 1024

# Squircle / glyph tuning.
SQUIRCLE_HALF = 412          # 824px artwork centred in the 1024 canvas
SQUIRCLE_N = 5.0             # superellipse exponent (Apple-like curvature)
GLYPH_SCALE = 1.18
GRAD_TOP = (61, 139, 255)
GRAD_BOTTOM = (10, 108, 255)
D_COLOR = (255, 255, 255, 255)
SPARK_COLOR = (18, 112, 255, 255)


def _squircle_mask(size: int = SIZE) -> Image.Image:
    cx = cy = size / 2
    a = SQUIRCLE_HALF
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


def _vertical_gradient(size: int, top: tuple, bottom: tuple) -> Image.Image:
    grad = Image.new("RGB", (size, size))
    d = ImageDraw.Draw(grad)
    for y in range(size):
        t = y / size
        d.line(
            [(0, y), (size - 1, y)],
            fill=tuple(int(top[i] + (bottom[i] - top[i]) * t) for i in range(3)),
        )
    return grad.convert("RGBA")


def _d_geometry() -> tuple:
    cx = cy = SIZE / 2
    height = 480 * GLYPH_SCALE
    radius = height / 2
    thick = 96 * GLYPH_SCALE
    straight = 150 * GLYPH_SCALE
    width = straight + radius
    x0 = cx - width / 2
    xc = x0 + straight
    y0 = cy - radius
    y1 = cy + radius
    return radius, thick, x0, xc, y0, y1


def _d_mask() -> Image.Image:
    radius, thick, x0, xc, y0, y1 = _d_geometry()
    cy = SIZE / 2
    solid = Image.new("L", (SIZE, SIZE), 0)
    sd = ImageDraw.Draw(solid)
    sd.rounded_rectangle([x0, y0, xc + 44 * GLYPH_SCALE, y1], radius=44 * GLYPH_SCALE, fill=255)
    sd.pieslice([xc - radius, cy - radius, xc + radius, cy + radius], -90, 90, fill=255)
    hole = Image.new("L", (SIZE, SIZE), 0)
    hd = ImageDraw.Draw(hole)
    hd.rounded_rectangle(
        [x0 + thick, y0 + thick, xc + 20 * GLYPH_SCALE, y1 - thick],
        radius=20 * GLYPH_SCALE,
        fill=255,
    )
    r2 = radius - thick
    hd.pieslice([xc - r2, cy - r2, xc + r2, cy + r2], -90, 90, fill=255)
    return Image.composite(solid, Image.new("L", (SIZE, SIZE), 0), hole)


def _draw_spark(layer: Image.Image) -> None:
    radius, thick, x0, xc, _y0, _y1 = _d_geometry()
    cy = SIZE / 2
    scx = ((x0 + thick) + (xc + radius - thick)) / 2
    ro = 64 * GLYPH_SCALE
    ri = 17 * GLYPH_SCALE
    pts = []
    for k in range(8):
        ang = -math.pi / 2 + k * math.pi / 4
        rr = ro if k % 2 == 0 else ri
        pts.append((scx + rr * math.cos(ang), cy + rr * math.sin(ang)))
    ImageDraw.Draw(layer).polygon(pts, fill=SPARK_COLOR)


def generate_master(path: str) -> None:
    cx = cy = SIZE // 2
    mask = _squircle_mask()
    img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))

    # Soft drop shadow so the icon sits naturally in the Dock / taskbar.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    shadow.paste((8, 12, 28, 80), (0, 0), mask)
    shadow = shadow.filter(ImageFilter.GaussianBlur(24))
    shifted = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    shifted.paste(shadow, (0, 16), shadow)
    img = Image.alpha_composite(img, shifted)

    # Blue gradient body clipped to the squircle.
    img.paste(_vertical_gradient(SIZE, GRAD_TOP, GRAD_BOTTOM), (0, 0), mask)

    # Gentle top inner highlight for a touch of depth.
    hl = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(hl).ellipse([cx - 560, cy - 760, cx + 560, cy - 180], fill=(255, 255, 255, 26))
    hl = hl.filter(ImageFilter.GaussianBlur(60))
    hl_clip = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    hl_clip.paste(hl, (0, 0), mask)
    img = Image.alpha_composite(img, hl_clip)

    # White "D" monogram.
    d_layer = Image.new("RGBA", (SIZE, SIZE), D_COLOR)
    img.paste(d_layer, (0, 0), _d_mask())

    # Blue spark punched into the counter.
    spark_layer = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    _draw_spark(spark_layer)
    img = Image.alpha_composite(img, spark_layer)

    img.save(path, "PNG")
    print(f"Saved {path}")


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
            master.resize((size, size), Image.LANCZOS).save(os.path.join(iconset, fname), "PNG")

        icns_path = os.path.join(ICON_DIR, "icon.icns")
        if shutil.which("iconutil"):
            subprocess.run(["iconutil", "-c", "icns", iconset, "-o", icns_path], check=True)
            print("  icon.icns")
        else:
            print("  skip icon.icns (iconutil is macOS-only)")
    finally:
        shutil.rmtree(tmpdir)

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    ico_path = os.path.join(ICON_DIR, "icon.ico")
    master.resize((256, 256), Image.LANCZOS).save(
        ico_path, format="ICO", sizes=[(s, s) for s in ico_sizes]
    )
    print("  icon.ico")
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
