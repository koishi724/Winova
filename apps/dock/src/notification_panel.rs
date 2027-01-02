//! The notification card: what the menu bar's clock opens.
//!
//! Windows' own notification centre belongs to Explorer's shell, and with
//! Explorer gone `Win+N` lands nowhere. This sheet is the replacement: it reads
//! the same list through `UserNotificationListener` (see
//! `muelle_shell::notifications`), shows the newest few, and removes an entry
//! from the system centre when it is dismissed here — a "clear" that came back
//! on the next read would be a lie.
//!
//! It is also the one place that can say "permission is off": the listener
//! answers an empty list both for "nothing happened" and for "not allowed", so
//! the access state is drawn as its own line instead of an empty card.

use crate::type_scale::{BODY, CAPTION, MICRO};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicIsize, Ordering},
    time::Instant,
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_ui::SHEET_RADIUS;

use crate::panel_clock::PanelClock;
use muelle_shell::{
    launcher,
    notifications::{self, Access},
    system::{self, primary_monitor},
};
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            CompositionRoundedRectangleGeometry, CompositionSurfaceBrush, Compositor,
            ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow,
                EnumWindows, GetCursorPos, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
                IDC_ARROW, IsIconic, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
                RegisterClassW, SW_HIDE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
                SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_CLOSE, WM_LBUTTONDOWN,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    scene::Theme,
    strings,
    symbols as symbol,
    window_frame,
};

/// Posted to our own window to open the sheet from outside a message.
const OPEN: u32 = 0x8000 + 77;
const TIMER: usize = 1;
const FRAME_MS: u32 = 16;
const WATCH_MS: u32 = 60;
/// Watch ticks between two reads of the notification store (about 1.2 s).
const POLL_TICKS: u32 = 20;

const WIDTH: f32 = 348.0;
const PAD: f32 = 14.0;
const HEAD_H: f32 = 42.0;
/// Generous row stride: 74px card + 18px vertical gap (leaves ~8px clean air
/// even below two-layer opaque stacked back-cards).
const ROW: f32 = 92.0;
const CARD_H: f32 = 74.0;
const FOOT_H: f32 = 38.0;
const BOTTOM: f32 = 10.0;
const DIV: f32 = 10.0;
const LIST_TOP: f32 = HEAD_H;
const BAR_DROP: f32 = 28.0 + 6.0;
/// Logical cap for visible stacked cards before mouse-wheel scrolling.
const MAX_ROWS: usize = 32;
const MAX_VISIBLE_ROWS: usize = 5;

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/* ------------------------------------------------------------------ entry */

pub fn start(gfx: &Gfx, theme: &Theme) -> Result<()> {
    let panel = Panel::new(gfx, theme)?;
    WINDOW.store(panel.hwnd.0 as isize, Ordering::Release);
    PANEL.with(|cell| *cell.borrow_mut() = Some(panel));
    Ok(())
}

pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    let dropped = PANEL.with(|cell| cell.borrow_mut().take());
    drop(dropped);
}

pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    start(gfx, theme)
}

pub fn toggle(anchor: i32) {
    if visible() {
        hide();
    } else {
        show(anchor);
    }
}

pub fn show(anchor: i32) {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: posts to our own live window; the payload is a coordinate.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                OPEN,
                WPARAM(anchor as isize as usize),
                LPARAM(0),
            );
        }
    }
}

pub fn hide() {
    PANEL.with(|cell| {
        if let Ok(mut panel) = cell.try_borrow_mut()
            && let Some(panel) = panel.as_mut()
        {
            let _ = panel.hide();
        }
    });
}

pub fn visible() -> bool {
    WINDOW.load(Ordering::Acquire) != 0
        && PANEL.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|panel| {
                    panel
                        .as_ref()
                        .map(|panel| !panel.closing && panel.clock.value() > 0.05)
                })
                .unwrap_or(false)
        })
}

/* ------------------------------------------------------------------ model */

#[derive(Clone, PartialEq, Eq)]
enum Id {
    /// The "clear all" word in the header.
    ClearAll,
    /// Dismiss one entry by notification id (`×` button).
    DismissId(u32),
    /// Click on a single/expanded notification card: jump to existing window or launch app.
    OpenApp {
        id: u32,
        app: String,
        app_id: String,
    },
    /// Expand or collapse a grouped app stack.
    ToggleGroup(String),
    /// Clear all notifications in an app group.
    ClearGroup(String),
    /// Request notification listener permission.
    RequestAccess,
    /// "Notification settings…".
    Settings,
}

#[derive(Clone)]
enum ListEntry {
    Single(notifications::Summary),
    CollapsedStack {
        app: String,
        top: notifications::Summary,
        extra: usize,
    },
    GroupHeader {
        app: String,
        count: usize,
    },
}

struct Panel {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    content: ContainerVisual,
    card: ContainerVisual,
    card_geometry: CompositionRoundedRectangleGeometry,
    /// Fallback desktop-picture sprite when native host backdrop is unavailable.
    plate: Option<SpriteVisual>,
    _plate_brush: Option<CompositionSurfaceBrush>,

    width: f32,
    height: f32,
    scale: f32,
    screen: RECT,
    palette: Palette,

    clock: PanelClock,
    height_spring: crate::island::Spring2,
    last_anim: Instant,
    just_toggled_app: Option<String>,
    closing: bool,
    shown_at: Instant,
    left_down: bool,
    watch_ticks: u32,
    anchor: i32,

    access: Access,
    rows: Vec<notifications::Summary>,
    expanded_apps: HashSet<String>,
    scroll_row: usize,
    /// What the last rebuild drew, so an unchanged store costs no text layout.
    drawn: Vec<(u32, String, String)>,
    drawn_access: Option<std::mem::Discriminant<Access>>,

