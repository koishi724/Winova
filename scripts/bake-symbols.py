"""Bake menu-bar symbols from open icon sets into 64x64 premultiplied BGRA.

The menu bar draws these through Gfx::symbol_brush (apps/dock/src/gfx.rs), which
expects raw premultiplied BGRA, not PNG. Doing the conversion here keeps the
runtime free of an image decoder and any SVG dependency.

Usage:
    python scripts/bake-symbols.py

It reads the icon table below, downloads each SVG, renders it with headless
Chrome at 64x64 on a transparent background (white and black variants), and
writes apps/dock/assets/symbols/<name>_<w|b>.bin.

Adding an icon:
  1. Add an entry to ICONS (name -> (library, icon id)).
  2. Run this script.
  3. Add the two include_bytes! constants in `mod symbol` (menubar.rs) and use
     them with `sym(...)`.

Requires: Pillow (`pip install pillow`) and Google Chrome.
"""

import os
import re
import subprocess
import sys
import tempfile
import urllib.request

from PIL import Image

CHROME = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "apps", "dock", "assets", "symbols")
SIZE = 64

# name -> (library, icon id, stroke weight in the icon's own viewBox units, visual scale)
#
# The weight is per icon so the bar can be tuned by eye without touching code:
#   - Iconoir ships stroke-width 1.5 → 2.2 reads noticeably bolder.
#   - Tabler ships 2 → 1.8 reads slightly thinner.
#   - Phosphor is a fill-only set (viewBox 256); there is no bold build, so a
#     same-colour stroke is overlaid (paint-order: stroke) to thicken it. 4 in
#     256 units is about half a pixel after the 64 px render — deliberately
#     "a little" heavier, as asked.
#
# `visual scale` is the last-mile correction: equal bounding-box area still
# leaves denser glyphs (the language "文A") and round solid shapes (the search
# magnifier) looking bigger than sparse ones (the speaker, the flat chevron).
# Multiply up the sparse ones, down the dense ones. 1.0 = leave as computed.
ICONS = {
    "chevron":  ("iconoir", "nav-arrow-up", 1.5, 0.68),
    # 2026-11-24: the submenu chevron was still a Segoe Fluent font glyph — a
    # wide, light angle. Tabler's chevron is 6×12 in its own box, so it stays
    # narrow and tall once normalised, and 2.4 is a step heavier than the set's
    # default 2.
    "disclosure": ("tabler", "chevron-right", 1.7, 1.00),
    "lang":     ("phosphor", "translate", 4.0, 1.05),
    "mute":     ("iconoir", "sound-off", 2.2, 0.99),
    "volume_low":  ("iconoir", "sound-low", 2.2, 0.99),
    "volume_high": ("iconoir", "sound-high", 2.2, 0.99),
    # 2026-11-22: every network glyph a touch smaller — the wifi arc and the
    # ethernet box read wider than the speaker next to them.
    "net":      ("iconoir", "wifi", 2.2, 0.94),
    "net_off":  ("iconoir", "wifi-off", 2.2, 0.96),
    "ethernet": ("iconoir", "network", 2.2, 0.94),
    "search":   ("iconoir", "search", 2.2, 0.96),
    "settings": ("tabler", "adjustments-horizontal", 1.8, 0.98),
    # The last five were still Segoe Fluent font glyphs; same set as the rest.
    "taskview": ("iconoir", "multi-window", 2.2, 1.00),
    "widgets":  ("iconoir", "view-grid", 2.2, 0.98),
    "mic":      ("iconoir", "microphone", 2.2, 1.00),
    "camera":   ("iconoir", "camera", 2.2, 1.00),
    "overflow": ("iconoir", "more-vert", 1.8, 1.00),
    # 2026-11-24: the file menu's print row was still a Segoe Fluent font
    # glyph, which draws one hairline lighter than the bar's symbols. Same set,
    # same weight, so the menu and the bar carry the same ink.
    "printer":  ("iconoir", "printer", 1.9, 1.00),
    # 2026-11-25: the control centre's own set. Same libraries and the same
    # weight family as the bar, so a module's glyph and the bar's glyph read as
    # one icon set rather than two.
    "bluetooth": ("iconoir", "bluetooth", 2.0, 1.00),
    "share":     ("iconoir", "share-ios", 2.0, 0.98),
    "moon":      ("iconoir", "half-moon", 2.0, 1.00),
    "display":   ("iconoir", "computer", 2.0, 0.96),
    "calculator":("iconoir", "calculator", 2.0, 0.98),
    "timer":     ("iconoir", "timer", 2.0, 1.00),
    "screenshot":("tabler", "screenshot", 1.8, 1.00),
    "note":      ("iconoir", "music-note", 2.0, 0.98),
    "skip_prev": ("iconoir", "skip-prev", 2.0, 0.95),
    "skip_next": ("iconoir", "skip-next", 2.0, 0.95),
    # 2026-11-25: the transport row is solid. Phosphor's fill faces, same
    # coverage target as the outline set so the three buttons match.
    "skip_prev_fill": ("phosphor_fill", "skip-back-fill", 0.0, 0.95),
    "skip_next_fill": ("phosphor_fill", "skip-forward-fill", 0.0, 0.95),
    "play_fill":      ("phosphor_fill", "play-fill", 0.0, 1.00),
    "pause_fill":     ("phosphor_fill", "pause-fill", 0.0, 1.00),
    "check":     ("iconoir", "check", 2.2, 1.00),
    "lock":      ("iconoir", "lock", 2.0, 0.96),
    "sun_low":   ("iconoir", "sun-light", 2.0, 0.98),
    "sun_high":  ("iconoir", "sun-light", 2.0, 1.10),
}

