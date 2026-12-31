"""Development helper: post a message to one of Winova's windows and capture
the region around the HUD. No mouse or keyboard input is generated.

Usage:
    python scripts/hud-shot.py <class> <message> [out.png]
"""
import ctypes
import ctypes.wintypes as w
import sys
import time

from PIL import ImageGrab

user32 = ctypes.windll.user32
user32.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]


def windows():
    found = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, w.HWND, w.LPARAM)
    def visit(hwnd, _):
        name = ctypes.create_unicode_buffer(256)
        user32.GetClassNameW(hwnd, name, 256)
        pid = w.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        found.append((hwnd, name.value, pid.value, bool(user32.IsWindowVisible(hwnd))))
        return True

    user32.EnumWindows(visit, 0)
    return found


def main():
    target = sys.argv[1]
    message = int(sys.argv[2], 0)
    out = sys.argv[3] if len(sys.argv) > 3 else "docs/screenshots/hud-media.png"
    handles = [h for h, name, _, _ in windows() if name == target]
    if not handles:
        raise SystemExit(f"no window with class {target}")
    print("handles:", [hex(h) for h in handles])
    for hwnd in handles:
        user32.PostMessageW(hwnd, message, 0, 0)
    time.sleep(0.9)
    region = (1920 - 340, 30, 1920, 30 + 330)
    image = ImageGrab.grab(bbox=region)
    image.resize((image.width * 2, image.height * 2)).save(out)
    print("saved", out, image.size)


if __name__ == "__main__":
    main()