    hits: Vec<(f32, f32, f32, f32, Id)>,
    hover: Option<usize>,
    plates: Vec<ShapeVisual>,
    _labels: Vec<LabelBrush>,
}

#[derive(Clone, Copy)]
struct Palette {
    ink: Ink,
    accent: Color,
    sub: Color,
    hover: Color,
    rail: Color,
    dim: Color,
}

impl Palette {
    fn of(light: bool) -> Self {
        if light {
            Self {
                ink: Ink::Dark,
                accent: rgb(0, 103, 192),
                sub: rgba(86, 94, 104, 255),
                hover: rgba(255, 255, 255, 77),
                rail: rgba(21, 24, 29, 44),
                dim: rgba(86, 94, 104, 255),
            }
        } else {
            Self {
                ink: Ink::Light,
                accent: rgb(76, 168, 255),
                sub: rgba(170, 177, 186, 255),
                hover: rgba(255, 255, 255, 23),
                rail: rgba(255, 255, 255, 56),
                dim: rgba(170, 177, 186, 255),
            }
        }
    }
}

impl Panel {
    fn new(gfx: &Gfx, theme: &Theme) -> Result<Self> {
        let palette = Palette::of(theme.light);
        // SAFETY: a class and a window created on this UI thread; both live
        // until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaNotifications");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(panel_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova Notifications"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };
        // No DWM frame/rounding/Mica, plus native live `HostBackdropBrush`
        // enabled before `CreateDesktopWindowTarget`.
        let host_backdrop = window_frame::card_backdrop(hwnd, !theme.light);
        let c = gfx.compositor.clone();
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let monitor = primary_monitor();
        let screen = monitor.as_ref().map_or(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            |monitor| monitor.screen,
        );
        let scale = monitor
            .map_or(1.0, |monitor| monitor.scale)
            .max(unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0)
            .max(1.0);

        let width = (WIDTH * scale).round() + 2.0;
        let height = (LIST_TOP * scale).round();
        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        root.SetIsVisible(false)?;

        let radius = (SHEET_RADIUS * scale).round();
        let card_geometry = c.CreateRoundedRectangleGeometry()?;
        card_geometry.SetSize(Vector2::new(width, height))?;
        card_geometry.SetCornerRadius(Vector2::new(radius, radius))?;
        let (card, plate) = if host_backdrop {
            (theme.card_fill(gfx, &card_geometry)?, None)
        } else {
            let (card, plate) = theme.card_fill_picture(gfx, &card_geometry)?;
            (card, Some(plate))
        };
        card.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&card)?;

