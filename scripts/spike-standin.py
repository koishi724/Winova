"""How long does a stand-in with a DWM thumbnail take to appear on screen?

Creates its own source window (a tool window, so the running dock ignores it),
turns its system transitions off, minimizes it, then puts up a stand-in that
shows a DWM thumbnail of the minimized window and counts the frames until the
window's pixels are back on screen.

    python scripts/spike-standin.py hidden   # create + show in one go (today)
    python scripts/spike-standin.py warm     # create early, show later
    python scripts/spike-standin.py shown    # show early, register + place later
"""

import ctypes
import sys
import time
from ctypes import wintypes as wt

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)

try:
    ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
except Exception:
    pass

SRCCOPY = 0x00CC0020
CAPTUREBLT = 0x40000000
DIB_RGB_COLORS = 0
WM_SYSCOMMAND = 0x0112
SC_MINIMIZE = 0xF020
SC_CLOSE = 0xF060
SWP_NOMOVE = 0x0002
SWP_NOSIZE = 0x0001
SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010
SWP_SHOWWINDOW = 0x0040
SW_SHOWNOACTIVATE = 4
WS_POPUP = 0x80000000
WS_OVERLAPPEDWINDOW = 0x00CF0000
WS_EX_LAYERED = 0x00080000
WS_EX_TRANSPARENT = 0x00000020
WS_EX_TOPMOST = 0x00000008
WS_EX_TOOLWINDOW = 0x00000080
WS_EX_NOACTIVATE = 0x08000000
WS_EX_NOREDIRECTIONBITMAP = 0x00200000
CW_USEDEFAULT = 0x80000000
DWMWA_TRANSITIONS_FORCEDISABLED = 3

DWM_TNP_RECTDESTINATION = 0x00000001
DWM_TNP_VISIBLE = 0x00000008
DWM_TNP_OPACITY = 0x00000004
DWM_TNP_SOURCECLIENTAREAONLY = 0x00000010

LEFT, TOP, WIDTH, HEIGHT = 220, 140, 900, 660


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


class DWM_THUMBNAIL_PROPERTIES(ctypes.Structure):
    _fields_ = [
        ("dwFlags", wt.DWORD),
        ("rcDestination", wt.RECT),
        ("rcSource", wt.RECT),
        ("opacity", ctypes.c_ubyte),
        ("fVisible", wt.BOOL),
        ("fSourceClientAreaOnly", wt.BOOL),
    ]


WNDPROC = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)


class WNDCLASSW(ctypes.Structure):
    _fields_ = [
        ("style", wt.UINT), ("lpfnWndProc", WNDPROC),
        ("cbClsExtra", ctypes.c_int), ("cbWndExtra", ctypes.c_int),
        ("hInstance", wt.HINSTANCE), ("hIcon", wt.HICON), ("hCursor", wt.HANDLE),
        ("hbrBackground", wt.HBRUSH), ("lpszMenuName", wt.LPCWSTR),
        ("lpszClassName", wt.LPCWSTR),
    ]


