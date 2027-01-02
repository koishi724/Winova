//! Right-Edge File Dock (`WinovaFileShelf`) — pure opaque white card inspired
//! by macOS Yoink / HarmonyOS Super Hub and MIT-licensed `Regncreative/Wedge`.
//!
//! Interaction lifecycle:
//! 1. **Hidden when empty** (`HiddenStrip`): invisible `2 px` right-edge OLE
//!    drop strip, zero visual footprint.
//! 2. **Pops out automatically the instant you pick up a file anywhere in
//!    Windows** (via `SysDragImage` WinEvent watch + local Desktop drag signal),
//!    showing a clean opaque white card with a centered file-drop icon and
//!    「拖往此处」. If released without dropping while empty, it glides away.
//! 3. **Stays open after drop**, smoothly morphing from 「拖往此处」 into a
//!    crisp white file list card. Dragging any item out invokes native OLE
//!    `DoDragDrop` into any target app.
//! 4. **Stacks beyond 3 files**: when > 3 files are staged, the top 3 stay
//!    visible while excess files fold into layered paper cards underneath
//!    (「还有 N 个文件 · 点击展开」); clicking expands the complete list.
//! 5. **Click anywhere outside to tuck**: clicking blank space outside the card
//!    tucks it cleanly to the right screen edge, leaving a slim opaque white
//!    pull-tab handle; clicking that handle pops the card right back out.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicIsize, AtomicU16, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_canvas::{Align, Canvas, Color, D2d, Device, Paint, Quality, Radius, Rect, TextStyle, Weight};
use muelle_shell::{
    icons::{IconImage, load_thumbnail},
    shelf_ole::{
        ShelfDropGuard, ShelfDropHandler, ShelfDropPayload, register_drop_target,
        start_drag_files, start_drag_text, start_global_drag_watch,
    },
    system::primary_monitor,
};
use windows::{
    Foundation::TimeSpan,
    UI::Composition::{Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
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

use crate::{gfx::Gfx, window_frame};

const WM_SHELF_SYNC: u32 = WM_APP + 240;
const WM_GLOBAL_DRAG: u32 = WM_APP + 241;
const OUTSIDE_TIMER: usize = 1;
const OUTSIDE_POLL_MS: u32 = 55;
const OUTSIDE_GRACE_MS: u128 = 380;

const TRIGGER_W: f32 = 2.0;
const HANDLE_W: f32 = 22.0;
const HANDLE_H: f32 = 86.0;
const EMPTY_CARD_W: f32 = 216.0;
const EMPTY_CARD_H: f32 = 192.0;
const LIST_CARD_W: f32 = 272.0;
const ROW_H: f32 = 54.0;
const ROW_GAP: f32 = 7.0;
const STACK_COLLAPSE_LIMIT: usize = 3;
const MAX_EXPANDED_VISIBLE: usize = 8;
const MAX_ITEMS: usize = 50;
const SHADOW_PAD: f32 = 14.0;
/// 200 ms slide-out duration (in 100-ns WinRT TimeSpan ticks).
const SLIDE_TICKS: i64 = 2_000_000;

static THUMB_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Arc<IconImage>>>>> = OnceLock::new();

fn thumb_cache() -> &'static Mutex<HashMap<PathBuf, Option<Arc<IconImage>>>> {
    THUMB_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_thumbnail(path: &Path) -> Option<Arc<IconImage>> {
    thumb_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(path).cloned().flatten())
}

/// Loads a real file/video/image/album-art thumbnail off-thread via Windows
/// `IShellItemImageFactory` and notifies the File Dock to repaint once ready.
fn request_thumbnail(path: PathBuf) {
    {
        let Ok(mut map) = thumb_cache().lock() else {
            return;
        };
        if map.contains_key(&path) {
            return;
        }
        // Insert sentinel so repeated calls don't spawn duplicate loaders.
        map.insert(path.clone(), None);
    }
    std::thread::Builder::new()
        .name("winova-shelf-thumb".into())
        .spawn(move || {
            let com_inited =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let loaded = load_thumbnail(&path.to_string_lossy(), 72)
                .ok()
                .map(Arc::new);
            if com_inited {
                unsafe { CoUninitialize() };
            }
            if let Ok(mut map) = thumb_cache().lock() {
                map.insert(path, loaded.clone());
            }
            if loaded.is_some() {
                post_sync();
            }
        })
        .ok();
}

#[inline]
const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

#[inline]
const fn rad(r: f32) -> Radius {
    Radius::circular(r)
}

fn style(size: f32, weight: Weight) -> TextStyle {
    TextStyle::new(crate::gfx::shell_face(), size)
        .weight(weight)
        .tracking(size * 0.004)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedItem {
    File { path: PathBuf, name: String, size: u64, is_dir: bool },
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
        let is_dir = meta.is_dir();
        let size = if meta.is_file() { meta.len() } else { 0 };
        Some(Self::File {
            path,
            name,
            size,
            is_dir,
        })
    }

    pub fn from_text(raw: String) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let preview: String = trimmed
            .replace(['\r', '\n'], " ")
            .chars()
            .take(44)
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
            Self::File { is_dir, size, .. } => {
                if *is_dir {
                    "文件夹".to_owned()
                } else {
                    format_size(*size)
                }
            }
            Self::Text { full, .. } => format!("文本 · {} 字", full.chars().count()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShelfMode {
    /// Empty and idle: invisible `2 px` right-edge drop receiver.
    HiddenStrip,
    /// Tucked cleanly to the right edge with a slim opaque white pull-tab handle.
    TuckedHandle,
    /// Open opaque white card (either 「拖往此处」 empty target or file list).
    Expanded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitAction {
    Expand,
    ClearAll,
    ShareToPhone,
    ToggleStack,
    RemoveItem(usize),
    ActivateItem(usize),
}

struct HitZone {
    /// Logical coordinates inside the window surface.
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
    sprite: SpriteVisual,
    canvas: Canvas,
    device: Device,
    mode: ShelfMode,
    /// Last rendered mode so we can trigger a crisp slide-in/out DComp
    /// animation whenever the card grows out of or tucks into the right edge.
    last_rendered_mode: ShelfMode,
    /// True while a system-wide or local file drag is in progress.
    global_drag_active: bool,
    /// True while the pointer is hovering directly over our card with an OLE drag.
    dragging_over: bool,
    /// True when > 3 items are unfolded to show the full list.
    expanded_all: bool,
    /// Mouse-down tracking for outbound `DoDragDrop`.
    press_item: Option<(usize, f32, f32)>,
    /// Previous mouse button state for rising-edge outside-click detection.
    prev_mouse_down: bool,
    opened_at: Instant,
    items: Vec<StagedItem>,
    hits: Vec<HitZone>,
    scale: f32,
    screen: RECT,
}

/// Initializes the Right-Edge File Dock and starts the system-wide drag watcher.
pub fn start(gfx: &Gfx, phone_sync: bool, phone_port: u16) -> Result<()> {
    stop();
    DROP_ENABLED.store(phone_sync, Ordering::Release);
    DROP_PORT.store(phone_port, Ordering::Release);
    let shelf = FileShelf::new(gfx)?;
    SHELF_HWND.store(shelf.hwnd.0 as isize, Ordering::Release);
    SHELF.with(|cell| *cell.borrow_mut() = Some(shelf));

    // Start MIT Wedge-style `SysDragImage` watcher so picking up a file anywhere
    // in Windows immediately pops the white File Dock card out.
    start_global_drag_watch(|active| {
        let raw = SHELF_HWND.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_GLOBAL_DRAG,
                    WPARAM(usize::from(active)),
                    LPARAM(0),
                );
            }
        }
    });
    Ok(())
}

pub fn stop() {
    SHELF_HWND.store(0, Ordering::Release);
    let dropped = SHELF.with(|cell| cell.borrow_mut().take());
    drop(dropped);
}

pub fn sync_phone_config(enabled: bool, port: u16) {
    DROP_ENABLED.store(enabled, Ordering::Release);
    DROP_PORT.store(port, Ordering::Release);
}

#[must_use]
pub fn window_hwnd() -> HWND {
    HWND(SHELF_HWND.load(Ordering::Acquire) as *mut _)
}

/// Returns true if `screen_pt` lies inside the currently visible File Dock card.
#[must_use]
pub fn contains_screen_point(screen_pt: POINT) -> bool {
    let raw = SHELF_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    let expanded = SHELF.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.mode != ShelfMode::HiddenStrip))
            .unwrap_or(false)
    });
    if !expanded {
        return false;
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetWindowRect(HWND(raw as *mut _), &raw mut rect) }.is_ok();
    ok && screen_pt.x >= rect.left
        && screen_pt.x < rect.right
        && screen_pt.y >= rect.top
        && screen_pt.y < rect.bottom
}

