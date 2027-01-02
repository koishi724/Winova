//! Native zero-browser QR Share popup (`WinovaQrPopup`).
//!
//! Renders a crisp, Apple-grade floating QR code card directly on screen
//! (pure DirectComposition, no browser launch needed!) whenever a file is
//! shared to phone from Fileman or the Dynamic Island.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_shell::{icons::IconImage, system::primary_monitor};
use windows::{
    UI::{
        Color,
        Composition::{
            Compositor, ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual,
            VisualCollection,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                HWND_TOPMOST, IDC_ARROW, IDC_HAND, KillTimer, LoadCursorW, RegisterClassW, SW_HIDE,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursor, SetTimer, SetWindowPos, ShowWindow,
                WM_LBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    type_scale::{BODY, CAPTION, LABEL},
    window_frame,
};

const WIDTH: f32 = 280.0;
const HEIGHT: f32 = 342.0;
const QR_BOX: f32 = 204.0;
const RADIUS: f32 = 22.0;
const OUTSIDE_TIMER: usize = 1;
/// Grace period after opening so the mouse click that summoned the QR popup
/// (e.g. clicking "发送到手机" in Fileman or Settings) never dismisses it.
const OUTSIDE_GRACE: Duration = Duration::from_millis(320);

fn mouse_buttons_down() -> bool {
    // SAFETY: Read-only async key state queries.
    unsafe {
        (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(i32::from(VK_RBUTTON.0)) as u16 & 0x8000) != 0
    }
}

thread_local! {
    static POPUP: RefCell<Option<QrPopup>> = const { RefCell::new(None) };
}

struct QrPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    _compositor: Compositor,
    _root: ContainerVisual,
    url: String,
    copy_hit: (f32, f32, f32, f32),
    close_hit: (f32, f32, f32, f32),
    shown_at: Instant,
    mouse_was_down: bool,
    _labels: Vec<LabelBrush>,
}

/// Shows the native floating QR card at top-center below the Dynamic Island.
pub fn show(gfx: &Gfx, title: &str, subtitle: &str, url: &str, qr_svg: &str) {
    POPUP.with(|cell| {
        let _ = cell.borrow_mut().take();
        match QrPopup::create(gfx, title, subtitle, url, qr_svg) {
            Ok(p) => *cell.borrow_mut() = Some(p),
            Err(e) => eprintln!("winova: qr popup failed: {e:#}"),
        }
    });
}

pub fn hide() {
    POPUP.with(|cell| {
        let _ = cell.borrow_mut().take();
    });
}

impl QrPopup {
    fn create(gfx: &Gfx, title: &str, subtitle: &str, url: &str, qr_svg: &str) -> Result<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaQrPopup");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(qr_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova QR"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            window_frame::apply(hwnd, true, false);
            window_frame::without_shadow(hwnd);
            hwnd
        };

        let c = gfx.compositor.clone();
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
        let screen = primary_monitor().map_or(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            |m| m.screen,
        );

        let px = |v: f32| (v * scale).round();
        let w = px(WIDTH);
        let h = px(HEIGHT);
        let x = (screen.left + screen.right) / 2 - (w as i32) / 2;
        let y = screen.top + px(48.0) as i32;

        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(w, h))?;
        let layers = root.Children()?;

        // Sleek obsidian card matching Dynamic Island aesthetic
        add_rounded(
            &c,
            &layers,
            0.0,
            0.0,
            w,
            h,
            px(RADIUS),
            rgba(14, 17, 23, 250),
            Some(rgba(255, 255, 255, 42)),
        )?;

        let mut labels = Vec::new();
        let title_lbl = gfx.text_brush_fitted(title, scale, BODY, true, Ink::Light, w - px(44.0))?;
        place(&c, &layers, &title_lbl, (w - title_lbl.width) / 2.0, px(16.0), 0.98)?;
        labels.push(title_lbl);

        let sub_text = if subtitle.is_empty() {
            "手机相机扫码即可无损下载"
        } else {
            subtitle
        };
        let sub_lbl = gfx.text_brush_fitted(sub_text, scale, CAPTION, false, Ink::Light, w - px(36.0))?;
        place(&c, &layers, &sub_lbl, (w - sub_lbl.width) / 2.0, px(39.0), 0.65)?;
        labels.push(sub_lbl);

        // White quiet-zone frame for maximum camera scan reliability
        let qr_side = px(QR_BOX);
        let qr_x = ((w - qr_side) / 2.0).round();
        let qr_y = px(66.0);
        add_rounded(&c, &layers, qr_x, qr_y, qr_side, qr_side, px(16.0), rgba(255, 255, 255, 255), None)?;

        // Rasterize SVG `<rect>` modules cleanly into an RGBA IconImage (instant, crisp!)
        let raster_px = (qr_side - px(16.0)).max(64.0).round() as u32;
        if let Some(img) = rasterize_qr_svg(qr_svg, raster_px) {
            let brush = gfx.icon_brush(&img, raster_px)?;
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetSize(Vector2::new(raster_px as f32, raster_px as f32))?;
            sprite.SetOffset(Vector3::new(qr_x + px(8.0), qr_y + px(8.0), 0.0))?;
            sprite.SetBrush(&brush)?;
            layers.InsertAtTop(&sprite)?;
        }

        // Bottom buttons: Copy Link + Close
        let btn_h = px(32.0);
        let btn_y = h - px(18.0) - btn_h;
        let gap = px(10.0);
        let btn_w = (w - px(36.0) - gap) / 2.0;

        let copy_x = px(18.0);
        add_rounded(&c, &layers, copy_x, btn_y, btn_w, btn_h, btn_h / 2.0, rgba(56, 189, 248, 255), None)?;
        let copy_lbl = gfx.ui_text_brush("复制链接", scale, LABEL - 0.5, Weight::Semibold, Ink::Dark, None)?;
        place(&c, &layers, &copy_lbl, copy_x + (btn_w - copy_lbl.width) / 2.0, btn_y + (btn_h - copy_lbl.height) / 2.0, 1.0)?;
        labels.push(copy_lbl);

        let close_x = copy_x + btn_w + gap;
        add_rounded(&c, &layers, close_x, btn_y, btn_w, btn_h, btn_h / 2.0, rgba(255, 255, 255, 26), None)?;
        let close_lbl = gfx.ui_text_brush("关闭", scale, LABEL - 0.5, Weight::Semibold, Ink::Light, None)?;
        place(&c, &layers, &close_lbl, close_x + (btn_w - close_lbl.width) / 2.0, btn_y + (btn_h - close_lbl.height) / 2.0, 0.96)?;
        labels.push(close_lbl);

        target.SetRoot(&root)?;
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            SetTimer(Some(hwnd), OUTSIDE_TIMER, 60, None);
        }

        Ok(Self {
            hwnd,
            _target: target,
            _compositor: c,
            _root: root,
            url: url.to_owned(),
            copy_hit: (copy_x, btn_y, copy_x + btn_w, btn_y + btn_h),
            close_hit: (close_x, btn_y, close_x + btn_w, btn_y + btn_h),
            shown_at: Instant::now(),
            mouse_was_down: mouse_buttons_down(),
            _labels: labels,
        })
    }
}

