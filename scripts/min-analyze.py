"""Summarises a min-probe run: what each frame shows, frame by frame."""

import os
import re
import sys

from PIL import Image

OUT = os.path.join("docs", "screenshots", "min-probe")


def main():
    names = sorted(n for n in os.listdir(OUT) if n.startswith("f") and n.endswith(".png"))
    rows = []
    for name in names:
        index = int(name[1:4])
        at = float(re.search(r"_([\d.]+)ms", name).group(1))
        image = Image.open(os.path.join(OUT, name)).convert("RGB")
        small = image.resize((image.width // 6, image.height // 6))
        pixels = list(small.getdata())
        total = len(pixels)
        blue = [i for i, p in enumerate(pixels) if p[2] > 90 and p[2] > p[0] + 40 and p[1] < 90]
        mean = tuple(sum(p[c] for p in pixels) // total for c in range(3))
        if blue:
            width = small.width
            xs = [i % width for i in blue]
            ys = [i // width for i in blue]
            box = (min(xs) * 6, min(ys) * 6, max(xs) * 6, max(ys) * 6)
        else:
            box = None
        rows.append((index, at, mean, 100 * len(blue) // total, box))
    for index, at, mean, share, box in rows:
        print(f"f{index:03d} {at:8.1f}ms blue={share:3d}% mean={mean} box={box}")


if __name__ == "__main__":
    sys.exit(main())
