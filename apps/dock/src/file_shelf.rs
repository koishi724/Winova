//! Right-Edge File Dock (`WinovaFileShelf`) — HarmonyOS Super Hub / Yoink
//! style temporary drag-and-drop staging shelf.
//!
//! Behaviour:
//! - Completely invisible (`0 px` visual footprint) when empty; only a `2 px`
//!   transparent OLE drop-target strip rests at the right screen edge.
//! - Appears smoothly from the right edge the moment a file/text drag enters
//!   the right edge (or glows a slim `6 px` guide handle while dragging inside
//!   Winova Desktop / Fileman).
//! - After dropping items, auto-tucks after 1.6 s into a slim right-edge pill
//!   handle showing the staged count (`3`); hovering expands it back out.
//! - Supports dragging items back out into any app, one-click 「扫码传手机」
//!   via `winova-drop`'s `/api/local/share-batch` multi-file QR checklist, and
//!   instant vanish when cleared.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicIsize, AtomicU16, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_shell::{
    shelf_ole::{
        ShelfDropGuard, ShelfDropHandler, ShelfDropPayload, register_drop_target, start_drag_files,
        start_drag_text,
    },
    system::primary_monitor,
};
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
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                HWND_TOPMOST, IDC_ARROW, IDC_HAND, KillTimer, LoadCursorW, PostMessageW,
                RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursor, SetTimer,
                SetWindowPos, ShowWindow, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    type_scale::{CAPTION, LABEL, MICRO},
    window_frame,
};

const WM_SHELF_SYNC: u32 = WM_APP + 240;
const TUCK_TIMER: usize = 1;
const HOVER_TIMER: usize = 2;

const TRIGGER_W: f32 = 2.0;
const CUE_W: f32 = 8.0;
const HANDLE_W: f32 = 28.0;
const HANDLE_H: f32 = 96.0;
const SHELF_W: f32 = 276.0;
const SHELF_MAX_H: f32 = 420.0;
const SHELF_MIN_H: f32 = 176.0;
const ROW_H: f32 = 44.0;
const MAX_VISIBLE_ROWS: usize = 6;
const MAX_ITEMS: usize = 50;
const TUCK_DELAY_MS: u32 = 1600;

const BG: Color = Color { A: 248, R: 18, G: 20, B: 25 };
const RIM: Color = Color { A: 40, R: 255, G: 255, B: 255 };
const CARD_BG: Color = Color { A: 24, R: 255, G: 255, B: 255 };
const ACCENT: Color = Color { A: 255, R: 56, G: 189, B: 248 };
const EMERALD: Color = Color { A: 255, R: 48, G: 209, B: 88 };

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedItem {
    File { path: PathBuf, name: String, size: u64 },
    Text { preview: String, full: String },
}

impl StagedItem {
    pub fn from_path(path: PathBuf) -> Option<Self> {
        let meta = std::fs::metadata(&path).ok()?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let size = if meta.is_file() { meta.len() } else { 0 };
        Some(Self::File { path, name, size })
    }

