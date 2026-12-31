"""Reads the on-disk icon cache and reports what the dock has to draw.

For every cached icon: how much of the canvas the artwork actually fills, and
whether the pixels look premultiplied (colour never above alpha) or straight
(colour kept at full strength where alpha is low, which D2D then over-brightens
into a white fringe).
"""

import os
import struct
import sys

folder = os.path.join(os.environ["LOCALAPPDATA"], "Winova", "icons")


def decode(path):
    with open(path, "rb") as file:
        data = file.read()
    if data[:4] != b"WDI1":
        return None
    stamp, width, height, name_len = struct.unpack_from("<QIII", data, 4)
    head = 24 + name_len
    name = data[24:head].decode("utf-8", "replace")
    pixels = data[head:]
    if len(pixels) != width * height * 4:
        return None
    return name, width, height, pixels


def main():
    rows = []
    for entry in sorted(os.listdir(folder)):
        if not entry.endswith(".bin"):
            continue
        decoded = decode(os.path.join(folder, entry))
        if not decoded:
            continue
        name, width, height, pixels = decoded
        min_x, min_y, max_x, max_y = width, height, -1, -1
        straight = 0
        partial = 0
        for y in range(height):
            row = y * width * 4
            for x in range(width):
                i = row + x * 4
                b, g, r, a = pixels[i : i + 4]
                if a > 8:
                    min_x = min(min_x, x)
                    max_x = max(max_x, x)
                    min_y = min(min_y, y)
                    max_y = max(max_y, y)
                if 8 < a < 248:
                    partial += 1
                    if max(r, g, b) > a:
                        straight += 1
        if max_x < 0:
            continue
        fill = max((max_x - min_x + 1) / width, (max_y - min_y + 1) / height)
        rows.append(
            (
                fill,
                name.rsplit("\\", 1)[-1],
                width,
                (min_x, min_y, max_x, max_y),
                100 * straight // partial if partial else 0,
                partial,
            )
        )
    rows.sort()
    print(f"{len(rows)} icons in {folder}\n")
    print("fill  size  straight-alpha-edge%  bbox                 file")
    for fill, name, width, bbox, straight, partial in rows[:18]:
        print(f"{fill * 100:4.0f}% {width:4d}  {straight:3d}% (of {partial:5d} px)  {bbox}  {name}")
    print("...")
    for fill, name, width, bbox, straight, partial in rows[-4:]:
        print(f"{fill * 100:4.0f}% {width:4d}  {straight:3d}% (of {partial:5d} px)  {bbox}  {name}")
    tiny = [row for row in rows if row[0] < 0.6]
    print(f"\nicons whose artwork fills under 60% of the canvas: {len(tiny)}")
    high = [row for row in rows if row[4] > 50]
    print(f"icons that look straight-alpha (over-bright edges): {len(high)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