user32.GetDC.restype = wt.HDC
user32.GetDC.argtypes = [wt.HWND]
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
user32.CreateWindowExW.restype = wt.HWND
user32.CreateWindowExW.argtypes = [
    wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD,
    ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
    wt.HWND, wt.HMENU, wt.HINSTANCE, wt.LPVOID,
]
user32.RegisterClassW.argtypes = [ctypes.POINTER(WNDCLASSW)]
user32.DefWindowProcW.restype = ctypes.c_ssize_t
user32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.ShowWindow.argtypes = [wt.HWND, ctypes.c_int]
user32.FindWindowW.restype = wt.HWND
user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.SetWindowPos.argtypes = [
    wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.UINT
]
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.GetModuleHandleW.restype = wt.HINSTANCE
gdi32.CreateSolidBrush.restype = wt.HBRUSH
dwmapi.DwmSetWindowAttribute.argtypes = [
    wt.HWND, wt.DWORD, ctypes.c_void_p, wt.DWORD
]
user32.DestroyWindow.argtypes = [wt.HWND]
dwmapi.DwmRegisterThumbnail.argtypes = [wt.HWND, wt.HWND, ctypes.POINTER(ctypes.c_void_p)]
dwmapi.DwmUpdateThumbnailProperties.argtypes = [
    ctypes.c_void_p, ctypes.POINTER(DWM_THUMBNAIL_PROPERTIES)
]
gdi32.CreateCompatibleDC.restype = wt.HDC
gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
gdi32.CreateDIBSection.restype = wt.HBITMAP
gdi32.CreateDIBSection.argtypes = [
    wt.HDC, ctypes.POINTER(BITMAPINFO), wt.UINT,
    ctypes.POINTER(ctypes.c_void_p), wt.HANDLE, wt.DWORD,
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


def blue_share(buf, width, height, step=6):
    stride = width * 4
    hit = total = 0
    for y in range(0, height, step):
        row = y * stride
        for x in range(0, width, step):
            i = row + x * 4
            b, g, r = buf[i], buf[i + 1], buf[i + 2]
            total += 1
            if b > 170 and b - r > 70 and g > 90:
                hit += 1
    return 100 * hit // max(1, total)


BRUSH = None
PROCS = []


def window(ex, klass_name, title, style, left, top, width, height, brush=None):
    proc = WNDPROC(lambda h, m, w, l: user32.DefWindowProcW(h, m, w, l))
    PROCS.append(proc)
    instance = kernel32.GetModuleHandleW(None)
    klass = WNDCLASSW()
    klass.lpfnWndProc = proc
    klass.hInstance = instance
    klass.lpszClassName = klass_name
    klass.hbrBackground = brush or 0
    user32.RegisterClassW(ctypes.byref(klass))
    return user32.CreateWindowExW(
        ex, klass_name, title, style, left, top, width, height,
        None, None, instance, None,
    )


def place(hwnd, thumbnail):
    props = DWM_THUMBNAIL_PROPERTIES()
    props.dwFlags = (
        DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY
        | DWM_TNP_SOURCECLIENTAREAONLY
    )
    props.rcDestination = wt.RECT(LEFT, TOP, LEFT + WIDTH, TOP + HEIGHT)
    props.opacity = 255
    props.fVisible = True
    props.fSourceClientAreaOnly = False
    dwmapi.DwmUpdateThumbnailProperties(thumbnail, ctypes.byref(props))


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "hidden"
    brush = gdi32.CreateSolidBrush(0x00F39621)  # BGR: bright blue
    if mode == "console":
        import subprocess
        subprocess.Popen(
            ["cmd.exe", "/c", "title NOVA_SRC&color 1F&echo console source&pause"],
            creationflags=subprocess.CREATE_NEW_CONSOLE,
        )
        src = None
        for _ in range(100):
            src = user32.FindWindowW(None, "NOVA_SRC")
            if src:
                break
            time.sleep(0.05)
        user32.SetWindowPos(src, None, LEFT, TOP, WIDTH, HEIGHT, SWP_NOZORDER | SWP_NOACTIVATE)
    else:
        src = window(
            WS_EX_TOOLWINDOW, "WinovaSpikeSrc", "NOVA_SRC",
            WS_OVERLAPPEDWINDOW, LEFT, TOP, WIDTH, HEIGHT, brush,
        )
        user32.ShowWindow(src, SW_SHOWNOACTIVATE)
    off = wt.BOOL(True)
    dwmapi.DwmSetWindowAttribute(
        src, DWMWA_TRANSITIONS_FORCEDISABLED, ctypes.byref(off), ctypes.sizeof(off)
    )
    time.sleep(0.5)

    region = Region(LEFT, TOP, LEFT + WIDTH, TOP + HEIGHT)
    stand = window(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
        | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
        "WinovaSpikeStand", "", WS_POPUP, 0, 0, 1920, 1080,
    ) if mode != "hidden" else None
    thumb = ctypes.c_void_p()
    if mode == "warm":
        dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
        place(stand, thumb)
    if mode == "shown":
        user32.ShowWindow(stand, SW_SHOWNOACTIVATE)
        time.sleep(0.3)
    if mode == "warmreg":
        dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
        place(stand, thumb)
        time.sleep(0.2)
    if mode == "keeplive":
        user32.SetWindowPos(stand, None, -3000, 0, 1920, 1080, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW)
        dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
        place(stand, thumb)
        time.sleep(0.3)
    if mode == "prereg":
        dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
        place(stand, thumb)
        time.sleep(0.3)

    user32.ShowWindow(src, 6)  # SW_MINIMIZE; SC_MINIMIZE is ignored for this window

    rows = []
    start = time.perf_counter()
    shown_at = None
    gone = []
    for index in range(200):
        buf = region.grab()
        at = time.perf_counter() - start
        share = blue_share(buf, region.width, region.height)
        rows.append((index, at, share))
        if share <= 2:
            gone.append(at)
        if shown_at is None and len(gone) >= 2:
            show_start = time.perf_counter()
            if mode == "keeplive":
                user32.SetWindowPos(stand, None, 0, 0, 1920, 1080, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW)
            elif mode in ("hidden", "console", "warmreg"):
                if mode in ("hidden", "console"):
                    stand = window(
                        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                        "WinovaSpikeStand", "", WS_POPUP, 0, 0, 1920, 1080,
                    )
                    dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
                    place(stand, thumb)
            elif mode == "shown":
                dwmapi.DwmRegisterThumbnail(stand, src, ctypes.byref(thumb))
                place(stand, thumb)
            user32.SetWindowPos(
                stand, None, 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            shown_at = time.perf_counter()
            setup = (shown_at - show_start) * 1000
        if shown_at and (time.perf_counter() - shown_at) > 0.35:
            break

    for index, at, share in rows:
        print(f"f{index:03d} {at * 1000:8.1f}ms blue={share:3d}%")

    first_blue = None
    for index, at, share in rows:
        if shown_at and at * 1000 > (shown_at - start) * 1000 - 1 and share > 40:
            first_blue = at
            break
    if shown_at and first_blue:
        print(
            f"\nmode={mode} setup={setup:.1f}ms  "
            f"visible after {(first_blue - (shown_at - start)) * 1000:.1f}ms"
        )
    else:
        print(f"\nmode={mode} no frame with the window back")
    if stand:
        user32.SetWindowPos(
            stand, None, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        user32.DestroyWindow(stand)
    user32.DestroyWindow(src)
    return 0


if __name__ == "__main__":
    sys.exit(main())