/// Updates the drop highlight when a local Winova Desktop drag hovers over the card.
pub fn set_local_hover(over: bool) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
            && s.dragging_over != over
        {
            s.dragging_over = over;
            post_sync();
        }
    });
}

/// Called when a drag starts or ends locally inside Winova Desktop.
pub fn notify_local_drag(active: bool) {
    let raw = SHELF_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_GLOBAL_DRAG,
                WPARAM(usize::from(active)),
                LPARAM(0),
            );
        }
    }
}

pub fn on_ole_drag_enter() {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = true;
            s.mode = ShelfMode::Expanded;
            s.opened_at = Instant::now();
            s.disarm_outside_watch();
            post_sync();
        }
    });
}

pub fn on_ole_drag_leave() {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            if !s.global_drag_active {
                if s.items.is_empty() {
                    s.mode = ShelfMode::HiddenStrip;
                } else {
                    s.opened_at = Instant::now();
                    s.arm_outside_watch();
                }
            }
            post_sync();
        }
    });
}

pub fn push_files(paths: Vec<PathBuf>) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            s.global_drag_active = false;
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
                    if let StagedItem::File { ref path, .. } = item {
                        request_thumbnail(path.clone());
                    }
                    s.items.push(item);
                }
            }
            if !s.items.is_empty() {
                s.mode = ShelfMode::Expanded;
                s.opened_at = Instant::now();
                s.arm_outside_watch();
            }
            post_sync();
        }
    });
}

