"""Bakes Winova Fileman ('寻访') Option C icon (Frosted Glass Layered Drawer)
with TRUE behind-glass Gaussian blur refraction.

Writes:
  - assets/brand/winova-fileman.svg            (canonical 512x512 vector master)
  - apps/dock/assets/winova-filemanager.png    (256x256 8-bit straight-alpha RGBA)
  - assets/brand/winova-fileman.ico            (multi-size 16..256 PNG-in-ICO)

Also optionally renders a visual QA preview sheet when --preview <path> is given.

Usage:
  python scripts/bake-fileman-icon.py
  python scripts/bake-fileman-icon.py --preview <out.png>
"""

import argparse
import base64
import math
import subprocess
import tempfile
from pathlib import Path

import numpy as np
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
BRAND = ROOT / "assets" / "brand"
DOCK_PNG = ROOT / "apps" / "dock" / "assets" / "winova-filemanager.png"
MASTER_SVG = BRAND / "winova-fileman.svg"
OUT_ICO = BRAND / "winova-fileman.ico"

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
ICO_SIZES = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)


def squircle_path(cx=256.0, cy=256.0, r=224.0, n=4.8, steps=180) -> str:
    pts = []
    for i in range(steps):
        t = 2.0 * math.pi * i / steps
        ct, st = math.cos(t), math.sin(t)
        x = cx + r * math.copysign(abs(ct) ** (2.0 / n), ct)
        y = cy + r * math.copysign(abs(st) ** (2.0 / n), st)
        pts.append(f"{x:.2f},{y:.2f}")
    return "M " + " L ".join(pts) + " Z"


