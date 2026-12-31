//! Real-time macOS-style notification banner HUD (`WinovaNotifBanner`).
//!
//! Replaces Explorer's toast renderer (which never draws when Explorer is gone).
//! Up to 3 banners stack top-right below the MenuBar, fade/slide in with the
//! shell's `motion::omega::PANEL` spring, pause auto-dismiss while hovered,
//! and stay completely silent during Focus/DND or fullscreen apps.

use std::{
    cell::RefCell,
    collections::HashSet,
    sync::atomic::{AtomicIsize, Ordering},
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_shell::{notifications, system::primary_monitor};
use muelle_ui::SHEET_RADIUS;
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionRoundedRectangleGeometry, Compositor, ContainerVisual,
            Desktop::DesktopWindowTarget, ShapeVisual, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                IDC_ARROW, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow,
                WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    panel_clock::PanelClock,
    scene::Theme,
    type_scale::{CAPTION, MICRO},
    window_frame,
};

const WIDTH: f32 = 336.0;
const CARD_H: f32 = 76.0;
const GAP: f32 = 8.0;
const PAD: f32 = 14.0;
const MARGIN: f32 = 12.0;
const BAR_DROP: f32 = 28.0 + 8.0;
const MAX_BANNERS: usize = 3;
const LIFETIME: Duration = Duration::from_secs(5);
const TIMER_TICK: usize = 1;
const FRAME_MS: u32 = 16;

const WM_CHECK_NEW: u32 = 0x8000 + 88;
const WM_MOUSELEAVE: u32 = 0x02A3;

thread_local! {
    static BANNER: RefCell<Option<BannerHost>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

struct ActiveBanner {
    item: notifications::Summary,
    shown_at: Instant,
    clock: PanelClock,
    closing: bool,
}

struct BannerHost {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    scale: f32,
    screen: RECT,
    light: bool,
    host_backdrop: bool,
    seen_ids: HashSet<u32>,
    items: Vec<ActiveBanner>,
    hover_index: Option<usize>,
    _labels: Vec<LabelBrush>,
}

pub fn start(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    let host = BannerHost::new(gfx, theme)?;
    WINDOW.store(host.hwnd.0 as isize, Ordering::Release);
    BANNER.with(|cell| *cell.borrow_mut() = Some(host));
    Ok(())
}

pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    let dropped = BANNER.with(|cell| cell.borrow_mut().take());
    drop(dropped);
}

pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    start(gfx, theme)
}

/// Checks the system notification store for newly arrived toasts and shows
/// banners unless Focus/DND or a fullscreen app is active.
pub fn notify_changed() {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_CHECK_NEW,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Pushes a synthetic banner directly (used by tests/previews and internal
/// Winova alerts).
#[allow(dead_code)]
pub fn push(item: notifications::Summary) {
    BANNER.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let Some(host) = slot.as_mut()
        {
            host.enqueue(item);
        }
    });
}