impl Drop for QrPopup {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn qr_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if w.0 == OUTSIDE_TIMER => {
            let down = mouse_buttons_down();
            let should_check = POPUP.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(p) = g.as_mut()
                {
                    let rising = down && !p.mouse_was_down;
                    p.mouse_was_down = down;
                    rising && p.shown_at.elapsed() >= OUTSIDE_GRACE
                } else {
                    false
                }
            });
            if should_check {
                let mut pt = POINT::default();
                let mut rect = RECT::default();
                if unsafe { GetCursorPos(&raw mut pt) }.is_ok()
                    && unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok()
                {
                    let inside = pt.x >= rect.left
                        && pt.x < rect.right
                        && pt.y >= rect.top
                        && pt.y < rect.bottom;
                    if !inside {
                        hide();
                    }
                }
            }
        }
        WM_LBUTTONUP => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut action = 0u8;
            let mut url_copy = String::new();
            POPUP.with(|cell| {
                if let Ok(g) = cell.try_borrow()
                    && let Some(p) = g.as_ref()
                {
                    if hit(p.copy_hit, x, y) {
                        action = 1;
                        url_copy = p.url.clone();
                    } else if hit(p.close_hit, x, y) {
                        action = 2;
                    }
                }
            });
            if action == 1 {
                let _ = winova_island_ipc::copy_text_to_clipboard(&url_copy, false);
                hide();
            } else if action == 2 {
                hide();
            }
        }
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&raw mut pt) }.is_ok() {
                let mut rect = RECT::default();
                if unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok() {
                    let lx = (pt.x - rect.left) as f32;
                    let ly = (pt.y - rect.top) as f32;
                    let over = POPUP.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|g| g.as_ref().map(|p| hit(p.copy_hit, lx, ly) || hit(p.close_hit, lx, ly)))
                            .unwrap_or(false)
                    });
                    if over && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) } {
                        unsafe { SetCursor(Some(hand)) };
                        return LRESULT(1);
                    }
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