    pub fn from_text(raw: String) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let preview: String = trimmed
            .replace(['\r', '\n'], " ")
            .chars()
            .take(48)
            .collect();
        Some(Self::Text {
            preview,
            full: trimmed.to_owned(),
        })
    }

    fn label(&self) -> &str {
        match self {
            Self::File { name, .. } => name,
            Self::Text { preview, .. } => preview,
        }
    }

    fn subtitle(&self) -> String {
        match self {
            Self::File { path, size, .. } => {
                if path.is_dir() {
                    "文件夹".to_owned()
                } else {
                    format_size(*size)
                }
            }
            Self::Text { full, .. } => format!("文本片段 · {} 字", full.chars().count()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelfMode {
    /// No items and not dragging: invisible `2 px` right-edge OLE drop strip.
    HiddenStrip,
    /// Desktop/Fileman drag started while empty: subtle glowing `8 px` right-edge cue.
    DragCue,
    /// Items staged, tucked cleanly into a slim right-edge pill with count badge.
    TuckedHandle,
    /// Expanded interactive staging shelf.
    Expanded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitAction {
    Expand,
    ClearAll,
    ShareToPhone,
    Tuck,
    RemoveItem(usize),
    ActivateItem(usize),
}

struct HitZone {
    bounds: (f32, f32, f32, f32),
    action: HitAction,
}

impl HitZone {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.bounds.0 && x < self.bounds.2 && y >= self.bounds.1 && y < self.bounds.3
    }
}

static SHELF_HWND: AtomicIsize = AtomicIsize::new(0);
static DROP_PORT: AtomicU16 = AtomicU16::new(53317);
static DROP_ENABLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SHELF: RefCell<Option<FileShelf>> = const { RefCell::new(None) };
    static GFX_REF: RefCell<Option<Gfx>> = const { RefCell::new(None) };
}

struct ShelfOleBridge;

impl ShelfDropHandler for ShelfOleBridge {
    fn on_drag_enter(&self, _screen_x: i32, _screen_y: i32) {
        on_ole_drag_enter();
    }

    fn on_drag_leave(&self) {
        on_ole_drag_leave();
    }

    fn on_drop(&self, payload: ShelfDropPayload) {
        match payload {
            ShelfDropPayload::Files(paths) => push_files(paths),
            ShelfDropPayload::Text(text) => push_text(text),
            ShelfDropPayload::ImagePng(_) => {}
        }
    }
}

struct FileShelf {
    hwnd: HWND,
    drop_guard: Option<ShelfDropGuard>,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    mode: ShelfMode,
    dragging_over: bool,
    press_item: Option<(usize, f32, f32)>,
    items: Vec<StagedItem>,
    hits: Vec<HitZone>,
    _labels: Vec<LabelBrush>,
    scale: f32,
    screen: RECT,
    last_activity: Instant,
}

/// Initializes the Right-Edge File Dock (invisible until dragged to or staged).
pub fn start(gfx: &Gfx, phone_sync: bool, phone_port: u16) -> Result<()> {
    stop();
    DROP_ENABLED.store(phone_sync, Ordering::Release);
    DROP_PORT.store(phone_port, Ordering::Release);
    GFX_REF.with(|cell| *cell.borrow_mut() = Some(gfx.clone()));
    let shelf = FileShelf::new(gfx)?;
    SHELF_HWND.store(shelf.hwnd.0 as isize, Ordering::Release);
    SHELF.with(|cell| *cell.borrow_mut() = Some(shelf));
    Ok(())
}

pub fn stop() {
    SHELF_HWND.store(0, Ordering::Release);
    let dropped = SHELF.with(|cell| cell.borrow_mut().take());
    drop(dropped);
    GFX_REF.with(|cell| *cell.borrow_mut() = None);
}

pub fn sync_phone_config(enabled: bool, port: u16) {
    DROP_ENABLED.store(enabled, Ordering::Release);
    DROP_PORT.store(port, Ordering::Release);
}

/// Returns the File Dock's live `HWND` so OLE `IDropTarget` can bind to it.
#[must_use]
pub fn window_hwnd() -> HWND {
    HWND(SHELF_HWND.load(Ordering::Acquire) as *mut _)
}

/// Called when a drag enters the right-edge trigger strip (from any app!).
pub fn on_ole_drag_enter() {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = true;
            s.mode = ShelfMode::Expanded;
            s.last_activity = Instant::now();
            post_sync();
        }
    });
}

/// Called when an OLE drag leaves without dropping.
pub fn on_ole_drag_leave() {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            s.mode = if s.items.is_empty() {
                ShelfMode::HiddenStrip
            } else {
                ShelfMode::TuckedHandle
            };
            post_sync();
        }
    });
}

/// Called by Desktop / Fileman when the user starts dragging a file locally,
/// lighting up a subtle edge guide cue when empty.
pub fn notify_local_drag(active: bool) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            if active && s.items.is_empty() && !s.dragging_over {
                s.mode = ShelfMode::DragCue;
                post_sync();
            } else if !active && s.mode == ShelfMode::DragCue {
                s.mode = ShelfMode::HiddenStrip;
                post_sync();
            }
        }
    });
}