        let content = c.CreateContainerVisual()?;
        content.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&content)?;
        target.SetRoot(&root)?;

        let mut panel = Self {
            hwnd,
            _target: target,
            compositor: c,
            root,
            content,
            card,
            card_geometry,
            plate,
            _plate_brush: None,
            width,
            height,
            scale,
            screen,
            palette,
            clock: PanelClock::new(muelle_core::motion::omega::PANEL),
            height_spring: crate::island::Spring2::new(height),
            last_anim: Instant::now(),
            just_toggled_app: None,
            closing: true,
            shown_at: Instant::now(),
            left_down: false,
            watch_ticks: 0,
            anchor: 0,
            access: Access::Unspecified,
            rows: Vec::new(),
            expanded_apps: HashSet::new(),
            scroll_row: 0,
            drawn: Vec::new(),
            drawn_access: None,
            hits: Vec::new(),
            hover: None,
            plates: Vec::new(),
            _labels: Vec::new(),
        };
        panel.read_state();
        panel.rebuild(gfx)?;
        Ok(panel)
    }

    fn px(&self, value: f32) -> f32 {
        (value * self.scale).round()
    }

    /// Whether the sheet's window is on screen. Asked before every screen read:
    /// a sheet photographed into its own glass would compound frame by frame.
    fn on_screen(&self) -> bool {
        // SAFETY: our own window, read-only.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    fn read_state(&mut self) {
        self.access = notifications::access();
        self.rows = notifications::list();
        self.rows.truncate(MAX_ROWS);
    }

    fn build_entries(&self) -> Vec<ListEntry> {
        if !self.access.can_read() || self.rows.is_empty() {
            return Vec::new();
        }
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<notifications::Summary>> = HashMap::new();
        for row in &self.rows {
            let key = if row.app.is_empty() {
                "通知".to_string()
            } else {
                row.app.clone()
            };
            if !groups.contains_key(&key) {
                order.push(key.clone());
            }
            groups.entry(key).or_default().push(row.clone());
        }
        let mut out = Vec::new();
        for app in order {
            let Some(mut list) = groups.remove(&app) else {
                continue;
            };
            if list.len() == 1 {
                out.push(ListEntry::Single(list.remove(0)));
            } else if self.expanded_apps.contains(&app) {
                out.push(ListEntry::GroupHeader {
                    app: app.clone(),
                    count: list.len(),
                });
                for item in list {
                    out.push(ListEntry::Single(item));
                }
            } else {
                let extra = list.len() - 1;
                let top = list.remove(0);
                out.push(ListEntry::CollapsedStack { app, top, extra });
            }
        }
        out
    }

    /// Number of visible list rows the current state shows.
    fn row_count(&self) -> usize {
        if !self.access.can_read() || self.rows.is_empty() {
            return 1;
        }
        self.build_entries().len().clamp(1, MAX_VISIBLE_ROWS)
    }

    /* ------------------------------------------------------------- drawing */

    fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.content.Children()?.RemoveAll()?;
        self._labels.clear();
        self.plates.clear();
        self.hits.clear();
        self.hover = None;

        let rows = self.row_count();
        let list_bottom = LIST_TOP + rows as f32 * ROW;
        let foot_top = list_bottom + DIV;
        let target_height = ((foot_top + FOOT_H + BOTTOM) * self.scale).round();
        let instant = !system::motion_enabled() || !self.on_screen();
        self.height_spring.target = target_height;
        if instant {
            self.height_spring.snap(target_height);
            self.height = target_height;
        } else {
            self.last_anim = Instant::now();
            unsafe {
                SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
            }
        }
        let size = Vector2::new(self.width, self.height.max(1.0));
        self.root.SetSize(size)?;
        self.content.SetSize(Vector2::new(self.width, target_height))?;
        self.card.SetSize(size)?;
        self.card_geometry.SetSize(size)?;
        self.place(false)?;

        self.draw_header(gfx)?;
        self.draw_list(gfx, rows)?;
        self.divider(foot_top - DIV / 2.0)?;
        self.draw_footer(gfx, foot_top)?;
        self.just_toggled_app = None;
        self.drawn = self
            .rows
            .iter()
            .map(|row| (row.id, row.title.clone(), row.body.clone()))
            .collect();
        Ok(())
    }

    fn draw_header(&mut self, gfx: &Gfx) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        let ink = self.palette.ink;
        let title = gfx.text_brush_weighted(
            strings::text().notifications_title,
            self.scale,
            BODY,
            Weight::Regular,
            ink,
        )?;
        put(&c, &content, &title, self.px(PAD), self.px(15.0))?;
        self._labels.push(title);

        if self.rows.is_empty() || !self.access.can_read() {
            return Ok(());
        }
        let clear = gfx.text_brush_colored(
            strings::text().notifications_clear,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.accent,
        )?;
        let clear_width = clear.width / self.scale;
        put_right(&c, &content, &clear, self.width - self.px(PAD), self.px(HEAD_H / 2.0))?;
        self._labels.push(clear);
        let hit_width = WIDTH - PAD - clear_width - 20.0;
        self.hits.push((
            hit_width,
            0.0,
            WIDTH - hit_width,
            HEAD_H,
            Id::ClearAll,
        ));
        Ok(())
    }

    fn draw_list(&mut self, gfx: &Gfx, rows: usize) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        if !self.access.can_read() {
            let note = gfx.text_brush_colored(
                strings::text().notifications_denied,
                self.scale,
                CAPTION,
                Weight::Regular,
                self.palette.dim,
            )?;
            put(
                &c,
                &content,
                &note,
                self.px(PAD),
                self.px(LIST_TOP + 10.0),
            )?;
            self._labels.push(note);
            let btn = gfx.text_brush_colored(
                "开启通知访问",
                self.scale,
                CAPTION,
                Weight::Semibold,
                self.palette.accent,
            )?;
            put(
                &c,
                &content,
                &btn,
                self.px(PAD),
                self.px(LIST_TOP + 32.0),
            )?;
            self._labels.push(btn);
            self.hits.push((PAD, LIST_TOP + 26.0, 140.0, 26.0, Id::RequestAccess));
            return Ok(());
        }
        if self.rows.is_empty() {
            let note = gfx.text_brush_colored(
                strings::text().notifications_empty,
                self.scale,
                CAPTION,
                Weight::Regular,
                self.palette.dim,
            )?;
            put(
                &c,
                &content,
                &note,
                self.px(PAD),
                self.px(LIST_TOP + (ROW - 14.0) / 2.0),
            )?;
            self._labels.push(note);
            return Ok(());
        }

        let entries = self.build_entries();
        let max_scroll = entries.len().saturating_sub(rows);
        if self.scroll_row > max_scroll {
            self.scroll_row = max_scroll;
        }
        let ink = self.palette.ink;
        for (slot, entry) in entries
            .iter()
            .skip(self.scroll_row)
            .take(rows)
            .enumerate()
        {
            let top = LIST_TOP + slot as f32 * ROW;
            match entry {
                ListEntry::GroupHeader { app, count } => {
                    // Align group title, 「收起」 and 「清除」 onto one crisp
                    // horizontal baseline and match their clickable hit boxes
                    // to the exact rendered text bounds.
                    let row_mid = top + 24.0;
                    let label = format!("{app} ({count})");
                    let head = gfx.text_brush_colored(&label, self.scale, MICRO, Weight::Semibold, self.palette.sub)?;
                    let head_y = self.px(row_mid) - head.height / 2.0;
                    put(&c, &content, &head, self.px(PAD), head_y)?;
                    self._labels.push(head);

                    let clear = gfx.text_brush_colored("清除", self.scale, MICRO, Weight::Medium, self.palette.sub)?;
                    let clear_w_log = (clear.width / self.scale).max(28.0);
                    let clear_right_log = WIDTH - PAD;
                    let clear_y = self.px(row_mid) - clear.height / 2.0;
                    put_right(&c, &content, &clear, self.px(clear_right_log), clear_y)?;
                    self._labels.push(clear);

                    let collapse = gfx.text_brush_colored("收起", self.scale, MICRO, Weight::Medium, self.palette.accent)?;
                    let collapse_w_log = (collapse.width / self.scale).max(28.0);
                    let collapse_right_log = clear_right_log - clear_w_log - 14.0;
                    let collapse_y = self.px(row_mid) - collapse.height / 2.0;
                    put_right(&c, &content, &collapse, self.px(collapse_right_log), collapse_y)?;
                    self._labels.push(collapse);

                    self.plates.push(self.rounded(1.0, 1.0, 0.5, rgba(0, 0, 0, 0))?);
                    self.hits.push((
                        collapse_right_log - collapse_w_log - 8.0,
                        row_mid - 16.0,
                        collapse_w_log + 16.0,
                        32.0,
                        Id::ToggleGroup(app.clone()),
                    ));
                    self.hits.push((
                        clear_right_log - clear_w_log - 8.0,
                        row_mid - 16.0,
                        clear_w_log + 16.0,
                        32.0,
                        Id::ClearGroup(app.clone()),
                    ));
                }
                ListEntry::CollapsedStack { app, top: row, extra } => {
                    // 100% opaque luminance-stepped cards (zero alpha bleed-through!):
                    // upper card cleanly occludes lower peek strips so depth reads
                    // crisply like macOS/iOS notification stacks.
                    let light = self.palette.ink == Ink::Dark;
                    let (card_bg, card_border, peek_bg_1, peek_border_1, peek_bg_2, peek_border_2) =
                        if light {
                            (
                                rgba(246, 247, 249, 255),
                                rgba(0, 0, 0, 18),
                                rgba(226, 229, 234, 255),
                                rgba(0, 0, 0, 16),
                                rgba(207, 212, 220, 255),
                                rgba(0, 0, 0, 14),
                            )
                        } else {
                            (
                                rgba(43, 46, 54, 255),
                                rgba(255, 255, 255, 24),
                                rgba(33, 36, 43, 255),
                                rgba(255, 255, 255, 16),
                                rgba(24, 27, 33, 255),
                                rgba(255, 255, 255, 12),
                            )
                        };
                    // Back-most card (level 2): tucked below level 1
                    let peek2 = self.rounded_bordered(
                        self.px(WIDTH - 52.0),
                        self.px(16.0),
                        self.px(9.0),
                        peek_bg_2,
                        peek_border_2,
                    )?;
                    peek2.SetOffset(Vector3::new(self.px(26.0), self.px(top + CARD_H - 5.0), 0.0))?;
                    content.Children()?.InsertAtTop(&peek2)?;
                    // Middle card (level 1): tucked below top card
                    let peek1 = self.rounded_bordered(
                        self.px(WIDTH - 36.0),
                        self.px(16.0),
                        self.px(10.0),
                        peek_bg_1,
                        peek_border_1,
                    )?;
                    peek1.SetOffset(Vector3::new(self.px(18.0), self.px(top + CARD_H - 10.0), 0.0))?;
                    content.Children()?.InsertAtTop(&peek1)?;

                    let surface = self.rounded_bordered(
                        self.px(WIDTH - 20.0),
                        self.px(CARD_H),
                        self.px(13.0),
                        card_bg,
                        card_border,
                    )?;
                    surface.SetOffset(Vector3::new(self.px(10.0), self.px(top), 0.0))?;
                    content.Children()?.InsertAtTop(&surface)?;

                    let plate = self.rounded(
                        self.px(WIDTH - 20.0),
                        self.px(CARD_H),
                        self.px(13.0),
                        self.palette.hover,
                    )?;
                    plate.SetOffset(Vector3::new(self.px(10.0), self.px(top), 0.0))?;
                    plate.SetIsVisible(false)?;
                    content.Children()?.InsertAtTop(&plate)?;
                    self.plates.push(plate);

                    let meta = format!("{}  ·  还有 {} 条", row.app, extra);
                    let app_b = gfx.text_brush_colored(&meta, self.scale, MICRO, Weight::Semibold, self.palette.sub)?;
                    put(&c, &content, &app_b, self.px(PAD + 8.0), self.px(top + 10.0))?;
                    self._labels.push(app_b);

                    let age = ago(row.created);
                    if !age.is_empty() {
                        let age_b = gfx.text_brush_colored(&age, self.scale, MICRO, Weight::Regular, self.palette.sub)?;
                        put_right(&c, &content, &age_b, self.width - self.px(PAD + 8.0), self.px(top + 17.0))?;
                        self._labels.push(age_b);
                    }

                    let title = gfx.text_brush_fitted(
                        &row.title,
                        self.scale,
                        CAPTION,
                        true,
                        ink,
                        self.px(WIDTH - PAD * 2.0 - 16.0),
                    )?;
                    put(&c, &content, &title, self.px(PAD + 8.0), self.px(top + 28.0))?;
                    self._labels.push(title);

                    if !row.body.trim().is_empty() {
                        let body = gfx.text_brush_fitted(
                            &row.body.replace(['\n', '\r', '\t'], " "),
                            self.scale,
                            MICRO,
                            false,
                            ink,
                            self.px(WIDTH - PAD * 2.0 - 16.0),
                        )?;
                        put(&c, &content, &body, self.px(PAD + 8.0), self.px(top + 48.0))?;
                        self._labels.push(body);
                    }
                    self.hits.push((10.0, top, WIDTH - 20.0, CARD_H + 12.0, Id::ToggleGroup(app.clone())));
                }
                ListEntry::Single(row) => {
                    let light = self.palette.ink == Ink::Dark;
                    let (card_bg, card_border) = if light {
                        (rgba(246, 247, 249, 255), rgba(0, 0, 0, 18))
                    } else {
                        (rgba(43, 46, 54, 255), rgba(255, 255, 255, 24))
                    };
                    let card_group = c.CreateContainerVisual()?;
                    card_group.SetSize(Vector2::new(self.width, self.px(CARD_H)))?;
                    card_group.SetOffset(Vector3::new(0.0, self.px(top), 0.0))?;
                    let card_layers = card_group.Children()?;

                    let surface = self.rounded_bordered(
                        self.px(WIDTH - 20.0),
                        self.px(CARD_H),
                        self.px(13.0),
                        card_bg,
                        card_border,
                    )?;
                    surface.SetOffset(Vector3::new(self.px(10.0), 0.0, 0.0))?;
                    card_layers.InsertAtTop(&surface)?;

                    let plate = self.rounded(
                        self.px(WIDTH - 20.0),
                        self.px(CARD_H),
                        self.px(13.0),
                        self.palette.hover,
                    )?;
                    plate.SetOffset(Vector3::new(self.px(10.0), 0.0, 0.0))?;
                    plate.SetIsVisible(false)?;
                    card_layers.InsertAtTop(&plate)?;
                    self.plates.push(plate);

                    let meta = format!("{}  {}", row.app, ago(row.created));
                    let app_b = gfx.text_brush_colored(&meta, self.scale, MICRO, Weight::Semibold, self.palette.sub)?;
                    put(&c, &card_group, &app_b, self.px(PAD + 8.0), self.px(10.0))?;
                    self._labels.push(app_b);

                    let title = gfx.text_brush_fitted(
                        &row.title,
                        self.scale,
                        CAPTION,
                        true,
                        ink,
                        self.px(WIDTH - PAD * 2.0 - 30.0),
                    )?;
                    put(&c, &card_group, &title, self.px(PAD + 8.0), self.px(28.0))?;
                    self._labels.push(title);

                    if !row.body.trim().is_empty() {
                        let body = gfx.text_brush_fitted(
                            &row.body.replace(['\n', '\r', '\t'], " "),
                            self.scale,
                            MICRO,
                            false,
                            ink,
                            self.px(WIDTH - PAD * 2.0 - 16.0),
                        )?;
                        put(&c, &card_group, &body, self.px(PAD + 8.0), self.px(48.0))?;
                        self._labels.push(body);
                    }
                    let close = gfx.text_brush_colored("×", self.scale, CAPTION, Weight::Bold, self.palette.sub)?;
                    put_right(&c, &card_group, &close, self.width - self.px(PAD + 8.0), self.px(17.0))?;
                    self._labels.push(close);
                    content.Children()?.InsertAtTop(&card_group)?;

                    // Smooth slide-down + fade-in entrance when this app's stack was just expanded
                    let app_key = if row.app.is_empty() { "通知" } else { row.app.as_str() };
                    if system::motion_enabled()
                        && self.just_toggled_app.as_deref() == Some(app_key)
                    {
                        let _ = animate_card_expand(&c, &card_group, self.px(top), self.px(14.0));
                    }

                    // Body click opens/focuses the app; `×` corner hit is pushed AFTER so
                    // `.rev().find()` matches dismiss first without launching.
                    self.hits.push((
                        10.0,
                        top,
                        WIDTH - 20.0,
                        CARD_H,
                        Id::OpenApp {
                            id: row.id,
                            app: row.app.clone(),
                            app_id: row.app_id.clone(),
                        },
                    ));
                    self.hits.push((
                        WIDTH - PAD - 24.0,
                        top + 4.0,
                        28.0,
                        28.0,
                        Id::DismissId(row.id),
                    ));
                }
            }
        }
        Ok(())
    }

    fn draw_footer(&mut self, gfx: &Gfx, top: f32) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        let ink = self.palette.ink;
        let label = gfx.text_brush_weighted(
            strings::text().notifications_settings,
            self.scale,
            CAPTION,
            Weight::Regular,
            ink,
        )?;
        put(
            &c,
            &content,
            &label,
            self.px(PAD),
            self.px(top + (FOOT_H - 14.0) / 2.0),
        )?;
        self._labels.push(label);
        let chevron = gfx.symbol_brush(symbol::DISCLOSURE_B, self.px(12.0) as u32)?;
        put_centered(
            &c,
            &content,
            &chevron,
            self.width - self.px(PAD + 3.0),
            self.px(top + FOOT_H / 2.0),
        )?;
        self._labels.push(chevron);
        self.hits.push((0.0, top, WIDTH, FOOT_H, Id::Settings));
        Ok(())
    }

    fn divider(&mut self, at: f32) -> Result<()> {
        let content = self.content.clone();
        let rule = self.rounded(self.px(WIDTH - 24.0), 1.0, 0.5, self.palette.rail)?;
        rule.SetOffset(Vector3::new(self.px(12.0), self.px(at), 0.0))?;
        content.Children()?.InsertAtTop(&rule)?;
        Ok(())
    }

    fn rounded(&self, width: f32, height: f32, radius: f32, fill: Color) -> Result<ShapeVisual> {
        let c = &self.compositor;
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(Vector2::new(width, height))?;
        geometry.SetCornerRadius(Vector2::new(radius, radius))?;
        let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
        sprite.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(width, height))?;
        visual.Shapes()?.Append(&sprite)?;
        Ok(visual)
    }

    fn rounded_bordered(
        &self,
        width: f32,
        height: f32,
        radius: f32,
        fill: Color,
        stroke: Color,
    ) -> Result<ShapeVisual> {
        let c = &self.compositor;
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetOffset(Vector2::new(0.5, 0.5))?;
        geometry.SetSize(Vector2::new((width - 1.0).max(1.0), (height - 1.0).max(1.0)))?;
        geometry.SetCornerRadius(Vector2::new(radius, radius))?;
        let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
        sprite.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
        sprite.SetStrokeBrush(&c.CreateColorBrushWithColor(stroke)?)?;
        sprite.SetStrokeThickness(1.0)?;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(width, height))?;
        visual.Shapes()?.Append(&sprite)?;
        Ok(visual)
    }

    /* ------------------------------------------------------------- window */

    /// Screen position the sheet is placed at. Read before the window shows, so
    /// the glass can photograph exactly the rectangle it will cover.
    fn origin(&self) -> (i32, i32) {
        let w = self.width as i32;
        let margin = self.px(8.0) as i32;
        let left = if self.anchor == 0 {
            self.screen.right - w - margin
        } else {
            (self.anchor - w / 2).clamp(self.screen.left + margin, self.screen.right - w - margin)
        };
        (left, self.screen.top + (BAR_DROP * self.scale).round() as i32)
    }

    fn place(&mut self, show: bool) -> Result<()> {
        let w = self.width as i32;
        let h = self.height as i32;
        let (left, top) = self.origin();
        // SAFETY: our own window; only its rectangle changes and it is not
        // activated — this is a flyout, not a dialog.
        unsafe {
            let flags = if show {
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW
            } else {
                SWP_NOACTIVATE | SWP_NOZORDER
            };
            let _ = SetWindowPos(self.hwnd, None, left, top, w, h, flags);
        }
        Ok(())
    }

    fn show(&mut self, gfx: &Gfx, anchor: i32) -> Result<()> {
        self.anchor = anchor;
        self.read_state();
        self.rebuild(gfx)?;
        self.closing = false;
        self.clock.restart();
        self.root.SetOpacity(0.0)?;
        self.root.SetIsVisible(true)?;
        // The glass: what is behind the sheet, taken while the window is still
        // hidden. A window that is still fading out would be photographed into
        // its own picture, and every later open would show that copy again.
        if let Some(plate) = &self.plate {
            let (x, y) = self.origin();
            if !self.on_screen()
                && let Some(shot) =
                    crate::backdrop::capture(x, y, self.width as i32, self.height as i32)
            {
                let brush = gfx.picture_brush(&shot, self.width as u32, self.height as u32)?;
                plate.SetSize(Vector2::new(self.width, self.height))?;
                plate.SetBrush(&brush)?;
                plate.SetIsVisible(true)?;
                self._plate_brush = Some(brush);
            }
        }
        self.card.SetIsVisible(true)?;
        self.place(true)?;
        self.shown_at = Instant::now();
        self.left_down = left_button_down();
        self.watch_ticks = 0;
        // SAFETY: timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
        }
        Ok(())
    }

    fn hide(&mut self) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        self.closing = true;
        self.clock.hide();
        // The clock button in the bar keeps a "selected" chip while this list
        // is up; closing it here never goes through the bar.
        crate::menubar::note_card_closed(crate::menubar::CHIP_NOTIFICATIONS);
        // SAFETY: timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
        }
        Ok(())
    }

    /// Re-reads the store; rebuilds only when the list actually changed, so an
    /// idle sheet is not a stream of text layouts.
    fn refresh(&mut self, gfx: &Gfx) -> Result<()> {
        self.read_state();
        let now: Vec<(u32, String, String)> = self
            .rows
            .iter()
            .map(|row| (row.id, row.title.clone(), row.body.clone()))
            .collect();
        if now == self.drawn && self.drawn_access == Some(std::mem::discriminant(&self.access)) {
            return Ok(());
        }
        self.drawn_access = Some(std::mem::discriminant(&self.access));
        self.rebuild(gfx)?;
        if !self.clock.settled() {
            self.root.SetOpacity(self.clock.value())?;
        }
        Ok(())
    }

    fn animate(&mut self) -> Result<()> {
        let now = Instant::now();
        let dt = (now - self.last_anim).as_secs_f32().clamp(0.004, 0.04);
        self.last_anim = now;
        let instant = !system::motion_enabled();
        let zeta = if crate::effects::tier() == crate::effects::Tier::Lite {
            1.0
        } else {
            0.86
        };
        let height_moving = self.height_spring.step(dt, 22.0, zeta, instant);
        let cur_h = self.height_spring.value.round().max(1.0);
        if (cur_h - self.height).abs() >= 0.5 {
            self.height = cur_h;
            let size = Vector2::new(self.width, self.height);
            self.root.SetSize(size)?;
            self.card.SetSize(size)?;
            self.card_geometry.SetSize(size)?;
            self.place(false)?;
        }

        let value = self.clock.advance();
        self.root.SetOpacity(value)?;
        self.root.SetOffset(Vector3::new(
            0.0,
            ((1.0 - value) * -6.0 * self.scale).round(),
            0.0,
        ))?;
        if self.closing && value < 0.04 {
            // The last frame worth looking at: the glass goes with the window,
            // so no plate outlives the content.
            self.card.SetIsVisible(false)?;
            self.root.SetIsVisible(false)?;
            // SAFETY: timer and window are ours.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        if (self.clock.settled() && !height_moving) || self.closing {
            if self.closing {
                return Ok(());
            }
            if self.watch_ticks == 0 {
                // SAFETY: timer on our own window.
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER, WATCH_MS, None);
                }
            }
            self.watch_ticks += 1;
            if self.watch_ticks.is_multiple_of(POLL_TICKS) {
                crate::app::with_gfx(|gfx| {
                    let _ = self.refresh(gfx);
                });
            }
            self.watch_outside_click()?;
        }
        Ok(())
    }

    fn watch_outside_click(&mut self) -> Result<()> {
        let down = left_button_down();
        let pressed = down && !self.left_down;
        self.left_down = down;
        if !pressed || self.shown_at.elapsed().as_millis() < 150 {
            return Ok(());
        }
        let mut point = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: both read state of this machine; the window is ours.
        unsafe {
            let _ = GetCursorPos(&raw mut point);
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        let outside = point.x < rect.left
            || point.x >= rect.right
            || point.y < rect.top
            || point.y >= rect.bottom;
        // A press on the menu bar belongs to the bar's own button, which is
        // what closes this card (§5.5.1 #8).
        if outside && !crate::menubar::bar_contains(point) {
            self.hide()?;
        }
        Ok(())
    }

    /* --------------------------------------------------------------- input */

    fn press(&mut self, gfx: &Gfx, x: f32, y: f32) -> Option<&'static str> {
        let (lx, ly) = (x / self.scale, y / self.scale);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(hx, hy, hw, hh, _)| lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh)
            .map(|(_, _, _, _, id)| id.clone());
        match hit {
            Some(Id::ClearAll) => {
                for row in &self.rows {
                    notifications::remove(row.id);
                }
                self.expanded_apps.clear();
                self.scroll_row = 0;
                let _ = self.refresh(gfx);
                None
            }
            Some(Id::DismissId(id)) => {
                notifications::remove(id);
                let _ = self.refresh(gfx);
                None
            }
            Some(Id::OpenApp { id, app, app_id }) => {
                notifications::remove(id);
                let _ = self.hide();
                std::thread::spawn(move || {
                    focus_or_launch_notification_app(&app, &app_id);
                });
                None
            }
            Some(Id::ToggleGroup(app)) => {
                if !self.expanded_apps.remove(&app) {
                    self.expanded_apps.insert(app.clone());
                    self.just_toggled_app = Some(app);
                }
                self.watch_ticks = 0;
                let _ = self.rebuild(gfx);
                None
            }
            Some(Id::ClearGroup(app)) => {
                for row in &self.rows {
                    let key = if row.app.is_empty() { "通知" } else { row.app.as_str() };
                    if key == app {
                        notifications::remove(row.id);
                    }
                }
                self.expanded_apps.remove(&app);
                let _ = self.refresh(gfx);
                None
            }
            Some(Id::RequestAccess) => {
                std::thread::spawn(|| {
                    let _ = notifications::request_access();
                });
                None
            }
            Some(Id::Settings) => {
                let _ = self.hide();
                Some(NOTIFICATION_PAGE)
            }
            None => None,
        }
    }

    fn hover(&mut self, x: f32, y: f32) -> Result<()> {
        let (lx, ly) = (x / self.scale, y / self.scale);
        let row = self.hits.iter().enumerate().rev().find_map(|(pos, (hx, hy, hw, hh, id))| {
            match id {
                Id::DismissId(_) | Id::OpenApp { .. } | Id::ToggleGroup(_)
                    if lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh =>
                {
                    let slot = ((ly - LIST_TOP) / ROW).floor().max(0.0) as usize;
                    let _ = pos;
                    Some(slot)
                }
                _ => None,
            }
        });
        if row == self.hover {
            return Ok(());
        }
        self.hover = row;
        for (index, plate) in self.plates.iter().enumerate() {
            plate.SetIsVisible(Some(index) == row)?;
        }
        Ok(())
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: our own window, destroyed once.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Windows' page for notification permissions and per-app settings.
const NOTIFICATION_PAGE: &str = "ms-settings:notifications";

/// Compact age: a flyout has one line for "who" and "when".
fn ago(created: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_secs() as i64)
        .unwrap_or(0);
    if created <= 0 || now <= created {
        return String::new();
    }
    let seconds = now - created;
    if seconds < 60 {
        return String::new();
    }
    if seconds < 3600 {
        return format!("{}m", seconds / 60);
    }
    if seconds < 86_400 {
        return format!("{}h", seconds / 3600);
    }
    format!("{}d", seconds / 86_400)
}