URLS = {
    "iconoir": "https://unpkg.com/iconoir@7.0.0/icons/regular/{}.svg",
    "phosphor": "https://unpkg.com/@phosphor-icons/core@2.1.1/assets/regular/{}.svg",
    "phosphor_fill": "https://unpkg.com/@phosphor-icons/core@2.1.1/assets/fill/{}.svg",
    "heroicons": "https://unpkg.com/heroicons@2.1.5/24/outline/{}.svg",
    "tabler": "https://unpkg.com/@tabler/icons@3.19.0/icons/outline/{}.svg",
}

# Every source draws its glyph at a different fraction of its 64×64 canvas, so
# scaling them all to one side length still leaves them looking different sizes
# (longest-side matching made the wide, flat chevron tiny and the square
# settings glyph large). What the eye reads is ink coverage, so normalise the
# bounding-box *area* instead, with a hard cap on the longest side so nothing
# overflows the canvas. Tune TARGET_AREA / MAX_SIDE here, then re-run.
TARGET_AREA = 52 * 46
MAX_SIDE = 56

COLORS = {"w": "#ffffff", "b": "#000000"}


def apply_weight(svg, width):
    """Set the stroke weight, adding one to fill-only glyphs so they read heavier."""
    if width <= 0:
        # Solid build: no stroke at all, the fill is the whole glyph.
        return svg
    if 'stroke="currentColor"' in svg or "stroke='currentColor'" in svg:
        if re.search(r'stroke-width="[0-9.]+"', svg):
            return re.sub(r'stroke-width="[0-9.]+"', f'stroke-width="{width}"', svg)
        return svg.replace("<svg", f'<svg stroke-width="{width}"', 1)
    # Fill-only (Phosphor): overlay a matching stroke under the fill.
    return svg.replace(
        "<svg",
        '<svg stroke="currentColor" stroke-width="%s" stroke-linejoin="round" '
        'paint-order="stroke"' % width,
        1,
    )


