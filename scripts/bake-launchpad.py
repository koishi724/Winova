"""Turn the Launchpad artwork into a dock icon.

`sample/launchpad.png` is the finished mark: nine overlapping tiles on a soft
white plate, already cut to the plate's rounded corners with a margin around the
tiles. Nothing here redraws, re-tints or re-plates it — the palette as drawn is
the one that was wanted, and the plate is part of the artwork — so the pass is
only the resample to the size the dock asks for, and the premultiply the
compositor expects.

Usage:
    python scripts/bake-launchpad.py             # writes apps/dock/assets/launchpad.bin
    python scripts/bake-launchpad.py --preview   # writes comparison sheets to target/
"""

import os
import sys

from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SOURCE = os.path.join(ROOT, "sample", "launchpad.png")
OUT = os.path.join(ROOT, "apps", "dock", "assets", "launchpad.bin")
PREVIEW_DIR = os.path.join(ROOT, "target", "launchpad-preview")

# The dock asks for the icon at ~45 logical px, magnified to ~1.5x and scaled by
# DPI; 192 leaves room for a 200% display without upscaling.
SIDE = 192


def build(side=SIDE):
    artwork = Image.open(SOURCE).convert("RGBA")
    box = artwork.getbbox()
    if box:
        artwork = artwork.crop(box)
    return artwork.resize((side, side), Image.LANCZOS)


def premultiplied_bgra(image):
    data = bytearray()
    for r, g, b, a in image.getdata():
        data += bytes((b * a // 255, g * a // 255, r * a // 255, a))
    return bytes(data)


def previews():
    os.makedirs(PREVIEW_DIR, exist_ok=True)
    icon = build()
    # The dock draws this at ~45 px, and its glass picks up whatever is behind
    # it — on this desktop that ranges from a dark violet to a pale linen. Both
    # are shown, at the real size and magnified.
    rows = (SIDE, 96, 45)
    pad = 16
    width = SIDE + pad * 2
    height = sum(row + pad for row in rows) + pad
    for background, suffix in (
        ((68, 62, 89, 255), "dark"),
        ((221, 198, 216, 255), "light"),
    ):
        sheet = Image.new("RGBA", (width, height), background)
        y = pad
        for row in rows:
            scaled = icon.resize((row, row), Image.LANCZOS)
            sheet.alpha_composite(scaled, (pad + (SIDE - row) // 2, y))
            y += row + pad
        sheet.convert("RGB").save(os.path.join(PREVIEW_DIR, f"sheet-{suffix}.png"))
    print(PREVIEW_DIR)


def main():
    if "--preview" in sys.argv:
        previews()
        return
    data = premultiplied_bgra(build())
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "wb") as handle:
        handle.write(data)
    print(f"{OUT}: {len(data)} bytes ({SIDE}x{SIDE}, artwork as drawn)")


if __name__ == "__main__":
    main()