/* ------------------------------------------------------------------ wndproc */

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        OPEN => {
            let anchor = w.0 as i32;
            crate::app::with_gfx(|gfx| {
                PANEL.with(|cell| {
                    if let Ok(mut panel) = cell.try_borrow_mut()
                        && let Some(panel) = panel.as_mut()
                    {
                        if panel.closing || panel.clock.value() <= 0.05 {
                            let _ = panel.show(gfx, anchor);
                        } else {
                            let _ = panel.refresh(gfx);
                        }
                    }
                });
            });
        }
        WM_LBUTTONDOWN => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut open_uri = None;
            crate::app::with_gfx(|gfx| {
                PANEL.with(|cell| {
                    if let Ok(mut panel) = cell.try_borrow_mut()
                        && let Some(panel) = panel.as_mut()
                    {
                        open_uri = panel.press(gfx, x, y);
                    }
                });
            });
            if let Some(uri) = open_uri {
                std::thread::spawn(move || {
                    let _ = launcher::open(uri);
                });
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) as i16) as i32;
            crate::app::with_gfx(|gfx| {
                PANEL.with(|cell| {
                    if let Ok(mut panel) = cell.try_borrow_mut()
                        && let Some(panel) = panel.as_mut()
                    {
                        if delta < 0 {
                            panel.scroll_row = panel.scroll_row.saturating_add(1);
                        } else if delta > 0 {
                            panel.scroll_row = panel.scroll_row.saturating_sub(1);
                        }
                        let _ = panel.rebuild(gfx);
                    }
                });
            });
        }
        WM_MOUSEMOVE => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            PANEL.with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut()
                    && let Some(panel) = panel.as_mut()
                {
                    let _ = panel.hover(x, y);
                }
            });
        }
        WM_TIMER if w.0 == TIMER => {
            PANEL.with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut()
                    && let Some(panel) = panel.as_mut()
                {
                    let _ = panel.animate();
                }
            });
        }
        WM_CLOSE => {
            // The list fades like the other two cards and tells the clock its
            // chip is done; hiding the window on the spot left that chip lit.
            PANEL.with(|cell| {
                if let Ok(mut panel) = cell.try_borrow_mut()
                    && let Some(panel) = panel.as_mut()
                {
                    let _ = panel.hide();
                }
            });
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

/* ------------------------------------------------------------------ helpers */

fn left_button_down() -> bool {
    // SAFETY: a query of the current button state; no window handles involved.
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000 != 0 }
}

