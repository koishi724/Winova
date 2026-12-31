"""Bake the Winova brand mark into menu-bar symbols (monochrome) and render
a 4-candidate comparison sheet for visual selection.

Usage:
    python scripts/bake-brand-mark.py              # bakes default candidate (a)
    python scripts/bake-brand-mark.py --choice b   # bakes candidate b
    python scripts/bake-brand-mark.py --sheet      # also writes comparison sheet
"""

import argparse
import importlib.util
import os
import tempfile

from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(__file__)
OUT_DIR = os.path.join(HERE, "..", "apps", "dock", "assets", "symbols")
SIZE = 64
CHROME = r"C:\Program Files\Google\Chrome\Application\chrome.exe"

CANDIDATES = {
    "current": (
        "Current",
        """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<g transform="rotate(-8 128 107)">
<path d="M94 56H160L180 76V140Q180 158 162 158H94Q76 158 76 140V74Q76 56 94 56Z" fill="currentColor"/>
</g>
<rect x="44" y="182" width="168" height="28" rx="14" fill="currentColor"/>
</svg>""",
    ),
    "a": (
        "A · Nova Star",
        """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<path d="M128 18 C136 86, 170 120, 238 128 C170 136, 136 170, 128 238 C120 170, 86 136, 18 128 C86 120, 120 86, 128 18 Z" fill="currentColor"/>
</svg>""",
    ),
    "b": (
        "B · Flowing W",
        """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<path d="M26 62 C36 62, 54 62, 64 74 L94 176 L116 108 C121 94, 135 94, 140 108 L162 176 L192 74 C202 62, 220 62, 230 62 C238 62, 240 70, 236 82 L188 198 C182 212, 166 212, 160 198 L128 128 L96 198 C90 212, 74 212, 68 198 L20 82 C16 70, 18 62, 26 62 Z" fill="currentColor"/>
</svg>""",
    ),
    "c": (
        "C · Prism Window",
        """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<defs>
<mask id="m">
<rect width="256" height="256" fill="white"/>
<path d="M36 196 L220 58" stroke="black" stroke-width="22" stroke-linecap="round"/>
<circle cx="128" cy="128" r="24" fill="black"/>
</mask>
</defs>
<rect x="28" y="34" width="200" height="188" rx="52" fill="currentColor" mask="url(#m)"/>
</svg>""",
    ),
    "d": (
        "D · Layered Glass",
        """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
<rect x="26" y="48" width="136" height="114" rx="34" fill="currentColor" fill-opacity="0.45"/>
<rect x="94" y="94" width="136" height="114" rx="34" fill="currentColor"/>
</svg>""",
    ),
}

VISUAL = 1.0
MAX_SIDE = 58


def load_bake():
    path = os.path.join(HERE, "bake-symbols.py")
    spec = importlib.util.spec_from_file_location("bake_symbols", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def render_svg(bake, svg, color, max_side=MAX_SIDE):
    with tempfile.TemporaryDirectory() as tmp:
        png = os.path.join(tmp, "mark.png")
        bake.CHROME = CHROME
        bake.render(svg, color, png)
        image = Image.open(png).convert("RGBA")
        if image.size != (SIZE, SIZE):
            raise SystemExit(f"unexpected render size {image.size}")
        return bake.uniformize(image, VISUAL, target_area=60 * 60, max_side=max_side)


def write_sheet(bake, out_path):
    w, h = 920, 440
    canvas = Image.new("RGBA", (w, h), (22, 24, 28, 255))
    draw = ImageDraw.Draw(canvas)
    try:
        font = ImageFont.truetype(r"C:\Windows\Fonts\segoeui.ttf", 16)
        font_b = ImageFont.truetype(r"C:\Windows\Fonts\segoeuib.ttf", 18)
        font_s = ImageFont.truetype(r"C:\Windows\Fonts\segoeui.ttf", 13)
    except OSError:
        font = font_b = font_s = ImageFont.load_default()

    draw.text((28, 20), "Winova Menu Bar Brand Mark Candidates (1x = 20px, 2x = 40px)", fill=(240, 242, 246, 255), font=font_b)

    keys = ["current", "a", "b", "c", "d"]
    col_w = (w - 56) // len(keys)
    for i, key in enumerate(keys):
        label, svg = CANDIDATES[key]
        x0 = 28 + i * col_w
        img_w = render_svg(bake, svg, "#ffffff")
        img_b = render_svg(bake, svg, "#000000")

        # Title
        draw.text((x0 + 10, 62), label, fill=(210, 214, 222, 255), font=font_s)

        # Dark bar mockup (1x + 2x)
        draw.rounded_rectangle([x0 + 4, 92, x0 + col_w - 14, 152], radius=12, fill=(32, 34, 40, 255), outline=(66, 70, 80, 255))
        s20 = img_w.resize((20, 20), Image.Resampling.LANCZOS)
        canvas.alpha_composite(s20, (x0 + 18, 112))
        draw.text((x0 + 46, 111), "Winova", fill=(255, 255, 255, 245), font=font)

        # Dark 2x preview
        draw.rounded_rectangle([x0 + 4, 166, x0 + col_w - 14, 248], radius=12, fill=(32, 34, 40, 255), outline=(66, 70, 80, 255))
        s48 = img_w.resize((52, 52), Image.Resampling.LANCZOS)
        canvas.alpha_composite(s48, (x0 + (col_w - 10 - 52) // 2, 181))

        # Light bar mockup (1x)
        draw.rounded_rectangle([x0 + 4, 266, x0 + col_w - 14, 326], radius=12, fill=(242, 243, 246, 255), outline=(205, 209, 216, 255))
        b20 = img_b.resize((20, 20), Image.Resampling.LANCZOS)
        canvas.alpha_composite(b20, (x0 + 18, 286))
        draw.text((x0 + 46, 285), "Winova", fill=(20, 22, 26, 245), font=font)

        # Light 2x preview
        draw.rounded_rectangle([x0 + 4, 340, x0 + col_w - 14, 420], radius=12, fill=(242, 243, 246, 255), outline=(205, 209, 216, 255))
        b48 = img_b.resize((52, 52), Image.Resampling.LANCZOS)
        canvas.alpha_composite(b48, (x0 + (col_w - 10 - 52) // 2, 354))

    canvas.convert("RGB").save(out_path, "PNG")
    print("wrote sheet", out_path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--choice", default="a", choices=list(CANDIDATES.keys()))
    parser.add_argument("--sheet", default="")
    args = parser.parse_args()

    bake = load_bake()
    if args.sheet:
        write_sheet(bake, args.sheet)

    label, svg = CANDIDATES[args.choice]
    for suffix, color in (("w", "#ffffff"), ("b", "#000000")):
        image = render_svg(bake, svg, color)
        data = bytearray()
        for r, g, b, a in image.getdata():
            data += bytes((b * a // 255, g * a // 255, r * a // 255, a))
        out = os.path.join(OUT_DIR, f"winova_{suffix}.bin")
        with open(out, "wb") as handle:
            handle.write(data)
        print(f"wrote {out} ({len(data)} bytes) for {label}")


if __name__ == "__main__":
    main()