pub fn push_text(raw: String) {
    SHELF.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut()
            && let Some(s) = g.as_mut()
        {
            s.dragging_over = false;
            s.global_drag_active = false;
            if s.items.len() < MAX_ITEMS
                && let Some(item) = StagedItem::from_text(raw)
            {
                s.items.push(item);
                s.mode = ShelfMode::Expanded;
                s.opened_at = Instant::now();
                s.arm_outside_watch();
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

        let device = gfx.device().clone();
        let mut canvas = Canvas::new(&device, 4, 4)?;
        canvas.set_scale(scale);
        let sprite = c.CreateSpriteVisual()?;
        sprite.SetBrush(&canvas.brush(&device)?)?;
        root.Children()?.InsertAtTop(&sprite)?;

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
            sprite,
            canvas,
            device,
            mode: ShelfMode::HiddenStrip,
            last_rendered_mode: ShelfMode::HiddenStrip,
            global_drag_active: false,
            dragging_over: false,
            expanded_all: false,
            press_item: None,
            prev_mouse_down: false,
            opened_at: Instant::now(),
            items: Vec::new(),
            hits: Vec::new(),
            scale,
            screen,
        };
        shelf.render()?;
        Ok(shelf)
    }

    fn arm_outside_watch(&mut self) {
        self.prev_mouse_down = mouse_buttons_down();
        unsafe {
            SetTimer(Some(self.hwnd), OUTSIDE_TIMER, OUTSIDE_POLL_MS, None);
        }
    }

    fn disarm_outside_watch(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
        }
    }

    fn logical_size(&self) -> (f32, f32, f32) {
        // Right edge is ALWAYS flush with `screen.right` (0 right margin, no
        // right shadow pad) so the card visually grows straight out of the
        // right border of the monitor.
        match self.mode {
            ShelfMode::HiddenStrip => (TRIGGER_W, 260.0, 0.0),
            ShelfMode::TuckedHandle => (HANDLE_W + SHADOW_PAD, HANDLE_H + SHADOW_PAD * 2.0, 0.0),
            ShelfMode::Expanded => {
                if self.items.is_empty() {
                    (
                        EMPTY_CARD_W + SHADOW_PAD,
                        EMPTY_CARD_H + SHADOW_PAD * 2.0,
                        0.0,
                    )
                } else {
                    let count = self.items.len();
                    let stacked = count > STACK_COLLAPSE_LIMIT && !self.expanded_all;
                    let visible = if stacked {
                        STACK_COLLAPSE_LIMIT
                    } else {
                        count.min(MAX_EXPANDED_VISIBLE)
                    };
                    let header_h = 46.0;
                    let rows_h = visible as f32 * ROW_H + (visible.saturating_sub(1)) as f32 * ROW_GAP;
                    let stack_h = if stacked {
                        50.0
                    } else if count > STACK_COLLAPSE_LIMIT {
                        34.0
                    } else {
                        0.0
                    };
                    let has_files = self.items.iter().any(|it| matches!(it, StagedItem::File { .. }));
                    let footer_h = if has_files { 46.0 } else { 14.0 };
                    let card_h = header_h + rows_h + stack_h + footer_h + 10.0;
                    (
                        LIST_CARD_W + SHADOW_PAD,
                        card_h + SHADOW_PAD * 2.0,
                        0.0,
                    )
                }
            }
        }
    }

    fn animate_slide_from_right(&self, from_x: f32) {
        if muelle_shell::system::reduce_motion() || from_x.abs() < 1.0 {
            let _ = self.sprite.StopAnimation(windows::core::h!("Offset"));
            let _ = self.sprite.SetOffset(Vector3::new(0.0, 0.0, 0.0));
            return;
        }
        let Ok(anim) = self.compositor.CreateVector3KeyFrameAnimation() else {
            let _ = self.sprite.SetOffset(Vector3::new(0.0, 0.0, 0.0));
            return;
        };
        let _ = anim.SetDuration(TimeSpan {
            Duration: SLIDE_TICKS,
        });
        let _ = anim.InsertKeyFrame(0.0, Vector3::new(from_x, 0.0, 0.0));
        if let Ok(ease) = self.compositor.CreateCubicBezierEasingFunction(
            Vector2::new(0.22, 1.0),
            Vector2::new(0.36, 1.0),
        ) {
            let _ = anim.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(0.0, 0.0, 0.0), &ease);
        } else {
            let _ = anim.InsertKeyFrame(1.0, Vector3::new(0.0, 0.0, 0.0));
        }
        let _ = self.sprite.StartAnimation(windows::core::h!("Offset"), &anim);
    }

    fn render(&mut self) -> Result<()> {
        self.hits.clear();
        if let Some(m) = primary_monitor() {
            self.screen = m.screen;
            self.scale = m.scale.max(1.0);
        }

        let (w_log, h_log, right_margin) = self.logical_size();
        let w_px = (w_log * self.scale).round().max(2.0) as u32;
        let h_px = (h_log * self.scale).round().max(2.0) as u32;
        let margin_px = (right_margin * self.scale).round() as i32;

        let x = self.screen.right - w_px as i32 - margin_px;
        let cy = (self.screen.top + self.screen.bottom) / 2;
        let y = cy - (h_px as i32) / 2;

        self.canvas.set_scale(self.scale);
        if self.canvas.resize(&self.device, w_px, h_px)? {
            self.sprite.SetBrush(&self.canvas.brush(&self.device)?)?;
        }
        self.sprite.SetSize(Vector2::new(w_px as f32, h_px as f32))?;
        self.root.SetSize(Vector2::new(w_px as f32, h_px as f32))?;

        let prev_mode = self.last_rendered_mode;
        let mode = self.mode;
        self.last_rendered_mode = mode;

        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w_px as i32,
                h_px as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }

        let dragging_over = self.dragging_over;
        let expanded_all = self.expanded_all;
        let items = self.items.clone();
        let drop_enabled = DROP_ENABLED.load(Ordering::Acquire);
        let mut hits: Vec<HitZone> = Vec::new();

        self.canvas.draw(&self.device, |d2d| {
            match mode {
                ShelfMode::HiddenStrip => {
                    // Completely transparent 2px strip.
                }
                ShelfMode::TuckedHandle => {
                    paint_tucked_handle(d2d, w_log, h_log, items.len(), &mut hits)?;
                }
                ShelfMode::Expanded => {
                    if items.is_empty() {
                        paint_empty_card(d2d, w_log, h_log, dragging_over)?;
                    } else {
                        paint_list_card(
                            d2d,
                            w_log,
                            h_log,
                            &items,
                            dragging_over,
                            expanded_all,
                            drop_enabled,
                            &mut hits,
                        )?;
                    }
                }
            }
            Ok(())
        })?;

        // Smooth GPU-composited slide-out from the right screen border!
        if prev_mode != mode {
            match mode {
                ShelfMode::Expanded => self.animate_slide_from_right((w_px as f32) * 0.82),
                ShelfMode::TuckedHandle => self.animate_slide_from_right(w_px as f32),
                ShelfMode::HiddenStrip => {
                    let _ = self.sprite.StopAnimation(windows::core::h!("Offset"));
                    let _ = self.sprite.SetOffset(Vector3::new(0.0, 0.0, 0.0));
                }
            }
        }

        self.hits = hits;
        Ok(())
    }
}