def normalize(svg, color, size):
    svg = re.sub(r"<!--.*?-->", "", svg, flags=re.S)
    svg = re.sub(r"<\?xml.*?\?>", "", svg, flags=re.S)
    m = re.search(r"<svg\b[^>]*>", svg, flags=re.S)
    if not m:
        return svg
    root, end = m.group(0), m.end()
    # Only standalone width/height, never stroke-width.
    root = re.sub(r'\s+width="[^"]*"', "", root)
    root = re.sub(r'\s+height="[^"]*"', "", root)
    root = root.replace("<svg", f'<svg width="{size}" height="{size}"', 1)
    return (svg[: m.start()] + root + svg[end:]).replace("currentColor", color)


def render(svg, color, png_path):
    body = normalize(svg, color, SIZE)
    html = (
        '<!DOCTYPE html><html><head><meta charset="utf-8"><style>'
        "html,body{margin:0;padding:0;background:transparent;overflow:hidden}"
        f"svg{{display:block}}</style></head><body>{body}</body></html>"
    )
    with tempfile.NamedTemporaryFile("w", suffix=".html", delete=False, encoding="utf-8") as handle:
        handle.write(html)
        html_path = handle.name
    try:
        subprocess.run(
            [
                CHROME, "--headless", "--disable-gpu", "--hide-scrollbars",
                "--default-background-color=00000000",
                f"--window-size={SIZE},{SIZE}",
                f"--screenshot={png_path}",
                f"file:///{html_path.replace(os.sep, '/').lstrip('/')}",
            ],
            capture_output=True,
            timeout=60,
            check=False,
        )
    finally:
        os.unlink(html_path)


def uniformize(image, visual=1.0, target_area=TARGET_AREA, max_side=MAX_SIDE):
    """Crop to the ink and rescale to a shared bounding-box area.

    Matching area (not the longest side) is what makes a flat chevron and a
    square settings glyph look like the same size next to each other. `visual`
    then nudges individual glyphs, since equal area is not equal apparent size.
    """
    alpha = image.getchannel("A")
    bbox = alpha.getbbox()
    if bbox is None:
        return image
    cropped = image.crop(bbox)
    width, height = cropped.size
    if width <= 0 or height <= 0:
        return image
    scale = (target_area / (width * height)) ** 0.5 * visual
    # Never let the longest side leave the canvas.
    scale = min(scale, max_side / max(width, height))
    new_w = max(1, round(width * scale))
    new_h = max(1, round(height * scale))
    resized = cropped.resize((new_w, new_h), Image.LANCZOS)
    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    canvas.alpha_composite(resized, ((SIZE - new_w) // 2, (SIZE - new_h) // 2))
    return canvas


def to_bgra(png_path, visual=1.0):
    image = Image.open(png_path).convert("RGBA")
    if image.size != (SIZE, SIZE):
        raise SystemExit(f"unexpected render size {image.size} for {png_path}")
    image = uniformize(image, visual)
    data = bytearray()
    for r, g, b, a in image.getdata():
        # premultiply, then BGRA (what DXGI_FORMAT_B8G8R8A8_UNORM + PREMULTIPLIED wants)
        data += bytes((b * a // 255, g * a // 255, r * a // 255, a))
    return bytes(data)


def main():
    # Optional list of names bakes only those, so adding an icon does not
    # rewrite every other .bin with a fresh fetch.
    only = set(sys.argv[1:])
    os.makedirs(OUT_DIR, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for name, (lib, icon, weight, visual) in ICONS.items():
            if only and name not in only:
                continue
            url = URLS[lib].format(icon)
            try:
                svg = urllib.request.urlopen(url, timeout=20).read().decode("utf-8", "replace")
            except Exception as error:  # noqa: BLE001 - report and continue
                print(f"FETCH FAIL {name} ({icon}): {error}", file=sys.stderr)
                continue
            svg = apply_weight(svg, weight)
            for variant, color in COLORS.items():
                png = os.path.join(tmp, f"{name}_{variant}.png")
                render(svg, color, png)
                out = os.path.join(OUT_DIR, f"{name}_{variant}.bin")
                with open(out, "wb") as handle:
                    handle.write(to_bgra(png, visual))
                print(f"wrote {os.path.relpath(out, OUT_DIR)}")
    print("done")


if __name__ == "__main__":
    main()