def build_svg() -> str:
    sq_outer = squircle_path(256, 256, 224, n=4.8)
    sq_rim = squircle_path(256, 256, 221, n=4.8)

    # Back deep-cobalt folder tab + middle vivid-cyan file sheet BOTH extend
    # behind the front frosted-glass drawer (y=210..414).
    # Outside the front plate they remain razor-sharp; strictly INSIDE the
    # front plate clip-path they are rendered through a real Gaussian blur
    # filter + frosted acrylic glaze + inner optical specular bevel!
    back_tab = (
        "M 116,134 C 116,112 134,96 156,96 L 236,96 "
        "C 254,96 264,106 274,120 L 284,132 L 356,132 "
        "C 378,132 396,148 396,170 L 396,356 "
        "C 396,374 382,388 364,388 L 148,388 "
        "C 130,388 116,374 116,356 Z"
    )
    mid_tab = (
        "M 100,188 C 100,166 118,150 140,150 L 372,150 "
        "C 394,150 412,166 412,188 L 412,354 "
        "C 412,374 396,390 376,390 L 136,390 "
        "C 116,390 100,374 100,354 Z"
    )

    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
  <defs>
    <clipPath id="c-clip"><path d="{sq_outer}"/></clipPath>
    <clipPath id="c-glass-clip">
      <rect x="84" y="210" width="344" height="206" rx="35"/>
    </clipPath>

    <!-- Cool porcelain-ice squircle base -->
    <linearGradient id="c-bg" x1="0.12" y1="0" x2="0.88" y2="1">
      <stop offset="0%" stop-color="#F8FCFF"/>
      <stop offset="52%" stop-color="#E2EFFC"/>
      <stop offset="100%" stop-color="#C1DBF8"/>
    </linearGradient>

    <!-- Back cobalt card -->
    <linearGradient id="c-layer1" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#2272FF"/>
      <stop offset="55%" stop-color="#1152D4"/>
      <stop offset="100%" stop-color="#0938A3"/>
    </linearGradient>

    <!-- Middle luminous cyan-azure card (richer bottom so blurred bleed glows nicely) -->
    <linearGradient id="c-layer2" x1="0.08" y1="0" x2="0.92" y2="1">
      <stop offset="0%" stop-color="#5CE0FF"/>
      <stop offset="48%" stop-color="#1AA0F8"/>
      <stop offset="100%" stop-color="#0E6CE0"/>
    </linearGradient>

    <!-- Translucent frosted white acrylic glaze over the blurred backdrop -->
    <linearGradient id="c-frost-glaze" x1="0.15" y1="0" x2="0.85" y2="1">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.72"/>
      <stop offset="42%" stop-color="#F2F8FF" stop-opacity="0.58"/>
      <stop offset="100%" stop-color="#DDF0FF" stop-opacity="0.70"/>
    </linearGradient>

    <!-- Top-edge refractive caustic sheen on the glass pane -->
    <linearGradient id="c-glass-sheen" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.78"/>
      <stop offset="22%" stop-color="#FFFFFF" stop-opacity="0.18"/>
      <stop offset="65%" stop-color="#FFFFFF" stop-opacity="0.0"/>
      <stop offset="100%" stop-color="#A8D8FF" stop-opacity="0.22"/>
    </linearGradient>

    <!-- Glass perimeter stroke -->
    <linearGradient id="c-glass-stroke" x1="0.2" y1="0" x2="0.8" y2="1">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.98"/>
      <stop offset="45%" stop-color="#FFFFFF" stop-opacity="0.52"/>
      <stop offset="100%" stop-color="#9AC9F8" stop-opacity="0.75"/>
    </linearGradient>

    <!-- Recessed machined cobalt drawer handle -->
    <linearGradient id="c-handle" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#0B42B8"/>
      <stop offset="100%" stop-color="#1D7FFF"/>
    </linearGradient>

    <!-- Outer squircle glass bevel -->
    <linearGradient id="c-rim" x1="0.15" y1="0" x2="0.85" y2="1">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.96"/>
      <stop offset="50%" stop-color="#FFFFFF" stop-opacity="0.28"/>
      <stop offset="100%" stop-color="#87BDF5" stop-opacity="0.68"/>
    </linearGradient>

    <!-- True Gaussian blur for layers occluded by the frosted front glass -->
    <filter id="c-backdrop-blur" x="-25%" y="-25%" width="150%" height="150%" color-interpolation-filters="sRGB">
      <feGaussianBlur stdDeviation="18" edgeMode="duplicate"/>
    </filter>

    <filter id="c-sh1" x="-15%" y="-15%" width="130%" height="140%">
      <feDropShadow dx="0" dy="9" stdDeviation="9" flood-color="#082D70" flood-opacity="0.22"/>
    </filter>
    <filter id="c-glass-drop" x="-18%" y="-18%" width="136%" height="145%">
      <feDropShadow dx="0" dy="14" stdDeviation="14" flood-color="#082864" flood-opacity="0.25"/>
    </filter>
    <filter id="c-handle-shadow" x="-20%" y="-40%" width="140%" height="190%">
      <feDropShadow dx="0" dy="2" stdDeviation="3" flood-color="#FFFFFF" flood-opacity="0.75"/>
    </filter>
  </defs>

  <g clip-path="url(#c-clip)">
    <!-- Base squircle background -->
    <rect x="0" y="0" width="512" height="512" fill="url(#c-bg)"/>

    <!-- Sharp unoccluded portions of back & middle tabs -->
    <path d="{back_tab}" fill="url(#c-layer1)" filter="url(#c-sh1)"/>
    <path d="{mid_tab}" fill="url(#c-layer2)" filter="url(#c-sh1)"/>
    <!-- Crisp specular top highlight on the middle cyan tab -->
    <line x1="126" y1="153" x2="386" y2="153" stroke="#FFFFFF" stroke-opacity="0.62" stroke-width="2.6" stroke-linecap="round"/>

    <!-- Soft drop shadow cast by the elevated frosted glass drawer onto background -->
    <rect x="84" y="210" width="344" height="206" rx="35" fill="#E8F3FF" fill-opacity="0.18" filter="url(#c-glass-drop)"/>

    <!-- TRUE FROSTED GLASS DRAWER: clipped backdrop + Gaussian blur + acrylic glaze -->
    <g clip-path="url(#c-glass-clip)">
      <!-- Re-composite background + both colored tabs, then Gaussian blur them inside glass bounds -->
      <g filter="url(#c-backdrop-blur)">
        <rect x="40" y="160" width="432" height="300" fill="url(#c-bg)"/>
        <path d="{back_tab}" fill="url(#c-layer1)"/>
        <path d="{mid_tab}" fill="url(#c-layer2)"/>
        <!-- Subtle bright inner cyan glow band peeking near upper-middle of glass -->
        <ellipse cx="256" cy="245" rx="145" ry="44" fill="#63DEFF" opacity="0.55"/>
      </g>

      <!-- Frosted white translucent acrylic glaze (lets blurred cyan/cobalt glow softly through!) -->
      <rect x="84" y="210" width="344" height="206" rx="35" fill="url(#c-frost-glaze)"/>
      <!-- Specular optical sheen across upper edge and lower inner bounce -->
      <rect x="84" y="210" width="344" height="206" rx="35" fill="url(#c-glass-sheen)"/>
      <!-- Crisp bright liquid-glass top lip refraction -->
      <path d="M 116,213 L 396,213" stroke="#FFFFFF" stroke-opacity="0.95" stroke-width="3.2" stroke-linecap="round"/>
    </g>

    <!-- Frosted glass beveled perimeter rim -->
    <rect x="85.5" y="211.5" width="341" height="203" rx="33.5"
          fill="none" stroke="url(#c-glass-stroke)" stroke-width="3"/>

    <!-- Recessed metallic drawer index pull pill -->
    <g filter="url(#c-handle-shadow)">
      <rect x="196" y="299" width="120" height="24" rx="12" fill="url(#c-handle)" opacity="0.94"/>
      <rect x="200" y="302" width="112" height="5.5" rx="2.75" fill="#FFFFFF" opacity="0.36"/>
    </g>
    <!-- Subtle tactile micro-dots -->
    <circle cx="150" cy="311" r="4.8" fill="#467EC2" opacity="0.40"/>
    <circle cx="362" cy="311" r="4.8" fill="#467EC2" opacity="0.40"/>

    <!-- Outer squircle inner rim highlight -->
    <path d="{sq_rim}" fill="none" stroke="url(#c-rim)" stroke-width="5"/>
  </g>