/// Crisp opaque white right-edge pull-tab handle that stays visible after
/// clicking blank space; clicking it pops the full white card back out.
fn paint_tucked_handle(
    c: &D2d,
    w: f32,
    h: f32,
    count: usize,
    hits: &mut Vec<HitZone>,
) -> Result<()> {
    let x = SHADOW_PAD;
    let y = SHADOW_PAD;
    let hw = HANDLE_W;
    let hh = HANDLE_H;
    // Soft ambient shadow extending left into the desktop.
    c.fill_rounded(
        Rect::new(x - 3.0, y + 2.0, hw + 14.0, hh),
        rad(12.0),
        &Paint::solid(rgba(15, 23, 42, 26)),
    )?;
    // Pure opaque white rounded edge tab (extends right past edge so right side is flush).
    c.fill_rounded(
        Rect::new(x, y, hw + 12.0, hh),
        rad(11.0),
        &Paint::solid(rgba(255, 255, 255, 255)),
    )?;
    c.stroke_rounded(
        Rect::new(x + 0.5, y + 0.5, hw + 12.0, hh - 1.0),
        rad(11.0),
        &Paint::solid(rgba(15, 23, 42, 34)),
        1.0,
    )?;
    // Subtle vertical grip bar + compact count pill.
    let cx = x + hw * 0.5;
    c.fill_rounded(
        Rect::new(cx - 1.5, y + 14.0, 3.0, 22.0),
        rad(1.5),
        &Paint::solid(rgba(148, 163, 184, 175)),
    )?;
    let badge_s = 16.0;
    let bx = cx - badge_s / 2.0;
    let by = y + hh - 28.0;
    c.fill_rounded(
        Rect::new(bx, by, badge_s, badge_s),
        rad(badge_s / 2.0),
        &Paint::solid(rgba(17, 24, 39, 255)),
    )?;
    let cnt = if count > 9 {
        "9+".to_owned()
    } else {
        count.to_string()
    };
    c.text(
        &cnt,
        Rect::new(bx, by + 1.5, badge_s, badge_s - 2.0),
        &style(9.5, Weight::Bold).align(Align::Center),
        &Paint::solid(rgba(255, 255, 255, 255)),
    )?;
    hits.push(HitZone {
        bounds: (0.0, 0.0, w, h),
        action: HitAction::Expand,
    });
    Ok(())
}