fn sprite(c: &Compositor, item: &LabelBrush) -> Result<SpriteVisual> {
    let visual = c.CreateSpriteVisual()?;
    visual.SetSize(Vector2::new(item.width, item.height))?;
    visual.SetBrush(&item.brush)?;
    Ok(visual)
}

fn put(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    x: f32,
    y: f32,
) -> Result<SpriteVisual> {
    let visual = sprite(c, item)?;
    visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    layer.Children()?.InsertAtTop(&visual)?;
    Ok(visual)
}

fn put_centered(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    cx: f32,
    cy: f32,
) -> Result<SpriteVisual> {
    put(c, layer, item, cx - item.width / 2.0, cy - item.height / 2.0)
}

fn put_right(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    right: f32,
    cy: f32,
) -> Result<SpriteVisual> {
    put(c, layer, item, right.round() - item.width, cy - item.height / 2.0)
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

/// Animates an expanded notification card sliding smoothly into its slot with
/// a crisp opacity fade (220ms cubic ease-out, GPU-driven via DirectComposition).
fn animate_card_expand(
    c: &Compositor,
    visual: &ContainerVisual,
    target_y: f32,
    slide_px: f32,
) -> Result<()> {
    let easing = c.CreateCubicBezierEasingFunction(
        Vector2::new(0.22, 1.0),
        Vector2::new(0.36, 1.0),
    )?;
    let duration = TimeSpan {
        Duration: 220 * 10_000,
    };

    let offset_anim = c.CreateVector3KeyFrameAnimation()?;
    offset_anim.SetDuration(duration)?;
    offset_anim.InsertKeyFrame(0.0, Vector3::new(0.0, target_y - slide_px, 0.0))?;
    offset_anim.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(0.0, target_y, 0.0), &easing)?;
    visual.StartAnimation(h!("Offset"), &offset_anim)?;

    let opacity_anim = c.CreateScalarKeyFrameAnimation()?;
    opacity_anim.SetDuration(duration)?;
    opacity_anim.InsertKeyFrame(0.0, 0.0)?;
    opacity_anim.InsertKeyFrameWithEasingFunction(1.0, 1.0, &easing)?;
    visual.StartAnimation(h!("Opacity"), &opacity_anim)?;
    Ok(())
}