</svg>
"""


def render_svg_to_rgba(svg_text: str, size: int = 1024) -> Image.Image:
    """Renders SVG via headless Edge onto a 100% transparent canvas."""
    with tempfile.TemporaryDirectory(prefix="winova-bake-c-") as tmp:
        tmp_dir = Path(tmp)
        html = f"""<!doctype html>
<html><head><meta charset="utf-8"><style>
  html, body {{ margin: 0; padding: 0; width: {size}px; height: {size}px; background: transparent; overflow: hidden; }}
  svg {{ display: block; width: {size}px; height: {size}px; }}
</style></head><body>{svg_text}</body></html>"""
        html_path = tmp_dir / "icon.html"
        html_path.write_text(html, encoding="utf-8")
        out_png = tmp_dir / "master.png"
        profile = tmp_dir / "profile"
        profile.mkdir()
        subprocess.run(
            [
                EDGE,
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                f"--user-data-dir={profile}",
                f"--window-size={size},{size}",
                "--force-device-scale-factor=1",
                "--default-background-color=00000000",
                f"--screenshot={out_png}",
                html_path.as_uri(),
            ],
            check=True,
        )
        return Image.open(out_png).convert("RGBA")


def shrink_premultiplied(master: Image.Image, size: int) -> Image.Image:
    """Premultiplied Lanczos downsample -> straight-alpha 8-bit RGBA (zero halo)."""
    arr = np.asarray(master, dtype=np.float32) / 255.0
    arr[..., :3] *= arr[..., 3:4]
    pm = Image.fromarray(np.clip(arr * 255.0 + 0.5, 0, 255).astype(np.uint8))
    small = np.asarray(pm.resize((size, size), Image.LANCZOS), dtype=np.float32) / 255.0
    alpha = np.clip(small[..., 3:4], 0.0, 1.0)
    rgb = np.where(alpha > 1e-4, small[..., :3] / np.maximum(alpha, 1e-6), 0.0)
    out = np.dstack([np.clip(rgb, 0.0, 1.0), alpha])
    return Image.fromarray(np.clip(out * 255.0 + 0.5, 0, 255).astype(np.uint8))


def render_preview(master_256: Image.Image, preview_path: Path) -> None:
    """Renders a focused QA sheet comparing baked PNG at 256/64/48/32/24px and on Dark/Light Docks."""
    def png_uri(im: Image.Image) -> str:
        import io
        buf = io.BytesIO()
        im.save(buf, format="PNG")
        return "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode("ascii")

    def file_uri(p: Path) -> str:
        return "data:image/png;base64," + base64.b64encode(p.read_bytes()).decode("ascii")

    c_uri = png_uri(master_256)
    winova_uri = file_uri(BRAND / "winova-1024.png")
    trash_uri = file_uri(ROOT / "apps" / "dock" / "assets" / "trash-0.png")

    with tempfile.TemporaryDirectory(prefix="winova-prev-c-") as tmp:
        tmp_dir = Path(tmp)
        html = f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{
    width: 1200px; height: 680px; background: #F1F4F8;
    font-family: "Noto Sans SC", "Microsoft YaHei UI", sans-serif; color: #0F172A;
    padding: 28px 32px; display: flex; flex-direction: column; gap: 20px;
  }}
  h1 {{ font-size: 22px; font-weight: 700; }}
  p.sub {{ font-size: 13px; color: #475569; margin-top: 3px; }}
  .top {{ display: grid; grid-template-columns: 360px 1fr; gap: 20px; flex: 1; }}
  .panel {{
    background: #FFFFFF; border: 1px solid #DCE3EE; border-radius: 20px;
    padding: 20px; display: flex; flex-direction: column; justify-content: space-between;
  }}
  .hero-box {{
    flex: 1; display: flex; align-items: center; justify-content: center;
    background: repeating-conic-gradient(#F3F6FA 0% 25%, #FFFFFF 0% 50%) 50% / 20px 20px;
    border-radius: 14px; border: 1px solid #E5ECF5;
  }}
  .hero-box img {{ width: 256px; height: 256px; filter: drop-shadow(0 14px 22px rgba(9, 34, 82, 0.18)); }}
  .sizes {{ display: flex; align-items: flex-end; justify-content: space-around; padding: 24px 12px; }}
  .sz {{ display: flex; flex-direction: column; align-items: center; gap: 8px; }}
  .sz img {{ filter: drop-shadow(0 4px 8px rgba(9, 34, 82, 0.16)); }}
  .sz span {{ font-size: 11.5px; color: #64748B; }}
  .docks {{ display: grid; grid-template-columns: 1fr 1fr; gap: 18px; height: 170px; }}
  .dock-wall {{
    border-radius: 18px; padding: 14px 20px; display: flex; flex-direction: column;
    justify-content: space-between; align-items: center;
  }}
  .dock-wall.dark {{
    background: radial-gradient(circle at 22% 20%, #244C82 0%, transparent 55%),
                linear-gradient(135deg, #0E182B 0%, #162238 55%, #0D1524 100%);
    color: #E2E8F0;
  }}
  .dock-wall.light {{
    background: linear-gradient(135deg, #D9EEFF 0%, #EAF4FF 52%, #D7E5F9 100%);
    color: #1E293B; border: 1px solid #D3E1F2;
  }}
  .dock-label {{ align-self: flex-start; font-size: 12px; font-weight: 600; }}
  .pill {{
    display: flex; align-items: center; gap: 16px; padding: 10px 20px 8px;
    border-radius: 22px; backdrop-filter: blur(20px);
  }}
  .dark .pill {{ background: rgba(24, 30, 42, 0.58); border: 1px solid rgba(255,255,255,0.18); }}
  .light .pill {{ background: rgba(255, 255, 255, 0.60); border: 1px solid rgba(255,255,255,0.88); }}
  .slot {{ display: flex; flex-direction: column; align-items: center; gap: 4px; }}
  .slot img {{ width: 56px; height: 56px; filter: drop-shadow(0 4px 8px rgba(0,0,0,0.24)); }}
  .slot span {{ font-size: 10.5px; font-weight: 600; }}
</style></head><body>
  <div>
    <h1>方案 C 定稿验收：层叠玻璃抽屉（真背板高斯模糊版）</h1>
    <p class="sub">透明棋盘格验收无白边 · 前玻璃压住的钴蓝/青色标签经真实 feGaussianBlur 模糊透出 · 已直出 256px PNG 与全尺寸 ICO</p>
  </div>
  <div class="top">
    <div class="panel">
      <div class="hero-box"><img src="{c_uri}"></div>
    </div>
    <div class="panel">
      <div style="font-size:13px;font-weight:600;color:#334155;">实测烘焙产物（apps/dock/assets/winova-filemanager.png）多尺寸锐度</div>
      <div class="sizes">
        <div class="sz"><img src="{c_uri}" width="128" height="128"><span>128px</span></div>
        <div class="sz"><img src="{c_uri}" width="64" height="64"><span>64px (2x)</span></div>
        <div class="sz"><img src="{c_uri}" width="48" height="48"><span>48px (1x)</span></div>
        <div class="sz"><img src="{c_uri}" width="32" height="32"><span>32px</span></div>
        <div class="sz"><img src="{c_uri}" width="24" height="24"><span>24px</span></div>
        <div class="sz"><img src="{c_uri}" width="16" height="16"><span>16px</span></div>
      </div>
      <div style="font-size:12px;color:#64748B;line-height:1.6;">
        格式核验：8-bit Straight-Alpha RGBA PNG（256×256），透明区域 alpha=0 无杂色，可直接被 <code>apps/dock/src/file_manager.rs::decode()</code> 解码。
      </div>
    </div>
  </div>
  <div class="docks">
    <div class="dock-wall dark">
      <div class="dock-label">深色毛玻璃程序坞实景（56px）</div>
      <div class="pill">
        <div class="slot"><img src="{winova_uri}"><span>Winova</span></div>
        <div class="slot"><img src="{c_uri}"><span>寻访（新）</span></div>
        <div class="slot"><img src="{trash_uri}"><span>回收站</span></div>
      </div>
    </div>
    <div class="dock-wall light">
      <div class="dock-label">浅色毛玻璃程序坞实景（56px）</div>
      <div class="pill">
        <div class="slot"><img src="{winova_uri}"><span>Winova</span></div>
        <div class="slot"><img src="{c_uri}"><span>寻访（新）</span></div>
        <div class="slot"><img src="{trash_uri}"><span>回收站</span></div>
      </div>
    </div>
  </div>
</body></html>"""
        html_path = tmp_dir / "prev.html"
        html_path.write_text(html, encoding="utf-8")
        profile = tmp_dir / "profile"
        profile.mkdir()
        subprocess.run(
            [
                EDGE,
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                f"--user-data-dir={profile}",
                "--window-size=1200,680",
                "--force-device-scale-factor=2",
                f"--screenshot={preview_path}",
                html_path.as_uri(),
            ],
            check=True,
        )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--preview", type=Path, default=None)
    args = parser.parse_args()

    svg = build_svg()
    BRAND.mkdir(parents=True, exist_ok=True)
    MASTER_SVG.write_text(svg, encoding="utf-8")

    master = render_svg_to_rgba(svg, size=1024)
    png_256 = shrink_premultiplied(master, 256)
    png_256.save(DOCK_PNG, format="PNG", optimize=True)

    frames = [shrink_premultiplied(master, s) for s in ICO_SIZES]
    frames[-1].save(
        OUT_ICO,
        sizes=[(s, s) for s in ICO_SIZES],
        append_images=frames[:-1],
        bitmap_format="png",
    )
    print(f"Wrote {MASTER_SVG}")
    print(f"Wrote {DOCK_PNG} ({png_256.size}, {png_256.mode})")
    print(f"Wrote {OUT_ICO} ({len(ICO_SIZES)} sizes)")

    if args.preview:
        render_preview(png_256, args.preview)
        print(f"Wrote preview {args.preview}")


if __name__ == "__main__":
    main()
