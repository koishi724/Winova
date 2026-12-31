import ctypes, sys
from ctypes import wintypes as wt
from PIL import Image
u=ctypes.WinDLL("user32"); g=ctypes.WinDLL("gdi32")
u.GetDC.restype=wt.HDC; u.GetDC.argtypes=[wt.HWND]; u.ReleaseDC.argtypes=[wt.HWND,wt.HDC]
g.CreateCompatibleDC.restype=wt.HDC; g.CreateCompatibleDC.argtypes=[wt.HDC]
g.DeleteObject.argtypes=[wt.HGDIOBJ]; g.DeleteDC.argtypes=[wt.HDC]
class BIH(ctypes.Structure):
    _fields_=[("biSize",wt.DWORD),("biWidth",wt.LONG),("biHeight",wt.LONG),("biPlanes",wt.WORD),("biBitCount",wt.WORD),("biCompression",wt.DWORD),("biSizeImage",wt.DWORD),("biXPelsPerMeter",wt.LONG),("biYPelsPerMeter",wt.LONG),("biClrUsed",wt.DWORD),("biClrImportant",wt.DWORD)]
class BI(ctypes.Structure):
    _fields_=[("bmiHeader",BIH),("bmiColors",wt.DWORD*3)]
g.CreateDIBSection.restype=wt.HBITMAP
g.CreateDIBSection.argtypes=[wt.HDC,ctypes.POINTER(BI),wt.UINT,ctypes.POINTER(ctypes.c_void_p),wt.HANDLE,wt.DWORD]
g.SelectObject.argtypes=[wt.HDC,wt.HGDIOBJ]; g.SelectObject.restype=wt.HGDIOBJ
g.BitBlt.argtypes=[wt.HDC,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_int,wt.HDC,ctypes.c_int,ctypes.c_int,wt.DWORD]
def grab(L,T,W,H,path):
    dc=u.GetDC(None); mem=g.CreateCompatibleDC(dc)
    bi=BI(); bi.bmiHeader.biSize=ctypes.sizeof(BIH); bi.bmiHeader.biWidth=W; bi.bmiHeader.biHeight=-H
    bi.bmiHeader.biPlanes=1; bi.bmiHeader.biBitCount=32
    bits=ctypes.c_void_p(); bmp=g.CreateDIBSection(dc,ctypes.byref(bi),0,ctypes.byref(bits),None,0)
    g.SelectObject(mem,bmp)
    g.BitBlt(mem,0,0,W,H,dc,L,T,0x00CC0020|0x40000000)
    buf=ctypes.string_at(bits,W*H*4)
    Image.frombuffer("RGBA",(W,H),buf,"raw","BGRA",0,1).convert("RGB").save(path)
    g.DeleteObject(bmp); g.DeleteDC(mem); u.ReleaseDC(None,dc)
if __name__=="__main__":
    L,T,W,H=map(int,sys.argv[1:5]); grab(L,T,W,H,sys.argv[5]); print("saved",sys.argv[5])