/// Focuses an existing top-level window belonging to the notification's app,
/// or launches the app via AUMID / Start Menu shortcut if no window is open.
fn focus_or_launch_notification_app(app: &str, app_id: &str) {
    let mut hints: Vec<String> = Vec::new();
    let app_trim = app.trim();
    if !app_trim.is_empty() {
        hints.push(app_trim.to_ascii_lowercase());
    }
    let id_trim = app_id.trim();
    if !id_trim.is_empty() {
        // Extract meaningful token from AUMIDs like `Microsoft.ScreenSketch_8wekyb3d8bbwe!App`
        // or `com.squirrel.Antigravity.Antigravity` or `C:\...\WeChat.exe`.
        let stem = id_trim
            .rsplit(['\\', '/', '!'])
            .next()
            .unwrap_or(id_trim);
        if stem.len() >= 3 && !stem.eq_ignore_ascii_case("app") {
            let clean = stem.strip_suffix(".exe").unwrap_or(stem);
            hints.push(clean.to_ascii_lowercase());
        }
        if let Some(pkg) = id_trim.split(['_', '!']).next() {
            let tail = pkg.rsplit('.').next().unwrap_or(pkg);
            if tail.len() >= 3 {
                hints.push(tail.to_ascii_lowercase());
            }
        }
    }

    if !hints.is_empty() && try_focus_window_matching(&hints) {
        return;
    }

    // Fallback 1: WinRT / COM ApplicationActivationManager via AUMID.
    if !id_trim.is_empty() {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
        };
        // SAFETY: Worker thread created specifically for this launch.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let activated = muelle_shell::open::activate_app(id_trim, "").is_ok();
        if com.is_ok() {
            // SAFETY: Balances `CoInitializeEx` above.
            unsafe { CoUninitialize() };
        }
        if activated {
            return;
        }
    }

    // Fallback 2: Find matching Start Menu shortcut by display name.
    if !app_trim.is_empty()
        && let Some(lnk) = find_start_menu_shortcut(app_trim)
    {
        let _ = muelle_shell::open::open(&lnk);
    }
}