/// Stages one or more file paths onto the Right-Edge File Dock.
pub fn push_files(paths: Vec<PathBuf>) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            for p in paths {
                if s.items.len() >= MAX_ITEMS {
                    break;
                }
                let dup = s.items.iter().any(|existing| match existing {
                    StagedItem::File { path, .. } => path.eq_ignore_ascii_case(&p),
                    _ => false,
                });
                if !dup
                    && let Some(item) = StagedItem::from_path(p)
                {
                    s.items.push(item);
                }
            }
            if !s.items.is_empty() {
                s.mode = ShelfMode::Expanded;
                s.last_activity = Instant::now();
                s.arm_tuck_timer();
            }
            post_sync();
        }
    });
}

/// Stages a dragged text snippet onto the Right-Edge File Dock.
pub fn push_text(raw: String) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            if s.items.len() < MAX_ITEMS
                && let Some(item) = StagedItem::from_text(raw)
            {
                s.items.push(item);
                s.mode = ShelfMode::Expanded;
                s.last_activity = Instant::now();
                s.arm_tuck_timer();
                post_sync();
            }
        }
    });
}

fn post_sync() {
    let raw = SHELF_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_SHELF_SYNC, WPARAM(0), LPARAM(0));
        }
    }
}

impl FileShelf {
    fn new(gfx: &Gfx) -> Result<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaFileShelf");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(shelf_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova File Dock"),
                WS_POPUP,
                0,
                0,
                2,
                2,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            window_frame::card(hwnd, true);
            hwnd
        };

        let c = gfx.compositor.clone();
        let interop: ICompositorDesktopInterop = c.cast()?;
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, true)? };
        let root = c.CreateContainerVisual()?;
        target.SetRoot(&root)?;

        let (screen, scale) = primary_monitor()
            .map(|m| (m.screen, m.scale.max(1.0)))
            .unwrap_or((
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0),
            ));

        let drop_guard = match register_drop_target(hwnd, Arc::new(ShelfOleBridge)) {
            Ok(g) => Some(g),
            Err(err) => {
                eprintln!("winova: file shelf OLE drop target: {err:#}");
                None
            }
        };

        let mut shelf = Self {
            hwnd,
            drop_guard,
            _target: target,
            compositor: c,
            root,
            mode: ShelfMode::HiddenStrip,
            dragging_over: false,
            press_item: None,
            items: Vec::new(),
            hits: Vec::new(),
            _labels: Vec::new(),
            scale,
            screen,
            last_activity: Instant::now(),
        };
        shelf.render(gfx)?;
        Ok(shelf)
    }

    fn px(&self, v: f32) -> f32 {
        (v * self.scale).round()
    }

    fn arm_tuck_timer(&self) {
        unsafe {
            SetTimer(Some(self.hwnd), TUCK_TIMER, TUCK_DELAY_MS, None);
        }
    }

    fn disarm_tuck_timer(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TUCK_TIMER);
        }
    }

    fn render(&mut self, gfx: &Gfx) -> Result<()> {
        self.root.Children()?.RemoveAll()?;
        self.hits.clear();
        self._labels.clear();

        if let Some(m) = primary_monitor() {
            self.screen = m.screen;
            self.scale = m.scale.max(1.0);
        }

        let (w_log, h_log, right_margin) = match self.mode {
            ShelfMode::HiddenStrip => (TRIGGER_W, 240.0, 0.0),
            ShelfMode::DragCue => (CUE_W, 132.0, 4.0),
            ShelfMode::TuckedHandle => (HANDLE_W, HANDLE_H, 0.0),
            ShelfMode::Expanded => {
                let rows = self.items.len().clamp(1, MAX_VISIBLE_ROWS) as f32;
                let h = (118.0 + rows * ROW_H).clamp(SHELF_MIN_H, SHELF_MAX_H);
                (SHELF_W, h, 10.0)
            }
        };

        let w = self.px(w_log).max(2.0);
        let h = self.px(h_log).max(2.0);
        let margin = self.px(right_margin);
        let x = self.screen.right - w as i32 - margin as i32;
        let cy = (self.screen.top + self.screen.bottom) / 2;
        let y = cy - (h as i32) / 2;

        self.root.SetSize(Vector2::new(w, h))?;
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }

        let c = self.compositor.clone();
        let layers = self.root.Children()?;

        match self.mode {
            ShelfMode::HiddenStrip => {
                // Fully transparent 2px edge receiver — zero visual footprint.
            }
            ShelfMode::DragCue => {
                add_rounded(
                    &c,
                    &layers,
                    0.0,
                    0.0,
                    w,
                    h,
                    w / 2.0,
                    Color { A: 190, R: 56, G: 189, B: 248 },
                    Some(Color { A: 210, R: 255, G: 255, B: 255 }),
                )?;
            }
            ShelfMode::TuckedHandle => {
                let r = self.px(12.0);
                add_rounded(&c, &layers, 0.0, 0.0, w + r, h, r, BG, Some(RIM))?;
                let count_str = self.items.len().to_string();
                let badge = self.px(20.0);
                let bx = ((w - badge) / 2.0).round();
                let by = ((h - badge) / 2.0).round();
                add_rounded(&c, &layers, bx, by, badge, badge, badge / 2.0, ACCENT, None)?;
                let lbl = gfx.ui_text_brush(&count_str, self.scale, 11.0, Weight::Bold, Ink::Dark, None)?;
                place_label(&c, &layers, &lbl, bx + (badge - lbl.width) / 2.0, by + (badge - lbl.height) / 2.0, 1.0)?;
                self._labels.push(lbl);
                self.hits.push(HitZone {
                    bounds: (0.0, 0.0, w, h),
                    action: HitAction::Expand,
                });
                unsafe {
                    SetTimer(Some(self.hwnd), HOVER_TIMER, 90, None);
                }
            }
            ShelfMode::Expanded => {
                let r = self.px(18.0);
                let rim = if self.dragging_over {
                    Color { A: 190, R: 56, G: 189, B: 248 }
                } else {
                    RIM
                };
                add_rounded(&c, &layers, 0.0, 0.0, w, h, r, BG, Some(rim))?;

                let pad = self.px(14.0);
                let title_text = if self.items.is_empty() {
                    "松手暂存到文件坞".to_owned()
                } else {
                    format!("文件坞 · {}", self.items.len())
                };
                let title = gfx.ui_text_brush(&title_text, self.scale, LABEL, Weight::Semibold, Ink::Light, None)?;
                place_label(&c, &layers, &title, pad, pad, 0.96)?;
                self._labels.push(title);

                if !self.items.is_empty() {
                    let clr_w = self.px(44.0);
                    let clr_h = self.px(22.0);
                    let clr_x = w - pad - clr_w;
                    let clr_y = pad - self.px(2.0);
                    add_rounded(&c, &layers, clr_x, clr_y, clr_w, clr_h, clr_h / 2.0, CARD_BG, None)?;
                    let cl = gfx.ui_text_brush("清空", self.scale, MICRO, Weight::Medium, Ink::Light, None)?;
                    place_label(&c, &layers, &cl, clr_x + (clr_w - cl.width) / 2.0, clr_y + (clr_h - cl.height) / 2.0, 0.85)?;
                    self._labels.push(cl);
                    self.hits.push(HitZone {
                        bounds: (clr_x, clr_y, clr_x + clr_w, clr_y + clr_h),
                        action: HitAction::ClearAll,
                    });
                }

                let list_top = self.px(44.0);
                if self.items.is_empty() {
                    let empty_h = h - list_top - self.px(20.0);
                    add_rounded(
                        &c,
                        &layers,
                        pad,
                        list_top,
                        w - pad * 2.0,
                        empty_h,
                        self.px(12.0),
                        Color { A: 14, R: 255, G: 255, B: 255 },
                        Some(Color { A: 70, R: 56, G: 189, B: 248 }),
                    )?;
                    let hint = gfx.ui_text_brush("拖入文件、图片或文本", self.scale, CAPTION, Weight::Medium, Ink::Light, None)?;
                    place_label(
                        &c,
                        &layers,
                        &hint,
                        (w - hint.width) / 2.0,
                        list_top + (empty_h - hint.height) / 2.0,
                        0.72,
                    )?;
                    self._labels.push(hint);
                } else {
                    let row_h = self.px(ROW_H);
                    let card_w = w - pad * 2.0;
                    for (idx, item) in self.items.iter().take(MAX_VISIBLE_ROWS).enumerate() {
                        let ry = list_top + idx as f32 * row_h;
                        add_rounded(&c, &layers, pad, ry, card_w, row_h - self.px(5.0), self.px(10.0), CARD_BG, None)?;

                        let name_w = (card_w - self.px(38.0)).max(self.px(60.0));
                        let name = gfx.text_brush_fitted(item.label(), self.scale, CAPTION, true, Ink::Light, name_w)?;
                        place_label(&c, &layers, &name, pad + self.px(10.0), ry + self.px(5.0), 0.96)?;
                        self._labels.push(name);

                        let sub = gfx.text_brush_fitted(&item.subtitle(), self.scale, MICRO, false, Ink::Light, name_w)?;
                        place_label(&c, &layers, &sub, pad + self.px(10.0), ry + self.px(22.0), 0.58)?;
                        self._labels.push(sub);

                        let rm_s = self.px(20.0);
                        let rm_x = pad + card_w - rm_s - self.px(6.0);
                        let rm_y = ry + ((row_h - self.px(5.0) - rm_s) / 2.0).round();
                        let x_lbl = gfx.ui_text_brush("×", self.scale, 13.0, Weight::Medium, Ink::Light, None)?;
                        place_label(&c, &layers, &x_lbl, rm_x + (rm_s - x_lbl.width) / 2.0, rm_y + (rm_s - x_lbl.height) / 2.0, 0.55)?;
                        self._labels.push(x_lbl);

                        self.hits.push(HitZone {
                            bounds: (rm_x, rm_y, rm_x + rm_s, rm_y + rm_s),
                            action: HitAction::RemoveItem(idx),
                        });
                        self.hits.push(HitZone {
                            bounds: (pad, ry, rm_x, ry + row_h - self.px(5.0)),
                            action: HitAction::ActivateItem(idx),
                        });
                    }

                    // Bottom action bar: One-click QR Share to Phone + Tuck
                    let btn_h = self.px(30.0);
                    let btn_y = h - pad - btn_h;
                    let has_files = self.items.iter().any(|it| matches!(it, StagedItem::File { .. }));
                    let tuck_w = self.px(54.0);
                    let tuck_x = w - pad - tuck_w;
                    add_rounded(&c, &layers, tuck_x, btn_y, tuck_w, btn_h, btn_h / 2.0, CARD_BG, None)?;
                    let tl = gfx.ui_text_brush("收起", self.scale, CAPTION, Weight::Medium, Ink::Light, None)?;
                    place_label(&c, &layers, &tl, tuck_x + (tuck_w - tl.width) / 2.0, btn_y + (btn_h - tl.height) / 2.0, 0.88)?;
                    self._labels.push(tl);
                    self.hits.push(HitZone {
                        bounds: (tuck_x, btn_y, tuck_x + tuck_w, btn_y + btn_h),
                        action: HitAction::Tuck,
                    });

                    if has_files {
                        let share_w = (tuck_x - pad - self.px(8.0)).max(self.px(96.0));
                        let bg = if DROP_ENABLED.load(Ordering::Acquire) {
                            EMERALD
                        } else {
                            Color { A: 48, R: 255, G: 255, B: 255 }
                        };
                        let ink = if DROP_ENABLED.load(Ordering::Acquire) {
                            Ink::Dark
                        } else {
                            Ink::Light
                        };
                        add_rounded(&c, &layers, pad, btn_y, share_w, btn_h, btn_h / 2.0, bg, None)?;
                        let sl = gfx.ui_text_brush("扫码传手机", self.scale, CAPTION, Weight::Semibold, ink, None)?;
                        place_label(&c, &layers, &sl, pad + (share_w - sl.width) / 2.0, btn_y + (btn_h - sl.height) / 2.0, 0.98)?;
                        self._labels.push(sl);
                        self.hits.push(HitZone {
                            bounds: (pad, btn_y, pad + share_w, btn_y + btn_h),
                            action: HitAction::ShareToPhone,
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

impl Drop for FileShelf {
    fn drop(&mut self) {
        // Revoke OLE drop target before destroying the window.
        self.drop_guard = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TUCK_TIMER);
            let _ = KillTimer(Some(self.hwnd), HOVER_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn shelf_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SHELF_SYNC => {
            GFX_REF.with(|g_cell| {
                if let Ok(g_ref) = g_cell.try_borrow()
                    && let Some(gfx) = g_ref.as_ref()
                {
                    SHELF.with(|s_cell| {
                        if let Ok(mut s_ref) = s_cell.try_borrow_mut()
                            && let Some(shelf) = s_ref.as_mut()
                        {
                            let _ = shelf.render(gfx);
                        }
                    });
                }
            });
        }
        WM_TIMER if w.0 == TUCK_TIMER => {
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            let inside = unsafe { GetCursorPos(&raw mut pt) }.is_ok()
                && unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok()
                && pt.x >= rect.left
                && pt.x < rect.right
                && pt.y >= rect.top
                && pt.y < rect.bottom;
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    if s.dragging_over || inside {
                        return;
                    }
                    s.disarm_tuck_timer();
                    if s.mode == ShelfMode::Expanded && !s.items.is_empty() {
                        s.mode = ShelfMode::TuckedHandle;
                        post_sync();
                    }
                }
            });
        }
        WM_TIMER if w.0 == HOVER_TIMER => {
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            let inside = unsafe { GetCursorPos(&raw mut pt) }.is_ok()
                && unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok()
                && pt.x >= rect.left
                && pt.x < rect.right
                && pt.y >= rect.top
                && pt.y < rect.bottom;
            if inside {
                SHELF.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(s) = g.as_mut()
                        && s.mode == ShelfMode::TuckedHandle
                    {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), HOVER_TIMER);
                        }
                        s.mode = ShelfMode::Expanded;
                        s.arm_tuck_timer();
                        post_sync();
                    }
                });
            }
        }
        WM_LBUTTONDOWN => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.press_item = s.hits.iter().find(|h| h.contains(x, y)).and_then(|h| match h.action {
                        HitAction::ActivateItem(idx) => Some((idx, x, y)),
                        _ => None,
                    });
                }
            });
        }
        WM_MOUSEMOVE => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            let drag_item: Option<StagedItem> = SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    if let Some((idx, px, py)) = s.press_item {
                        if (x - px).hypot(y - py) >= 6.0 {
                            s.press_item = None;
                            return s.items.get(idx).cloned();
                        }
                    }
                    if s.mode == ShelfMode::TuckedHandle {
                        s.mode = ShelfMode::Expanded;
                        s.arm_tuck_timer();
                        post_sync();
                    } else if s.mode == ShelfMode::Expanded && !s.items.is_empty() {
                        s.last_activity = Instant::now();
                        s.arm_tuck_timer();
                    }
                }
                None
            });
            if let Some(item) = drag_item {
                match item {
                    StagedItem::File { path, .. } => {
                        let _ = start_drag_files(&[path]);
                    }
                    StagedItem::Text { full, .. } => {
                        let _ = start_drag_text(&full);
                    }
                }
            }
        }
        WM_LBUTTONUP => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            let action = SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.press_item = None;
                    return s
                        .hits
                        .iter()
                        .find(|h| h.contains(x, y))
                        .map(|h| h.action);
                }
                None
            });
            if let Some(act) = action {
                handle_shelf_action(act);
            }
        }
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            if unsafe { GetCursorPos(&raw mut pt) }.is_ok()
                && unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok()
            {
                let lx = (pt.x - rect.left) as f32;
                let ly = (pt.y - rect.top) as f32;
                let over = SHELF.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|g| g.as_ref().map(|s| s.hits.iter().any(|h| h.contains(lx, ly))))
                        .unwrap_or(false)
                });
                if over && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) } {
                    unsafe { SetCursor(Some(hand)) };
                    return LRESULT(1);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

fn handle_shelf_action(act: HitAction) {
    match act {
        HitAction::Expand => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.mode = ShelfMode::Expanded;
                    s.arm_tuck_timer();
                    post_sync();
                }
            });
        }
        HitAction::Tuck => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.disarm_tuck_timer();
                    s.mode = if s.items.is_empty() {
                        ShelfMode::HiddenStrip
                    } else {
                        ShelfMode::TuckedHandle
                    };
                    post_sync();
                }
            });
        }
        HitAction::ClearAll => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.items.clear();
                    s.disarm_tuck_timer();
                    s.mode = ShelfMode::HiddenStrip;
                    post_sync();
                }
            });
        }
        HitAction::RemoveItem(idx) => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    if idx < s.items.len() {
                        s.items.remove(idx);
                    }
                    if s.items.is_empty() {
                        s.disarm_tuck_timer();
                        s.mode = ShelfMode::HiddenStrip;
                    }
                    post_sync();
                }
            });
        }
        HitAction::ActivateItem(idx) => {
            let item = SHELF.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(|s| s.items.get(idx).cloned()))
            });
            match item {
                Some(StagedItem::File { path, .. }) => {
                    let _ = crate::shell_work::dispatch(crate::shell_work::Action::Open {
                        id: path.to_string_lossy().into_owned(),
                    });
                }
                Some(StagedItem::Text { full, .. }) => {
                    let _ = winova_island_ipc::copy_text_to_clipboard(&full, false);
                    crate::island::push_toast(
                        winova_island_ipc::ToastKind::Clipboard,
                        "已复制暂存文本",
                        "",
                        1800,
                    );
                }
                None => {}
            }
        }
        HitAction::ShareToPhone => {
            if !DROP_ENABLED.load(Ordering::Acquire) {
                crate::island::push_toast(
                    winova_island_ipc::ToastKind::Drop,
                    "请先开启手机互联",
                    "在设置 → 手机互联 中启用局域网闪传",
                    3000,
                );
                return;
            }
            let files: Vec<String> = SHELF.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| {
                        g.as_ref().map(|s| {
                            s.items
                                .iter()
                                .filter_map(|it| match it {
                                    StagedItem::File { path, .. } if path.is_file() => {
                                        Some(path.to_string_lossy().into_owned())
                                    }
                                    _ => None,
                                })
                                .collect()
                        })
                    })
                    .unwrap_or_default()
            });
            if files.is_empty() {
                return;
            }
            let port = DROP_PORT.load(Ordering::Acquire);
            std::thread::spawn(move || {
                let _ = post_batch_to_drop(port, &files);
            });
        }
    }
}

fn post_batch_to_drop(port: u16, files: &[String]) -> Result<()> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1200))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let body = serde_json::json!({
        "title": "文件坞暂存清单",
        "files": files,
    })
    .to_string();
    let req = format!(
        "POST /api/local/share-batch HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    Ok(())
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

trait PathExt {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool;
}

impl PathExt for Path {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool {
        self.to_string_lossy()
            .eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

#[expect(clippy::too_many_arguments)]
fn add_rounded(
    c: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<ShapeVisual> {
    let geom = c.CreateRoundedRectangleGeometry()?;
    geom.SetSize(Vector2::new((w - 1.0).max(1.0), (h - 1.0).max(1.0)))?;
    geom.SetOffset(Vector2::new(0.5, 0.5))?;
    geom.SetCornerRadius(Vector2::new(r, r))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geom)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(sc) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(sc)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.SetSize(Vector2::new(w, h))?;
    visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    visual.Shapes()?.Append(&shape)?;
    layers.InsertAtTop(&visual)?;
    Ok(visual)
}

fn place_label(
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