/// Draws a crisp dashed rounded rectangle along the perimeter of `rect`
/// (strictly monochrome; `dash` / `gap` in logical pixels).
fn paint_dashed_rounded_rect(
    c: &D2d,
    rect: Rect,
    radius: f32,
    paint: &Paint,
    thickness: f32,
) -> Result<()> {
    let r = radius.min(rect.width * 0.5).min(rect.height * 0.5);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.width;
    let y1 = rect.y + rect.height;
    let dash = 6.0f32;
    let gap = 4.5f32;
    let step = dash + gap;

    // Straight top & bottom edges
    let mut t = x0 + r;
    while t < x1 - r {
        let end = (t + dash).min(x1 - r);
        c.line_round((t, y0), (end, y0), paint, thickness)?;
        c.line_round((t, y1), (end, y1), paint, thickness)?;
        t += step;
    }
    // Straight left & right edges
    let mut v = y0 + r;
    while v < y1 - r {
        let end = (v + dash).min(y1 - r);
        c.line_round((x0, v), (x0, end), paint, thickness)?;
        c.line_round((x1, v), (x1, end), paint, thickness)?;
        v += step;
    }
    // Corner arcs as clean short dashed chords
    let corners = [
        (x0 + r, y0 + r, std::f32::consts::PI, 1.5 * std::f32::consts::PI),
        (x1 - r, y0 + r, 1.5 * std::f32::consts::PI, std::f32::consts::TAU),
        (x1 - r, y1 - r, 0.0, std::f32::consts::FRAC_PI_2),
        (x0 + r, y1 - r, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
    ];
    for (cx, cy, a0, a1) in corners {
        let mid_a = (a0 + a1) * 0.5;
        let seg_a = (a1 - a0) * 0.34;
        let p0 = (cx + r * (mid_a - seg_a).cos(), cy + r * (mid_a - seg_a).sin());
        let p1 = (cx + r * mid_a.cos(), cy + r * mid_a.sin());
        let p2 = (cx + r * (mid_a + seg_a).cos(), cy + r * (mid_a + seg_a).sin());
        c.line_round(p0, p1, paint, thickness)?;
        c.line_round(p1, p2, paint, thickness)?;
    }
    Ok(())
}

/// Clean opaque white drop-target card growing seamlessly out of the right
/// screen edge, with a dashed inner drop well, strictly monochrome palette,
/// and centered vector file-drop icon + 「拖往此处」.
fn paint_empty_card(c: &D2d, w: f32, h: f32, active: bool) -> Result<()> {
    let x = SHADOW_PAD;
    let y = SHADOW_PAD;
    let cw = w - SHADOW_PAD;
    let ch = h - SHADOW_PAD * 2.0;
    // Extend past the right window border so the right corners disappear
    // seamlessly off-screen, making the card look grown out of the screen edge.
    let bleed = 24.0;

    // Soft elevated card shadow extending to the left/bottom
    c.fill_rounded(
        Rect::new(x - 3.0, y + 4.0, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(15, 23, 42, 22)),
    )?;
    c.fill_rounded(
        Rect::new(x - 1.0, y + 1.5, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(15, 23, 42, 16)),
    )?;
    // Pure opaque white card bleeding into the right screen border
    c.fill_rounded(
        Rect::new(x, y, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(255, 255, 255, 255)),
    )?;
    c.stroke_rounded(
        Rect::new(x + 0.5, y + 0.5, cw + bleed, ch - 1.0),
        rad(20.0),
        &Paint::solid(if active {
            rgba(17, 24, 39, 175)
        } else {
            rgba(15, 23, 42, 30)
        }),
        if active { 1.5 } else { 1.0 },
    )?;

    // Inner monochrome drop well with crisp dashed border
    let pad = 13.0;
    let well = Rect::new(x + pad, y + pad, cw - pad - 12.0, ch - pad * 2.0);
    c.fill_rounded(
        well,
        rad(14.0),
        &Paint::solid(if active {
            rgba(243, 244, 246, 255)
        } else {
            rgba(249, 250, 251, 255)
        }),
    )?;
    paint_dashed_rounded_rect(
        c,
        Rect::new(well.x + 1.0, well.y + 1.0, well.width - 2.0, well.height - 2.0),
        13.0,
        &Paint::solid(if active {
            rgba(17, 24, 39, 210)
        } else {
            rgba(156, 163, 175, 195)
        }),
        if active { 1.5 } else { 1.25 },
    )?;

    // Centered crisp vector drop-tray icon (strictly monochrome charcoal/black)
    let cx = well.x + well.width / 2.0;
    let iy = y + 56.0;
    let icon_color = if active {
        rgba(17, 24, 39, 255)
    } else {
        rgba(55, 65, 81, 240)
    };
    let icon_paint = Paint::solid(icon_color);

    c.fill_ellipse(
        Rect::new(cx - 26.0, iy - 11.0, 52.0, 52.0),
        &Paint::solid(if active {
            rgba(229, 231, 235, 255)
        } else {
            rgba(255, 255, 255, 255)
        }),
    )?;
    c.stroke_rounded(
        Rect::new(cx - 26.0, iy - 11.0, 52.0, 52.0),
        rad(26.0),
        &Paint::solid(if active {
            rgba(17, 24, 39, 75)
        } else {
            rgba(15, 23, 42, 24)
        }),
        1.0,
    )?;

    // Downward arrow shaft + arrowhead
    c.line_round((cx, iy + 3.0), (cx, iy + 21.0), &icon_paint, 2.1)?;
    c.line_round((cx - 6.5, iy + 15.0), (cx, iy + 21.5), &icon_paint, 2.1)?;
    c.line_round((cx + 6.5, iy + 15.0), (cx, iy + 21.5), &icon_paint, 2.1)?;
    // Tray U-cup underneath
    c.line_round((cx - 12.0, iy + 20.0), (cx - 12.0, iy + 27.5), &icon_paint, 2.0)?;
    c.line_round((cx - 12.0, iy + 27.5), (cx + 12.0, iy + 27.5), &icon_paint, 2.0)?;
    c.line_round((cx + 12.0, iy + 27.5), (cx + 12.0, iy + 20.0), &icon_paint, 2.0)?;

    // Primary label: 「拖往此处」
    let label = if active { "松手放入文件坞" } else { "拖往此处" };
    c.text(
        label,
        Rect::new(well.x + 8.0, iy + 54.0, well.width - 16.0, 24.0),
        &style(14.5, Weight::Semibold).align(Align::Center),
        &Paint::solid(rgba(17, 24, 39, 255)),
    )?;
    c.text(
        "文件 · 图片 · 文本",
        Rect::new(well.x + 8.0, iy + 78.0, well.width - 16.0, 18.0),
        &style(11.0, Weight::Regular).align(Align::Center),
        &Paint::solid(rgba(107, 114, 128, 225)),
    )?;
    Ok(())
}

/// Pure opaque white monochrome file list card growing out of the right edge,
/// showing real file/image/video/audio thumbnails and >3 stacked card folding.
#[expect(clippy::too_many_arguments)]
fn paint_list_card(
    c: &D2d,
    w: f32,
    h: f32,
    items: &[StagedItem],
    dragging_over: bool,
    expanded_all: bool,
    drop_enabled: bool,
    hits: &mut Vec<HitZone>,
) -> Result<()> {
    let x = SHADOW_PAD;
    let y = SHADOW_PAD;
    let cw = w - SHADOW_PAD;
    let ch = h - SHADOW_PAD * 2.0;
    let bleed = 24.0;

    let count = items.len();
    let stacked = count > STACK_COLLAPSE_LIMIT && !expanded_all;
    let visible = if stacked {
        STACK_COLLAPSE_LIMIT
    } else {
        count.min(MAX_EXPANDED_VISIBLE)
    };

    // Soft elevated card shadow extending to the left/bottom
    c.fill_rounded(
        Rect::new(x - 3.0, y + 4.0, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(15, 23, 42, 24)),
    )?;
    c.fill_rounded(
        Rect::new(x - 1.0, y + 1.5, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(15, 23, 42, 16)),
    )?;
    // Pure opaque white card bleeding into the right screen edge
    c.fill_rounded(
        Rect::new(x, y, cw + bleed, ch),
        rad(20.0),
        &Paint::solid(rgba(255, 255, 255, 255)),
    )?;
    c.stroke_rounded(
        Rect::new(x + 0.5, y + 0.5, cw + bleed, ch - 1.0),
        rad(20.0),
        &Paint::solid(if dragging_over {
            rgba(17, 24, 39, 190)
        } else {
            rgba(15, 23, 42, 30)
        }),
        if dragging_over { 1.5 } else { 1.0 },
    )?;

    let pad = 14.0;
    // Header
    c.text(
        "文件坞",
        Rect::new(x + pad, y + 14.0, 62.0, 22.0),
        &style(14.0, Weight::Semibold),
        &Paint::solid(rgba(17, 24, 39, 255)),
    )?;
    // Count pill (monochrome neutral)
    let cnt_str = count.to_string();
    let pill_w = if count >= 10 { 26.0 } else { 20.0 };
    c.fill_rounded(
        Rect::new(x + pad + 48.0, y + 15.0, pill_w, 19.0),
        rad(9.5),
        &Paint::solid(rgba(243, 244, 246, 255)),
    )?;
    c.text(
        &cnt_str,
        Rect::new(x + pad + 48.0, y + 17.5, pill_w, 16.0),
        &style(11.0, Weight::Semibold).align(Align::Center),
        &Paint::solid(rgba(55, 65, 81, 255)),
    )?;

    // Clear button
    let clr_w = 42.0;
    let clr_h = 22.0;
    let clr_x = x + cw - pad - clr_w;
    let clr_y = y + 13.0;
    c.fill_rounded(
        Rect::new(clr_x, clr_y, clr_w, clr_h),
        rad(11.0),
        &Paint::solid(rgba(243, 244, 246, 255)),
    )?;
    c.text(
        "清空",
        Rect::new(clr_x, clr_y + 4.0, clr_w, 15.0),
        &style(11.5, Weight::Medium).align(Align::Center),
        &Paint::solid(rgba(75, 85, 99, 255)),
    )?;
    hits.push(HitZone {
        bounds: (clr_x, clr_y, clr_x + clr_w, clr_y + clr_h),
        action: HitAction::ClearAll,
    });

    // Item rows
    let mut cur_y = y + 46.0;
    let row_w = cw - pad * 2.0;
    for (idx, item) in items.iter().take(visible).enumerate() {
        c.fill_rounded(
            Rect::new(x + pad, cur_y, row_w, ROW_H),
            rad(12.0),
            &Paint::solid(rgba(245, 246, 248, 255)),
        )?;
        c.stroke_rounded(
            Rect::new(x + pad + 0.5, cur_y + 0.5, row_w - 1.0, ROW_H - 1.0),
            rad(12.0),
            &Paint::solid(rgba(15, 23, 42, 16)),
            1.0,
        )?;

        // Real thumbnail / preview box on the left (36x36 rounded)
        let tile = 36.0;
        let tx = x + pad + 9.0;
        let ty = cur_y + (ROW_H - tile) / 2.0;
        let thumb_rect = Rect::new(tx, ty, tile, tile);
        c.fill_rounded(
            thumb_rect,
            rad(8.0),
            &Paint::solid(rgba(255, 255, 255, 255)),
        )?;
        let drew_thumb = if let StagedItem::File { path, .. } = item {
            if let Some(img) = cached_thumbnail(path) {
                let mut mask_path = c.path()?;
                mask_path.rounded_rect(thumb_rect, 8.0);
                let mask = mask_path.build()?;
                c.push_mask(&mask, thumb_rect, 1.0)?;
                c.image(&img.bgra, img.width, img.height, thumb_rect, Quality::Cubic)?;
                c.pop_mask();
                true
            } else {
                false
            }
        } else {
            false
        };
        if !drew_thumb {
            paint_item_glyph(c, tx, ty, tile, item)?;
        }
        c.stroke_rounded(
            Rect::new(tx + 0.5, ty + 0.5, tile - 1.0, tile - 1.0),
            rad(8.0),
            &Paint::solid(rgba(15, 23, 42, 22)),
            1.0,
        )?;

        // Text
        let text_x = tx + tile + 10.0;
        let rm_s = 22.0;
        let rm_x = x + pad + row_w - rm_s - 7.0;
        let rm_y = cur_y + (ROW_H - rm_s) / 2.0;
        let text_w = (rm_x - text_x - 6.0).max(40.0);

        c.text(
            item.label(),
            Rect::new(text_x, cur_y + 10.0, text_w, 18.0),
            &style(12.5, Weight::Medium),
            &Paint::solid(rgba(17, 24, 39, 255)),
        )?;
        c.text(
            &item.subtitle(),
            Rect::new(text_x, cur_y + 29.0, text_w, 15.0),
            &style(11.0, Weight::Regular),
            &Paint::solid(rgba(107, 114, 128, 255)),
        )?;

        // Remove × button
        let x_paint = Paint::solid(rgba(148, 163, 184, 240));
        let rcx = rm_x + rm_s / 2.0;
        let rcy = rm_y + rm_s / 2.0;
        c.line_round((rcx - 3.5, rcy - 3.5), (rcx + 3.5, rcy + 3.5), &x_paint, 1.4)?;
        c.line_round((rcx + 3.5, rcy - 3.5), (rcx - 3.5, rcy + 3.5), &x_paint, 1.4)?;

        hits.push(HitZone {
            bounds: (rm_x, rm_y, rm_x + rm_s, rm_y + rm_s),
            action: HitAction::RemoveItem(idx),
        });
        hits.push(HitZone {
            bounds: (x + pad, cur_y, rm_x, cur_y + ROW_H),
            action: HitAction::ActivateItem(idx),
        });

        cur_y += ROW_H + ROW_GAP;
    }

    // Stacked deck fold (> 3 files)
    if stacked {
        let hidden = count - STACK_COLLAPSE_LIMIT;
        // Backmost layered card peeking below
        c.fill_rounded(
            Rect::new(x + pad + 12.0, cur_y + 11.0, row_w - 24.0, 28.0),
            rad(10.0),
            &Paint::solid(rgba(232, 236, 242, 255)),
        )?;
        // Middle layered card
        c.fill_rounded(
            Rect::new(x + pad + 6.0, cur_y + 6.0, row_w - 12.0, 28.0),
            rad(10.0),
            &Paint::solid(rgba(241, 245, 249, 255)),
        )?;
        c.stroke_rounded(
            Rect::new(x + pad + 6.5, cur_y + 6.5, row_w - 13.0, 27.0),
            rad(10.0),
            &Paint::solid(rgba(15, 23, 42, 16)),
            1.0,
        )?;
        // Front clickable fold card
        c.fill_rounded(
            Rect::new(x + pad, cur_y, row_w, 30.0),
            rad(10.0),
            &Paint::solid(rgba(255, 255, 255, 255)),
        )?;
        c.stroke_rounded(
            Rect::new(x + pad + 0.5, cur_y + 0.5, row_w - 1.0, 29.0),
            rad(10.0),
            &Paint::solid(rgba(15, 23, 42, 26)),
            1.0,
        )?;
        c.text(
            &format!("还有 {hidden} 个文件 · 点击展开全部"),
            Rect::new(x + pad, cur_y + 7.0, row_w, 17.0),
            &style(11.5, Weight::Medium).align(Align::Center),
            &Paint::solid(rgba(51, 65, 85, 255)),
        )?;
        hits.push(HitZone {
            bounds: (x + pad, cur_y, x + pad + row_w, cur_y + 40.0),
            action: HitAction::ToggleStack,
        });
        cur_y += 48.0;
    } else if count > STACK_COLLAPSE_LIMIT {
        let more_note = if count > MAX_EXPANDED_VISIBLE {
            format!("收起叠放（共 {count} 项）")
        } else {
            "收起叠放".to_owned()
        };
        c.fill_rounded(
            Rect::new(x + pad, cur_y, row_w, 26.0),
            rad(9.0),
            &Paint::solid(rgba(243, 244, 246, 255)),
        )?;
        c.text(
            &more_note,
            Rect::new(x + pad, cur_y + 5.5, row_w, 16.0),
            &style(11.5, Weight::Medium).align(Align::Center),
            &Paint::solid(rgba(75, 85, 99, 255)),
        )?;
        hits.push(HitZone {
            bounds: (x + pad, cur_y, x + pad + row_w, cur_y + 26.0),
            action: HitAction::ToggleStack,
        });
        cur_y += 34.0;
    }

    // Bottom action bar: One-click QR Share to Phone
    let has_files = items.iter().any(|it| matches!(it, StagedItem::File { .. }));
    if has_files {
        let btn_h = 34.0;
        let btn_y = cur_y + 4.0;
        let bg = if drop_enabled {
            rgba(17, 24, 39, 255)
        } else {
            rgba(243, 244, 246, 255)
        };
        let fg = if drop_enabled {
            rgba(255, 255, 255, 255)
        } else {
            rgba(75, 85, 99, 255)
        };
        c.fill_rounded(Rect::new(x + pad, btn_y, row_w, btn_h), rad(11.0), &Paint::solid(bg))?;
        c.text(
            "扫码传手机",
            Rect::new(x + pad, btn_y + 9.0, row_w, 18.0),
            &style(12.5, Weight::Semibold).align(Align::Center),
            &Paint::solid(fg),
        )?;
        hits.push(HitZone {
            bounds: (x + pad, btn_y, x + pad + row_w, btn_y + btn_h),
            action: HitAction::ShareToPhone,
        });
    }

    Ok(())
}

fn paint_item_glyph(c: &D2d, x: f32, y: f32, s: f32, item: &StagedItem) -> Result<()> {
    match item {
        StagedItem::File { is_dir: true, .. } => {
            // Strictly monochrome folder silhouette
            c.fill_rounded(
                Rect::new(x + 8.0, y + 10.0, 9.0, 5.0),
                rad(2.0),
                &Paint::solid(rgba(75, 85, 99, 255)),
            )?;
            c.fill_rounded(
                Rect::new(x + 8.0, y + 12.5, s - 16.0, 13.0),
                rad(3.0),
                &Paint::solid(rgba(107, 114, 128, 255)),
            )?;
        }
        StagedItem::File { is_dir: false, .. } => {
            // Clean monochrome document sheet with text lines
            let p = Paint::solid(rgba(55, 65, 81, 240));
            c.stroke_rounded(Rect::new(x + 11.0, y + 8.5, 14.0, 19.0), rad(2.5), &p, 1.4)?;
            c.line_round((x + 14.0, y + 14.0), (x + 22.0, y + 14.0), &p, 1.3)?;
            c.line_round((x + 14.0, y + 18.0), (x + 22.0, y + 18.0), &p, 1.3)?;
            c.line_round((x + 14.0, y + 22.0), (x + 19.5, y + 22.0), &p, 1.3)?;
        }
        StagedItem::Text { .. } => {
            let p = Paint::solid(rgba(31, 41, 55, 245));
            c.line_round((x + 10.0, y + 12.5), (x + 26.0, y + 12.5), &p, 1.6)?;
            c.line_round((x + 10.0, y + 18.0), (x + 24.0, y + 18.0), &p, 1.6)?;
            c.line_round((x + 10.0, y + 23.5), (x + 20.0, y + 23.5), &p, 1.6)?;
        }
    }
    Ok(())
}

fn mouse_buttons_down() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
    }
}

