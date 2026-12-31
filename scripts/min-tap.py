"""Sub-millisecond look at the minimize flash: one probe pixel, tight loop.

A console window is put at a fixed spot and asked to minimize while a single
pixel at its centre is read as fast as GDI allows. The log says, to the
millisecond, when the window's colour stops being on screen and when it comes
back.

    python scripts/min-tap.py [samples_before]
"""

import ctypes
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

LEFT, TOP, WIDTH, HEIGHT = 220, 140, 900, 660
PROBE = (LEFT + WIDTH // 2, TOP + HEIGHT // 2)
WM_SYSCOMMAND = 0x0112
SC_MINIMIZE = 0xF020
SC_CLOSE = 0xF060

class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG),
        ("biYPelsPerMeter", wt.LONG), ("biClrUsed", wt.DWORD),
        ("biClrImportant", wt.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]


gdi32.CreateCompatibleDC.restype = wt.HDC
gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
gdi32.CreateDIBSection.restype = wt.HBITMAP
gdi32.CreateDIBSection.argtypes = [
    wt.HDC, ctypes.POINTER(BITMAPINFO), wt.UINT,
    ctypes.POINTER(ctypes.c_void_p), wt.HANDLE, wt.DWORD,
]
gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
gdi32.SelectObject.restype = wt.HGDIOBJ
gdi32.BitBlt.argtypes = [
    wt.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
    wt.HDC, ctypes.c_int, ctypes.c_int, wt.DWORD,
]
gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
gdi32.DeleteDC.argtypes = [wt.HDC]
user32.GetDC.restype = wt.HDC
user32.GetDC.argtypes = [wt.HWND]
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
gdi32.GetPixel.restype = wt.DWORD
gdi32.GetPixel.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]
user32.FindWindowW.restype = wt.HWND
user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.SetWindowPos.argtypes = [
    wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.UINT
]
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]


def rgb(color):
    return (color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF)


def main():
    before = float(sys.argv[1]) if len(sys.argv) > 1 else 60.0
    subprocess.Popen(
        ["cmd.exe", "/c", "title NOVA_TAP&color 1F&echo probe&pause"],
        creationflags=subprocess.CREATE_NEW_CONSOLE,
    )
    hwnd = None
    for _ in range(100):
        hwnd = user32.FindWindowW(None, "NOVA_TAP")
        if hwnd:
            break
        time.sleep(0.05)
    if not hwnd:
        print("no window")
        return 1
    user32.SetWindowPos(hwnd, None, LEFT, TOP, WIDTH, HEIGHT, 0x0004 | 0x0010)
    time.sleep(0.8)

    screen = user32.GetDC(None)
    mem = gdi32.CreateCompatibleDC(screen)
    bits = ctypes.c_void_p()
    info = BITMAPINFO()
    info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    info.bmiHeader.biWidth = 1
    info.bmiHeader.biHeight = -1
    info.bmiHeader.biPlanes = 1
    info.bmiHeader.biBitCount = 32
    info.bmiHeader.biCompression = 0
    bitmap = gdi32.CreateDIBSection(screen, ctypes.byref(info), 0, ctypes.byref(bits), None, 0)
    gdi32.SelectObject(mem, bitmap)
    start = time.perf_counter()
    samples = []
    posted = None
    while True:
        at = time.perf_counter() - start
        if posted is None and at * 1000 >= before:
            user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE, 0)
            posted = at
        gdi32.BitBlt(mem, 0, 0, 1, 1, screen, PROBE[0], PROBE[1], 0x00CC0020 | 0x40000000)
        raw = ctypes.string_at(bits, 4)
        color = (raw[2], raw[1], raw[0])
        samples.append((at, color))
        if at * 1000 > before + 400:
            break
    gdi32.DeleteObject(bitmap)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(None, screen)
    user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE, 0)

    blue = lambda c: c[2] > 170 and c[2] - c[0] > 70 and c[1] > 90
    base = samples[0][1]
    print(f"interval {(samples[-1][0] - samples[0][0]) * 1000 / len(samples):.2f} ms/sample, "
          f"{len(samples)} samples")
    print(f"window pixel {base} blue={blue(base)}, minimize posted at {posted * 1000:.1f} ms")

    gone_at = None
    back_at = None
    for at, color in samples:
        if at < posted:
            continue
        if gone_at is None and not blue(color):
            gone_at = at
        elif gone_at is not None and back_at is None and blue(color):
            back_at = at
    if gone_at is None:
        print("window never left the screen")
        return 0
    print(f"window colour gone at {gone_at * 1000:.1f} ms "
          f"({(gone_at - posted) * 1000:.1f} ms after the request)")
    if back_at is None:
        print("it never came back in the sampled window")
    else:
        print(f"back at {back_at * 1000:.1f} ms: "
              f"gap of {(back_at - gone_at) * 1000:.1f} ms")
    for at, color in samples:
        if gone_at - 0.02 <= at <= (back_at or gone_at + 0.05):
            print(f"  {at * 1000:8.1f} ms  {color}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
