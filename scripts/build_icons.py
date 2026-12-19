#!/usr/bin/env python3
"""Generate native desktop icons from master PNG."""
import os, subprocess, sys, tempfile, shutil
from PIL import Image

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
MASTER = os.path.join(SCRIPT_DIR, "icon_master.png")
ICON_DIR = os.path.join(SCRIPT_DIR, "..", "native", "packaging", "icons")

if not os.path.isfile(MASTER):
    print(f"Master icon not found: {MASTER}")
    sys.exit(1)

os.makedirs(ICON_DIR, exist_ok=True)
master = Image.open(MASTER).convert("RGBA")

# 256px PNG used by Linux packs and the Windows installer.
resized = master.resize((256, 256), Image.LANCZOS)
resized.save(os.path.join(ICON_DIR, "128x128@2x.png"), "PNG")
print("  128x128@2x.png (256x256)")

# macOS .icns via iconset
tmpdir = tempfile.mkdtemp()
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

for fname, s in icns_sizes:
    resized = master.resize((s, s), Image.LANCZOS)
    resized.save(os.path.join(iconset, fname), "PNG")

icns_path = os.path.join(ICON_DIR, "icon.icns")
subprocess.run(["iconutil", "-c", "icns", iconset, "-o", icns_path], check=True)
print("  icon.icns")

# Windows .ico
ico_sizes = [16, 24, 32, 48, 64, 128, 256]
ico_path = os.path.join(ICON_DIR, "icon.ico")
master.resize((256, 256), Image.LANCZOS).save(
    ico_path, format="ICO", sizes=[(s, s) for s in ico_sizes]
)
print("  icon.ico")

shutil.rmtree(tmpdir)
print(f"\nDone! Native icons in {ICON_DIR}")