impl BannerHost {
    fn new(gfx: &Gfx, theme: &Theme) -> Result<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaNotifBanner");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(banner_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova Notification Banner"),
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
            |m| m.screen,
        );
        let scale = monitor
            .map_or(1.0, |m| m.scale)
            .max(unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0)
            .max(1.0);
        let root = c.CreateContainerVisual()?;
        root.SetIsVisible(false)?;
        target.SetRoot(&root)?;

        // Seed seen IDs so existing old notifications don't burst on startup.
        let seen_ids: HashSet<u32> = notifications::list().into_iter().map(|n| n.id).collect();
        Ok(Self {
            hwnd,
            _target: target,
            compositor: c,
            root,
            scale,
            screen,
            light: theme.light,
            host_backdrop,
            seen_ids,
            items: Vec::new(),
            hover_index: None,
            _labels: Vec::new(),
        })
    }

    fn px(&self, v: f32) -> f32 {
        (v * self.scale).round()
    }

    fn check_new(&mut self) {
        let list = notifications::list();
        let quiet = crate::control_center::focus_active() || crate::hud::fullscreen_app();
        for item in list {
            if self.seen_ids.insert(item.id) {
                // Mirror supported AI agent notifications (Antigravity / WorkBuddy /
                // Claude Code / Codex / OpenCode) straight into the Dynamic Island.
                if let Some(tool) =
                    winova_island_ipc::AgentTool::detect_from_app(&item.app, &item.app_id, &item.title)
                {
                    let combined = format!("{} {}", item.title, item.body).to_ascii_lowercase();
                    let waiting = combined.contains("confirm")
                        || combined.contains("approve")
                        || combined.contains("permission")
                        || combined.contains("确认")
                        || combined.contains("审批")
                        || combined.contains("允许");
                    crate::island::push_event(winova_island_ipc::IslandEvent::AgentState {
                        tool,
                        state: if waiting {
                            winova_island_ipc::AgentRunState::Waiting
                        } else {
                            winova_island_ipc::AgentRunState::Done
                        },
                        title: item.title.clone(),
                        subtitle: item.body.clone(),
                        window_hint: (!item.app.is_empty()).then(|| item.app.clone()),
                        artifact_path: None,
                    });
                }
                if !quiet {
                    self.enqueue(item);
                }
            }
        }
    }

    fn enqueue(&mut self, item: notifications::Summary) {
        if self.items.len() >= MAX_BANNERS {
            self.items.remove(0);
        }
        let mut clock = PanelClock::new(muelle_core::motion::omega::PANEL);
        clock.restart();
        self.items.push(ActiveBanner {
            item,
            shown_at: Instant::now(),
            clock,
            closing: false,
        });
        crate::app::with_gfx(|gfx| {
            let _ = self.rebuild(gfx);
        });
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_TICK, FRAME_MS, None);
        }
    }

    fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.root.Children()?.RemoveAll()?;
        self._labels.clear();
        if self.items.is_empty() {
            self.root.SetIsVisible(false)?;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_TICK);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let count = self.items.len();
        let w = self.px(WIDTH);
        let h = self.px(count as f32 * CARD_H + count.saturating_sub(1) as f32 * GAP);
        let x = self.screen.right - w as i32 - self.px(MARGIN) as i32;
        let y = self.screen.top + self.px(BAR_DROP) as i32;
        self.root.SetSize(Vector2::new(w, h))?;
        self.root.SetIsVisible(true)?;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }

        let c = self.compositor.clone();
        let ink = if self.light { Ink::Dark } else { Ink::Light };
        let sub = if self.light {
            Color { A: 255, R: 86, G: 94, B: 104 }
        } else {
            Color { A: 255, R: 182, G: 189, B: 198 }
        };
        let glass_color = crate::glass::tint(crate::glass::Tone::of(!self.light));
        let radius = self.px(SHEET_RADIUS);

        for (i, banner) in self.items.iter().enumerate() {
            let top = self.px(i as f32 * (CARD_H + GAP));
            let card_h = self.px(CARD_H);
            let card = c.CreateContainerVisual()?;
            card.SetSize(Vector2::new(w, card_h))?;
            let progress = banner.clock.value();
            card.SetOpacity(progress.clamp(0.0, 1.0))?;
            card.SetOffset(Vector3::new(((1.0 - progress) * self.px(24.0)).round(), top, 0.0))?;

            let geo: CompositionRoundedRectangleGeometry = c.CreateRoundedRectangleGeometry()?;
            geo.SetSize(Vector2::new(w, card_h))?;
            geo.SetCornerRadius(Vector2::new(radius, radius))?;

            let theme = Theme::for_config(self.light, self.host_backdrop);
            let fill = theme.card_fill(gfx, &geo)?;
            fill.SetSize(Vector2::new(w, card_h))?;
            card.Children()?.InsertAtTop(&fill)?;

            let shape = c.CreateSpriteShapeWithGeometry(&geo)?;
            shape.SetStrokeBrush(&c.CreateColorBrushWithColor(Color {
                A: if self.light { 44 } else { 64 },
                R: 255,
                G: 255,
                B: 255,
            })?)?;
            shape.SetStrokeThickness(1.0)?;
            let bg_vis: ShapeVisual = c.CreateShapeVisual()?;
            bg_vis.SetSize(Vector2::new(w, card_h))?;
            bg_vis.Shapes()?.Append(&shape)?;
            card.Children()?.InsertAtTop(&bg_vis)?;

            let text_left = self.px(PAD);
            let app_line = if banner.item.app.is_empty() {
                "通知".to_string()
            } else {
                banner.item.app.clone()
            };
            let app_brush = gfx.text_brush_colored(&app_line, self.scale, MICRO, Weight::Semibold, sub)?;
            put(&c, &card, &app_brush, text_left, self.px(11.0))?;
            self._labels.push(app_brush);

            let title_brush = gfx.text_brush_fitted(
                &banner.item.title,
                self.scale,
                CAPTION,
                true,
                ink,
                w - self.px(PAD * 2.0 + 18.0),
            )?;
            put(&c, &card, &title_brush, text_left, self.px(28.0))?;
            self._labels.push(title_brush);

            if !banner.item.body.trim().is_empty() {
                let body_text = banner.item.body.replace(['\n', '\r', '\t'], " ");
                let body_brush = gfx.text_brush_fitted(
                    &body_text,
                    self.scale,
                    MICRO,
                    false,
                    ink,
                    w - self.px(PAD * 2.0),
                )?;
                put(&c, &card, &body_brush, text_left, self.px(48.0))?;
                self._labels.push(body_brush);
            }

            if self.hover_index == Some(i) {
                let x_brush = gfx.text_brush_colored("×", self.scale, CAPTION, Weight::Bold, sub)?;
                put(&c, &card, &x_brush, w - self.px(PAD) - x_brush.width, self.px(10.0))?;
                self._labels.push(x_brush);
            }

            self.root.Children()?.InsertAtTop(&card)?;
        }
        Ok(())
    }

    fn tick(&mut self) {
        let mut needs_rebuild = false;
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        let hovering_window = pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom;
        let new_hover = if hovering_window {
            let ly = (pt.y - rect.top) as f32 / self.scale;
            let idx = (ly / (CARD_H + GAP)).floor() as usize;
            (idx < self.items.len()).then_some(idx)
        } else {
            None
        };
        if new_hover != self.hover_index {
            self.hover_index = new_hover;
            needs_rebuild = true;
        }

        for (idx, b) in self.items.iter_mut().enumerate() {
            if !b.closing && self.hover_index != Some(idx) && b.shown_at.elapsed() >= LIFETIME {
                b.closing = true;
                b.clock.hide();
            }
            let prev = b.clock.value();
            let next = b.clock.advance();
            if (next - prev).abs() > 0.002 {
                needs_rebuild = true;
            }
        }
        let before = self.items.len();
        self.items.retain(|b| !(b.closing && b.clock.value() < 0.04));
        if self.items.len() != before {
            needs_rebuild = true;
        }
        if needs_rebuild {
            crate::app::with_gfx(|gfx| {
                let _ = self.rebuild(gfx);
            });
        }
    }

    fn click(&mut self, y: f32) {
        let ly = y / self.scale;
        let idx = (ly / (CARD_H + GAP)).floor() as usize;
        if idx < self.items.len() {
            self.items[idx].closing = true;
            self.items[idx].clock.hide();
        }
    }
}

fn put(c: &Compositor, layer: &ContainerVisual, brush: &LabelBrush, x: f32, y: f32) -> Result<()> {
    let v: SpriteVisual = c.CreateSpriteVisual()?;
    v.SetSize(Vector2::new(brush.width, brush.height))?;
    v.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    v.SetBrush(&brush.brush)?;
    layer.Children()?.InsertAtTop(&v)?;
    Ok(())
}

impl Drop for BannerHost {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_TICK);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn banner_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match msg {
        WM_CHECK_NEW => {
            BANNER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(host) = slot.as_mut()
                {
                    host.check_new();
                }
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_TICK => {
            BANNER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(host) = slot.as_mut()
                {
                    host.tick();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            BANNER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(host) = slot.as_mut()
                {
                    host.click(y);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
