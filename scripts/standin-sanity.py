"""Stand-in sanity check: does a DWM thumbnail of a minimized window draw?

Minimizes a console window with its transitions off, then shows a stand-in
window with a thumbnail of it, and saves what the screen looks like.
"""

import ctypes
import os
import subprocess
import sys
import time
from ctypes import wintypes as wt

sys.path.insert(0, os.path.dirname(__file__))
import importlib.util

spec = importlib.util.spec_from_file_location(
    "spike", os.path.join(os.path.dirname(__file__), "spike-standin.py")
)
spike = importlib.util.module_from_spec(spec)
spec.loader.exec_module(spike)

user32 = spike.user32
dwmapi = spike.dwmapi
gdi32 = spike.gdi32
wt = spike.wt

LEFT, TOP, WIDTH, HEIGHT = 220, 140, 900, 660


def main():
    subprocess.Popen(
        ["cmd.exe", "/c", "title NOVA_SANITY&color 1F&echo sanity&pause"],
        creationflags=subprocess.CREATE_NEW_CONSOLE,
    )
    src = None
    for _ in range(100):
        src = user32.FindWindowW(None, "NOVA_SANITY")
        if src:
            break
        time.sleep(0.05)
    user32.SetWindowPos(src, None, LEFT, TOP, WIDTH, HEIGHT, 0x0004 | 0x0010)
    off = wt.BOOL(True)
    dwmapi.DwmSetWindowAttribute(src, 3, ctypes.byref(off), ctypes.sizeof(off))
    time.sleep(0.5)

    stand = spike.window(
        0x00080000 | 0x00000020 | 0x00000008 | 0x00000080 | 0x08000000 | 0x00200000,
        "WinovaSanityStand", "", 0x80000000, 0, 0, 1920, 1080,
    )
    thumb = ctypes.c_void_p()
    hr = dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
    print(f"register hr={hr:#x} thumb={thumb.value}")
    spike.place(stand, thumb)
    print(f"update hr={dwmapi.DwmUpdateThumbnailProperties(thumb, ctypes.byref(spike.DWM_THUMBNAIL_PROPERTIES())):#x} (empty props)")
    spike.place(stand, thumb)
    user32.ShowWindow(stand, 4)
    user32.SetWindowPos(stand, None, 0, 0, 0, 0, 0x0002 | 0x0001 | 0x0004 | 0x0010 | 0x0040)
    time.sleep(0.4)

    # Visible while the source is still alive.
    from PIL import Image

    region = spike.Region(200, 120, 1140, 820)
    buf = region.grab()
    Image.frombuffer("RGBA", (region.width, region.height), buf, "raw", "BGRA", 0, 1).convert(
        "RGB"
    ).save("docs/screenshots/standin-alive.png")
    print("alive blue", spike.blue_share(buf, region.width, region.height))

    user32.ShowWindow(src, 6)
    time.sleep(0.4)
    buf = region.grab()
    Image.frombuffer("RGBA", (region.width, region.height), buf, "raw", "BGRA", 0, 1).convert(
        "RGB"
    ).save("docs/screenshots/standin-minimized.png")
    print("minimized blue", spike.blue_share(buf, region.width, region.height))
    user32.DestroyWindow(stand)
    return 0


if __name__ == "__main__":
    sys.exit(main())