fn hit(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x < r.2 && y >= r.1 && y < r.3
}

/// Parses `winova-drop`'s deterministic SVG QR (`viewBox="0 0 N N"` with either
/// `<path d="M<x> <y>h<w>v<h>h-<w>z..."/>` runs or `<rect x=.. y=.. width=.. height=../>`)
/// into a crisp pixel-aligned BGRA `IconImage` for DirectComposition.
fn rasterize_qr_svg(svg: &str, size_px: u32) -> Option<IconImage> {
    let vb_idx = svg.find("viewBox=\"")?;
    let vb_rest = &svg[vb_idx + 9..];
    let vb_end = vb_rest.find('"')?;
    let nums: Vec<f32> = vb_rest[..vb_end]
        .split_whitespace()
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() < 4 || nums[2] <= 0.0 {
        return None;
    }
    let grid = nums[2];
    let s = size_px as usize;
    let mut pixels = vec![255u8; s * s * 4]; // solid white background

    let mut fill_rect = |x: f32, y: f32, rw: f32, rh: f32| {
        let x0 = ((x / grid) * s as f32).floor().max(0.0) as usize;
        let y0 = ((y / grid) * s as f32).floor().max(0.0) as usize;
        let x1 = (((x + rw) / grid) * s as f32).ceil().min(s as f32) as usize;
        let y1 = (((y + rh) / grid) * s as f32).ceil().min(s as f32) as usize;
        for py in y0..y1 {
            for px in x0..x1 {
                let off = (py * s + px) * 4;
                pixels[off] = 14;
                pixels[off + 1] = 17;
                pixels[off + 2] = 23;
                pixels[off + 3] = 255;
            }
        }
    };

    // 1. Parse `<path d="M<x> <y>h<w>v<h>h-<w>z..."/>` emitted by `winova-drop`.
    let mut ppos = 0;
    while let Some(pi) = svg[ppos..].find("<path ") {
        let start = ppos + pi;
        let Some(end_rel) = svg[start..].find('>') else {
            break;
        };
        let tag = &svg[start..start + end_rel];
        ppos = start + end_rel + 1;
        if let Some(d_start) = tag.find("d=\"") {
            let rest = &tag[d_start + 3..];
            if let Some(d_end) = rest.find('"') {
                let d = &rest[..d_end];
                for seg in d.split('M').skip(1) {
                    if let Some((x, y, rw, rh)) = parse_qr_path_segment(seg) {
                        fill_rect(x, y, rw, rh);
                    }
                }
            }
        }
    }

    // 2. Also support `<rect x=.. y=.. width=.. height=../>` SVG encoders.
    let mut pos = 0;
    while let Some(ri) = svg[pos..].find("<rect ") {
        let start = pos + ri;
        let Some(end_rel) = svg[start..].find('>') else {
            break;
        };
        let tag = &svg[start..start + end_rel];
        pos = start + end_rel + 1;
        // Skip white background rect
        if tag.contains("#fff") || tag.contains("#FFF") || tag.contains("white") {
            continue;
        }
        let x = attr_f32(tag, "x=").unwrap_or(0.0);
        let y = attr_f32(tag, "y=").unwrap_or(0.0);
        let rw = attr_f32(tag, "width=").unwrap_or(1.0);
        let rh = attr_f32(tag, "height=").unwrap_or(1.0);
        fill_rect(x, y, rw, rh);
    }

    Some(IconImage {
        width: size_px,
        height: size_px,
        bgra: pixels,
    })
}

