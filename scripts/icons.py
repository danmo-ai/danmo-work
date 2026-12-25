#!/usr/bin/env python3
"""Build native desktop icons from scripts/icon_master.png.

Usage (from repo root):
  python3 scripts/icons.py              # slice master → native/packaging/icons
  python3 scripts/icons.py --regenerate # redraw master, then slice

PNG and ICO are written on every platform. macOS .icns needs `iconutil`
and is skipped with a warning when that tool is missing. Pillow is required.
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


def generate_master(path: str) -> None:
    bg = Image.new("RGBA", (SIZE, SIZE))
    bd = ImageDraw.Draw(bg)
    for y in range(SIZE):
        t = y / SIZE
        bd.line(
            [(0, y), (SIZE - 1, y)],
            fill=(int(30 + 30 * t), int(18 + 15 * t), int(110 + 70 * t), 255),
        )

    warm = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    wd = ImageDraw.Draw(warm)
    for x in range(0, SIZE, 2):
        s = x / SIZE
        wd.line([(x, 0), (x, SIZE - 1)], fill=(int(50 * s), int(20 * s), int(40 * (1 - s)), 55))
    bg = Image.alpha_composite(bg, warm)

    glow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    c1 = Image.new("RGBA", (600, 600), (0, 0, 0, 0))
    ImageDraw.Draw(c1).ellipse([0, 0, 599, 599], fill=(255, 130, 60, 22))
    c1 = c1.filter(ImageFilter.GaussianBlur(80))
    glow.paste(c1, (SIZE - 400, -150), c1)
    c2 = Image.new("RGBA", (500, 500), (0, 0, 0, 0))
    ImageDraw.Draw(c2).ellipse([0, 0, 499, 499], fill=(60, 190, 255, 18))
    c2 = c2.filter(ImageFilter.GaussianBlur(70))
    glow.paste(c2, (-80, SIZE - 350), c2)
    img = Image.alpha_composite(bg, glow)

    cx, cy = SIZE // 2, SIZE // 2
    main_r = 130
    orbit_r = 68
    orbit_dist = 245

    lines = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ld = ImageDraw.Draw(lines)
    for angle_deg in [90, 210, 330]:
        a = math.radians(angle_deg)
        ox = cx + int(orbit_dist * math.cos(a))
        oy = cy - int(orbit_dist * math.sin(a))
        ld.line([(cx, cy), (ox, oy)], fill=(255, 255, 255, 35), width=14)
    lines = lines.filter(ImageFilter.GaussianBlur(4))
    img = Image.alpha_composite(img, lines)

    def draw_node(base: Image.Image, bx: int, by: int, radius: int, color: tuple[int, int, int, int]) -> None:
        d = ImageDraw.Draw(base)
        for ring in range(radius + 40, radius, -3):
            t = (ring - radius) / 40
            alpha = int(30 * (1 - t) ** 2)
            d.ellipse([bx - ring, by - ring, bx + ring, by + ring], fill=color[:3] + (alpha,))
        d.ellipse([bx - radius, by - radius, bx + radius, by + radius], fill=color)
        hl_r = int(radius * 0.3)
        hlx = bx - int(radius * 0.25)
        hly = by - int(radius * 0.3)
        d.ellipse([hlx - hl_r, hly - hl_r, hlx + hl_r, hly + hl_r], fill=(255, 255, 255, 55))
        d.ellipse(
            [hlx - hl_r - 5, hly - hl_r - 5, hlx + hl_r + 5, hly + hl_r + 5],
            fill=(255, 255, 255, 15),
        )

    draw_node(img, cx, cy, main_r, (225, 235, 255, 255))
    node_colors = [
        (255, 155, 85, 255),
        (90, 215, 195, 255),
        (195, 135, 255, 255),
    ]
    for i, angle_deg in enumerate([90, 210, 330]):
        a = math.radians(angle_deg)
        ox = cx + int(orbit_dist * math.cos(a))
        oy = cy - int(orbit_dist * math.sin(a))
        draw_node(img, ox, oy, orbit_r, node_colors[i])

    mask = Image.new("L", (SIZE, SIZE), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, SIZE - 1, SIZE - 1], radius=int(SIZE * 0.22), fill=255)
    img.putalpha(mask)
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
