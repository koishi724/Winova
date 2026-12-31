#!/usr/bin/env python3
"""Bakes the recycle bin's five fill levels from the BigSur-icon-theme.

Source artwork: yeyushengfan258/BigSur-icon-theme (GPL-3.0-or-later, the same
family as Winova's AGPL-3.0-or-later), `src/places/scalable/user-trash.svg`
(empty cylindrical frosted bin) and `user-trash-full.svg` (overflowing). The
full icon is kept intact for tier 4; the in-between levels reveal the full
icon's contents behind the empty bin's cylindrical silhouette from the bottom
up with a soft edge, so the bin fills as the recycle bin grows.

Needs: Pillow, a Chromium-based browser (Chrome/Edge) for SVG rasterisation,
and network access to jsDelivr on first run (or pass local SVG paths as
arguments).
"""

import base64
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "apps" / "dock" / "assets"
SIZE = 256
BASE = "https://cdn.jsdelivr.net/gh/yeyushengfan258/BigSur-icon-theme@master/src/places/scalable"
EMPTY_SVG = "user-trash.svg"
FULL_SVG = "user-trash-full.svg"
LEVELS = [0.0, 0.28, 0.54, 0.80, 1.0]


def browser():
    for candidate in (
        os.environ.get("CHROME"),
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ):
        if candidate and Path(candidate).is_file():
            return candidate
    sys.exit("no Chrome/Edge found; set CHROME")


def fetch(svg_name, cached):
    if cached and Path(cached).is_file():
        return Path(cached).read_bytes()
    import urllib.request

    with urllib.request.urlopen(f"{BASE}/{svg_name}", timeout=60) as response:
        return response.read()


def rasterise(svg_bytes, work, name):
    uri = "data:image/svg+xml;base64," + base64.b64encode(svg_bytes).decode()
    html = work / f"{name}.html"
    png = work / f"{name}.png"
    html.write_text(
        "<!doctype html><style>html,body{margin:0;padding:0;background:transparent}"
        f"img{{display:block;width:{SIZE}px;height:{SIZE}px}}</style>"
        f'<img src="{uri}">',
        encoding="utf-8",
    )
    subprocess.run(
        [
            browser(),
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--default-background-color=00000000",
            f"--user-data-dir={work / 'chrome'}",
            f"--window-size={SIZE},{SIZE}",
            f"--screenshot={png}",
            html.as_uri(),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
        timeout=120,
    )
    return Image.open(png).convert("RGBA")


def tier(empty, full, level):
    if level <= 0.0:
        return empty.copy()
    if level >= 0.999:
        return full.copy()
    alpha = empty.split()[3]
    silhouette = alpha.point(lambda a: 255 if a > 40 else 0)
    inner = silhouette.filter(ImageFilter.MinFilter(7))
    width, height = empty.size
    top, bottom = 50, 242
    cut = bottom - (bottom - top) * level
    ramp = 24.0
    mask = Image.new("L", (width, height), 0)
    draw = ImageDraw.Draw(mask)
    for y in range(top, height):
        if y >= cut + ramp:
            value = 255
        elif y > cut:
            value = int(255 * (y - cut) / ramp)
        else:
            continue
        draw.line([(0, y), (width, y)], fill=value)
    mask = ImageChops.multiply(inner, mask)
    out = empty.copy()
    layer = full.copy()
    layer.putalpha(ImageChops.multiply(layer.split()[3], mask))
    out.alpha_composite(layer)
    return out


def main():
    empty_svg = fetch(EMPTY_SVG, sys.argv[1] if len(sys.argv) > 1 else None)
    full_svg = fetch(FULL_SVG, sys.argv[2] if len(sys.argv) > 2 else None)
    OUT.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="winova-trash-"))
    try:
        empty = rasterise(empty_svg, work, "empty")
        full = rasterise(full_svg, work, "full")
        for index, level in enumerate(LEVELS):
            target = OUT / f"trash-{index}.png"
            tier(empty, full, level).save(target, optimize=True)
            print(f"{target.relative_to(ROOT)} {target.stat().st_size} bytes")
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