/// Parses one run from `M<x> <y>h<w>v<h>...z` (after the leading `'M'`).
fn parse_qr_path_segment(seg: &str) -> Option<(f32, f32, f32, f32)> {
    let h_idx = seg.find('h')?;
    let coords = seg[..h_idx].trim();
    let mut parts = coords.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty());
    let x: f32 = parts.next()?.parse().ok()?;
    let y: f32 = parts.next()?.parse().ok()?;
    let after_h = &seg[h_idx + 1..];
    let v_idx = after_h.find('v')?;
    let rw: f32 = after_h[..v_idx].trim().parse().ok()?;
    let after_v = &after_h[v_idx + 1..];
    let end_v = after_v
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
        .unwrap_or(after_v.len());
    let rh: f32 = after_v[..end_v].trim().parse().ok()?;
    if rw > 0.0 && rh > 0.0 {
        Some((x, y, rw, rh))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_path_and_rect_qr_svgs_with_dark_modules() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 37 37"><rect width="100%" height="100%" fill="#FFFFFF"/><path d="M4 4h7v1h-7zM14 4h1v1h-1z" fill="#111"/></svg>"##;
        let img = rasterize_qr_svg(svg, 185).expect("valid qr svg");
        let dark_pixels = img
            .bgra
            .chunks_exact(4)
            .filter(|px| px[0] < 40 && px[1] < 40 && px[2] < 40)
            .count();
        assert!(dark_pixels > 100, "expected dark QR pixels, got {dark_pixels}");
    }
}

fn attr_f32(tag: &str, key: &str) -> Option<f32> {
    let idx = tag.find(key)?;
    let rest = &tag[idx + key.len()..];
    let q = rest.chars().next()?;
    if q != '"' && q != '\'' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(q)?;
    inner[..end].parse::<f32>().ok()
}

fn place(
    c: &Compositor,
    layers: &VisualCollection,
    label: &LabelBrush,
    x: f32,
    y: f32,
    opacity: f32,
) -> Result<()> {
    let v = c.CreateSpriteVisual()?;
    v.SetSize(Vector2::new(label.width, label.height))?;
    v.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    v.SetBrush(&label.brush)?;
    if opacity < 1.0 {
        v.SetOpacity(opacity)?;
    }
    layers.InsertAtTop(&v)?;
    Ok(())
}

#[expect(clippy::too_many_arguments)]
fn add_rounded(
    c: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<()> {
    let geom = c.CreateRoundedRectangleGeometry()?;
    let inset = if stroke.is_some() { 0.5 } else { 0.0 };
    geom.SetOffset(Vector2::new(inset, inset))?;
    geom.SetSize(Vector2::new((w - inset * 2.0).max(1.0), (h - inset * 2.0).max(1.0)))?;
    geom.SetCornerRadius(Vector2::new(radius.min(w / 2.0), radius.min(h / 2.0)))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geom)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(s) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(s)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual: ShapeVisual = c.CreateShapeVisual()?;
    visual.SetSize(Vector2::new(w, h))?;
    visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    visual.Shapes()?.Append(&shape)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}