impl Drop for FileShelf {
    fn drop(&mut self) {
        // Revoke OLE drop target before destroying the window.
        self.drop_guard = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn shelf_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SHELF_SYNC => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(shelf) = g.as_mut()
                {
                    let _ = shelf.render();
                }
            });
        }
        WM_GLOBAL_DRAG => {
            let active = w.0 != 0;
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.global_drag_active = active;
                    if active {
                        // Pop open the white card immediately when user picks up a file!
                        s.mode = ShelfMode::Expanded;
                        s.opened_at = Instant::now();
                        s.disarm_outside_watch();
                        let _ = s.render();
                    } else if !s.dragging_over {
                        if s.items.is_empty() {
                            s.mode = ShelfMode::HiddenStrip;
                            s.disarm_outside_watch();
                        } else {
                            // Keep open after drop and arm click-outside-to-tuck.
                            s.opened_at = Instant::now();
                            s.arm_outside_watch();
                        }
                        let _ = s.render();
                    }
                }
            });
        }
        WM_TIMER if w.0 == OUTSIDE_TIMER => {
            let down = mouse_buttons_down();
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            let has_pt = unsafe { GetCursorPos(&raw mut pt) }.is_ok()
                && unsafe { GetWindowRect(hwnd, &raw mut rect) }.is_ok();
            let inside = has_pt
                && pt.x >= rect.left
                && pt.x < rect.right
                && pt.y >= rect.top
                && pt.y < rect.bottom;
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    let rising = down && !s.prev_mouse_down;
                    s.prev_mouse_down = down;
                    if s.mode != ShelfMode::Expanded || s.dragging_over || s.global_drag_active {
                        return;
                    }
                    if rising && !inside && s.opened_at.elapsed().as_millis() >= OUTSIDE_GRACE_MS {
                        s.disarm_outside_watch();
                        s.expanded_all = false;
                        s.mode = if s.items.is_empty() {
                            ShelfMode::HiddenStrip
                        } else {
                            ShelfMode::TuckedHandle
                        };
                        let _ = s.render();
                    }
                }
            });
        }
        WM_LBUTTONDOWN => {
            let scale = SHELF.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.scale)).unwrap_or(1.0));
            let lx = (l.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.press_item = s.hits.iter().find(|h| h.contains(lx, ly)).and_then(|h| match h.action {
                        HitAction::ActivateItem(idx) => Some((idx, lx, ly)),
                        _ => None,
                    });
                }
            });
        }
        WM_MOUSEMOVE => {
            let scale = SHELF.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.scale)).unwrap_or(1.0));
            let lx = (l.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let drag_item: Option<StagedItem> = SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                    && let Some((idx, px, py)) = s.press_item
                    && (lx - px).hypot(ly - py) >= 5.0
                {
                    s.press_item = None;
                    return s.items.get(idx).cloned();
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
            let scale = SHELF.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.scale)).unwrap_or(1.0));
            let lx = (l.0 & 0xFFFF) as i16 as f32 / scale;
            let ly = ((l.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let action = SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.press_item = None;
                    return s.hits.iter().find(|h| h.contains(lx, ly)).map(|h| h.action);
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
                let over = SHELF.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|g| {
                            g.as_ref().map(|s| {
                                let lx = (pt.x - rect.left) as f32 / s.scale;
                                let ly = (pt.y - rect.top) as f32 / s.scale;
                                s.hits.iter().any(|h| h.contains(lx, ly))
                            })
                        })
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
                    s.opened_at = Instant::now();
                    s.arm_outside_watch();
                    post_sync();
                }
            });
        }
        HitAction::ToggleStack => {
            SHELF.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(s) = g.as_mut()
                {
                    s.expanded_all = !s.expanded_all;
                    s.opened_at = Instant::now();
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
                    s.expanded_all = false;
                    s.disarm_outside_watch();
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
                    if s.items.len() <= STACK_COLLAPSE_LIMIT {
                        s.expanded_all = false;
                    }
                    if s.items.is_empty() {
                        s.disarm_outside_watch();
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
                                    StagedItem::File { path, is_dir: false, .. } => {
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
