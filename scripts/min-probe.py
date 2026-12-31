"""Frame-by-frame probe of the minimize genie.

Launches a plain console window at a fixed spot, keeps a GDI BitBlt loop
running over that rectangle, and posts SC_MINIMIZE to it in the middle (no
synthetic input). Every frame is saved with its timestamp, then the run is
summarized: mean colour of the rectangle per frame, how much of it still
matches the window, and a contact sheet of the moment.

    python scripts/min-probe.py [frames_before] [frames_after]
"""

import ctypes
import os
import subprocess
import sys
import time
from ctypes import wintypes as wt

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)

try:
    ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
except Exception:
    pass

SRCCOPY = 0x00CC0020
CAPTUREBLT = 0x40000000
DIB_RGB_COLORS = 0
WM_SYSCOMMAND = 0x0112
WM_CLOSE = 0x0010
SC_MINIMIZE = 0xF020
SC_CLOSE = 0xF060
SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010

TITLE = "NOVA_PROBE"
OUT = os.path.join("docs", "screenshots", "min-probe")


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD),
        ("biWidth", wt.LONG),
        ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD),
        ("biBitCount", wt.WORD),
        ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD),
        ("biXPelsPerMeter", wt.LONG),
        ("biYPelsPerMeter", wt.LONG),
        ("biClrUsed", wt.DWORD),
        ("biClrImportant", wt.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]


user32.GetDC.restype = wt.HDC
user32.GetDC.argtypes = [wt.HWND]
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
user32.FindWindowW.restype = wt.HWND
user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.SetWindowPos.argtypes = [
    wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.UINT
]
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
gdi32.CreateCompatibleDC.restype = wt.HDC
gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
gdi32.CreateDIBSection.restype = wt.HBITMAP
gdi32.CreateDIBSection.argtypes = [
    wt.HDC,
    ctypes.POINTER(BITMAPINFO),
    wt.UINT,
    ctypes.POINTER(ctypes.c_void_p),
    wt.HANDLE,
    wt.DWORD,
]
gdi32.SelectObject.restype = wt.HGDIOBJ
gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
gdi32.BitBlt.argtypes = [
    wt.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
    wt.HDC, ctypes.c_int, ctypes.c_int, wt.DWORD,
]
gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
gdi32.DeleteDC.argtypes = [wt.HDC]


class Region:
    """A screen rectangle copied into a DIB on demand."""

    def __init__(self, left, top, right, bottom):
        self.left, self.top = left, top
        self.width, self.height = right - left, bottom - top
        self.dc = user32.GetDC(None)
        self.mem = gdi32.CreateCompatibleDC(self.dc)
        info = BITMAPINFO()
        info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
        info.bmiHeader.biWidth = self.width
        info.bmiHeader.biHeight = -self.height
        info.bmiHeader.biPlanes = 1
        info.bmiHeader.biBitCount = 32
        info.bmiHeader.biCompression = DIB_RGB_COLORS
        self.bits = ctypes.c_void_p()
        self.bitmap = gdi32.CreateDIBSection(
            self.dc, ctypes.byref(info), DIB_RGB_COLORS, ctypes.byref(self.bits), None, 0
        )
        gdi32.SelectObject(self.mem, self.bitmap)
        self.size = self.width * self.height * 4

    def grab(self):
        gdi32.BitBlt(
            self.mem, 0, 0, self.width, self.height, self.dc, self.left, self.top,
            SRCCOPY | CAPTUREBLT,
        )
        return ctypes.string_at(self.bits, self.size)

    def close(self):
        gdi32.DeleteObject(self.bitmap)
        gdi32.DeleteDC(self.mem)
        user32.ReleaseDC(None, self.dc)


def sample(buf, width, height, step=8):
    """Every `step`-th pixel of the top rows, as BGRA tuples."""
    out = []
    stride = width * 4
    for y in range(0, height, step):
        row = y * stride
        for x in range(0, width, step):
            i = row + x * 4
            out.append((buf[i], buf[i + 1], buf[i + 2]))
    return out


def main():
    before = int(sys.argv[1]) if len(sys.argv) > 1 else 30
    after = int(sys.argv[2]) if len(sys.argv) > 2 else 110
    os.makedirs(OUT, exist_ok=True)
    for name in os.listdir(OUT):
        os.remove(os.path.join(OUT, name))

    subprocess.Popen(
        ["cmd.exe", "/c", f"title {TITLE}&color 1F&echo winova minimize probe&pause"],
        creationflags=subprocess.CREATE_NEW_CONSOLE,
    )
    hwnd = None
    for _ in range(100):
        hwnd = user32.FindWindowW(None, TITLE)
        if hwnd:
            break
        time.sleep(0.05)
    if not hwnd:
        print("no probe window")
        return 1
    user32.SetWindowPos(hwnd, None, 220, 140, 900, 660, SWP_NOZORDER | SWP_NOACTIVATE)
    time.sleep(0.6)

    region = Region(200, 120, 1140, 820)
    width, height = region.width, region.height
    frames = []
    start = time.perf_counter()
    triggered = None
    for index in range(before + after):
        buf = region.grab()
        at = time.perf_counter() - start
        frames.append((index, at, buf))
        if index == before - 1:
            user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE, 0)
            triggered = at
    region.close()
    user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE, 0)

    from PIL import Image

    reference = sample(frames[0][2], width, height)
    lines = []
    for index, at, buf in frames:
        pixels = sample(buf, width, height)
        mean = tuple(sum(p[channel] for p in pixels) // len(pixels) for channel in range(3))
        same = sum(
            1
            for a, b in zip(pixels, reference)
            if abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2]) < 24
        ) * 100 // len(pixels)
        image = Image.frombuffer("RGBA", (width, height), buf, "raw", "BGRA", 0, 1)
        image.convert("RGB").save(os.path.join(OUT, f"f{index:03d}_{at * 1000:07.1f}ms.png"))
        lines.append(
            f"f{index:03d} {at * 1000:8.1f}ms  mean={mean}  window_like={same:3d}%"
        )
    for line in lines:
        print(line)

    # Contact sheet of the frames around the trigger.
    sheet = Image.new("RGB", (4 * 235, ((after // 4) + 1) * 190), "black")
    picks = [f for f in frames if before - 4 <= f[0] < before + after][: after + 4]
    for slot, (index, at, buf) in enumerate(picks[:28]):
        image = Image.frombuffer("RGBA", (width, height), buf, "raw", "BGRA", 0, 1)
        image = image.convert("RGB").resize((235, 172))
        sheet.paste(image, ((slot % 4) * 235, (slot // 4) * 190))
    sheet.save(os.path.join(OUT, "sheet.png"))
    print(f"triggered at {triggered * 1000:.1f} ms, {len(frames)} frames")
    return 0


if __name__ == "__main__":
    sys.exit(main())