fn try_focus_window_matching(hints: &[String]) -> bool {
    struct SearchCtx<'a> {
        hints: &'a [String],
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut SearchCtx<'_>) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect).is_err() }
            || (rect.right - rect.left) < 40
            || (rect.bottom - rect.top) < 40
        {
            return BOOL(1);
        }

        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let exe_low = crate::island::process_exe_name(pid)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let exe_stem = exe_low.strip_suffix(".exe").unwrap_or(&exe_low);

        let mut title_buf = [0u16; 256];
        let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) } as usize;
        let title_low = String::from_utf16_lossy(&title_buf[..title_len]).to_ascii_lowercase();

        let matched = ctx.hints.iter().any(|h| {
            (!exe_stem.is_empty() && (exe_stem == h || exe_stem.contains(h.as_str()) || h.contains(exe_stem)))
                || (h.chars().count() >= 2 && !title_low.is_empty() && title_low.contains(h.as_str()))
        });
        if matched {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = SearchCtx { hints, found: None };
    // SAFETY: Synchronous enumeration with valid stack context pointer.
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&raw mut ctx as isize));
    }
    if let Some(hwnd) = ctx.found {
        // SAFETY: Restoring and focusing the matched application window.
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return true;
    }
    false
}

fn find_start_menu_shortcut(app_name: &str) -> Option<std::path::PathBuf> {
    let target = app_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    let mut roots = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(
            std::path::PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(progdata) = std::env::var_os("PROGRAMDATA") {
        roots.push(
            std::path::PathBuf::from(progdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }

    let mut stack = roots;
    let mut depth_guard = 0usize;
    while let Some(dir) = stack.pop() {
        depth_guard += 1;
        if depth_guard > 200 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                let stem_low = stem.to_ascii_lowercase();
                if stem_low == target || stem_low.contains(&target) {
                    return Some(path);
                }
            }
        }
    }
    None
}
