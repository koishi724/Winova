"""Bake the "no network" menu-bar glyph.

The bar used Iconoir's `wifi-off` for every disconnected state, so pulling the
ethernet cable showed a crossed-out Wi-Fi symbol — a lie about which radio was
missing. This glyph says only "no network": a globe with a slash through it,
the same idea Windows uses, with no Wi-Fi arcs to mistake for a radio.

It is drawn here rather than taken from an icon set because none of the sets the
bar uses has a neutral "disconnected" mark. The output is the same format as
`bake-symbols.py` writes: 64x64 premultiplied BGRA, white for the dark bar and
black for the light one.

Usage:
    python scripts/bake-disconnected.py

Requires: Pillow and Google Chrome (both already needed by bake-symbols.py).
"""

import os
import subprocess
import tempfile

from PIL import Image

CHROME = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "apps", "dock", "assets", "symbols")
SIZE = 64

# 24x24, stroke 2: a globe (circle and one meridian) and one slash. The equator
# was dropped: three lines crossing at the centre plus a slash turned into a
# dark knot at the 18 px the menu bar asks for.
GLYPH = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" '
    'stroke="{color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">'
    '<circle cx="12" cy="12" r="9"/>'
    '<ellipse cx="12" cy="12" rx="4.2" ry="9"/>'
    '<path d="M4.5 19.5 19.5 4.5"/>'
    "</svg>"
)

COLORS = {"w": "#ffffff", "b": "#000000"}


def render(color, png_path):
    svg = GLYPH.format(color=color)
    html = (
        '<!DOCTYPE html><html><head><meta charset="utf-8"><style>'
        "html,body{margin:0;padding:0;background:transparent;overflow:hidden}"
        f"svg{{display:block}}</style></head><body>{svg}</body></html>"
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


def uniformize(image, target_area=52 * 46, max_side=56):
    """Crop to the ink and rescale to the shared bounding-box area.

    The same rule `bake-symbols.py` uses, so this glyph sits at the same
    apparent size as the speaker and the clock beside it.
    """
    bbox = image.getchannel("A").getbbox()
    if bbox is None:
        return image
    cropped = image.crop(bbox)
    width, height = cropped.size
    scale = (target_area / (width * height)) ** 0.5
    scale = min(scale, max_side / max(width, height))
    new = max(1, round(width * scale)), max(1, round(height * scale))
    resized = cropped.resize(new, Image.LANCZOS)
    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    canvas.alpha_composite(resized, ((SIZE - new[0]) // 2, (SIZE - new[1]) // 2))
    return canvas


def to_bgra(png_path):
    image = uniformize(Image.open(png_path).convert("RGBA"))
    data = bytearray()
    for r, g, b, a in image.getdata():
        data += bytes((b * a // 255, g * a // 255, r * a // 255, a))
    return bytes(data)


def main():
    for suffix, color in COLORS.items():
        with tempfile.TemporaryDirectory() as tmp:
            png = os.path.join(tmp, f"net_off_{suffix}.png")
            render(color, png)
            data = to_bgra(png)
            path = os.path.join(OUT_DIR, f"net_off_{suffix}.bin")
            with open(path, "wb") as handle:
                handle.write(data)
            print(f"{path}: {len(data)} bytes")


if __name__ == "__main__":
    main()
