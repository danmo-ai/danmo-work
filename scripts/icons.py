#!/usr/bin/env python3
"""Build native desktop icons from scripts/icon_master.png.

Usage (from repo root):
  python3 scripts/icons.py              # slice master -> native/packaging/icons
  python3 scripts/icons.py --regenerate # redraw master, then slice

PNG and ICO are written on every platform. macOS .icns needs `iconutil`
and is skipped with a warning when that tool is missing. Pillow is required.

Design follows the Danmo Novel / DanQing family so the apps read as one
set: a deep-ink ground (#3A1620) and the three traditional pigments
(朱砂 vermilion, 石青 azurite, 赭石 ochre). Danmo Work is the work pad —
a cream clipboard with a cinnabar clip, two azurite rules, and an ochre
cut edge. The macOS continuous-curvature squircle is kept because this
icon ships as a desktop .icns / .ico, not as a full-bleed mobile asset.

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

from PIL import Image, ImageDraw

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
MASTER = os.path.join(SCRIPT_DIR, "icon_master.png")
ICON_DIR = os.path.join(SCRIPT_DIR, "..", "native", "packaging", "icons")
PREVIEW = os.path.join(SCRIPT_DIR, "..", "out", "app-icon-preview.png")
SIZE = 1024
SS = 4

# Pigments shared with Danmo Novel, sampled from its shipped icon.
INK = (58, 22, 32)          # #3A1620  deep plum ink ground
VERMILION = (201, 55, 86)   # #C93756  朱砂 — the clip
AZURITE = (42, 122, 130)    # #2A7A82  石青 — the rules
OCHRE = (200, 172, 128)     # #C8AC80  赭石 — cut edge
PAPER = (242, 230, 208)     # #F2E6D0  warmed page
PAPER_SHADE = (223, 203, 172)

# Squircle tuning: 824px artwork centred in the 1024 canvas.
SQUIRCLE_HALF = 412
SQUIRCLE_N = 5.0


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def _squircle_mask(size: int) -> Image.Image:
    cx = cy = size / 2
    a = SQUIRCLE_HALF * (size / SIZE)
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


def _ground(size: int) -> Image.Image:
    """Full ink ground with a soft top-left lift.

    A flat fill looks dead at 1024 and muddy at 20pt; a very low-contrast
    diagonal wash keeps depth without reading as a gradient. Computed on a
    small grid and upscaled so the wash stays cheap at 4x.
    """
    n = 64
    img = Image.new("RGB", (n, n), INK)
    px = img.load()
    light = (76, 34, 48)
    for y in range(n):
        for x in range(n):
            d = (x + y) / (2 * n)
            t = max(0.0, 1.0 - d * 1.55) ** 2
            px[x, y] = lerp(INK, light, t * 0.55)
    return img.resize((size, size), Image.BICUBIC)


def _draw_mark(img: Image.Image) -> None:
    """Cream work pad, scaled to sit with Novel's book at the same weight."""
    d = ImageDraw.Draw(img)
    s = SS

    def box(x0, y0, x1, y1):
        return [x0 * s, y0 * s, x1 * s, y1 * s]

    # Back sheet, ochre cut edge, then the cream board. One thin edge is
    # enough; more sheets turn to grey mush below ~40pt. The pad is sized
    # to Novel's book so the two marks weigh the same in the Dock.
    d.rounded_rectangle(box(286, 308, 762, 812), radius=44 * s, fill=PAPER_SHADE)
    d.rounded_rectangle(box(268, 280, 744, 784), radius=44 * s, fill=OCHRE)
    d.rounded_rectangle(box(268, 258, 744, 762), radius=44 * s, fill=PAPER)

    # Cinnabar clip. The punched ring is paper so the hardware reads as a
    # clip rather than a second page; at 32pt it collapses to a highlight.
    d.rounded_rectangle(box(424, 180, 588, 296), radius=22 * s, fill=VERMILION)
    d.ellipse(box(476, 154, 536, 214), fill=VERMILION)
    d.ellipse(box(492, 170, 520, 198), fill=PAPER)

    # Two rules of work, not a paragraph. Azurite is the ink on the page.
    # Kept thick enough that both strokes still separate at 32pt.
    ink = lerp(AZURITE, PAPER, 0.10)
    d.rounded_rectangle(box(340, 408, 672, 448), radius=20 * s, fill=ink)
    d.rounded_rectangle(box(340, 516, 560, 556), radius=20 * s, fill=ink)


def generate_master(path: str) -> None:
    big = SIZE * SS
    art = _ground(big)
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
