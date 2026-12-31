//! The network flyout: what the menu bar's network glyph opens.
//!
//! One glass sheet, no modules. The top of the sheet says what is actually
//! carrying the traffic — a cable, a wireless network by name, or nothing —
//! because that is the question the glyph is asked. Under it is the Wi-Fi side:
//! the radio's switch, the visible networks, and a way into Windows' own
//! settings for everything this panel deliberately does not do.
//!
//! The sheet has to fit four different machines: ethernet with the radio on,
//! ethernet with it off, Wi-Fi, and offline. Only the first block changes
//! between them, so it is one row whose icon, name and subtitle are chosen by
//! the current connection rather than four layouts.
//!
//! Data comes from `muelle_shell::radios` (the WLAN service) and
//! `muelle_shell::status` (the connection profile Windows reports). Both are
//! cheap but blocking, so they are read when the sheet opens and on a slow
//! poll while it stays open — never per frame.

use crate::type_scale::{BODY, CAPTION, MICRO};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicIsize, Ordering},
    time::Instant,
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_ui::SHEET_RADIUS;

use crate::panel_clock::PanelClock;
use muelle_shell::{
    launcher,
    radios::{self, Networks, RadioPower, Radios},
    status::{self, Network},
    system::primary_monitor,
};
use windows::{
    Devices::Radios::RadioKind,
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
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                IDC_ARROW, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
                SW_HIDE,
                SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow,
                WM_CLOSE, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW,
                WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    scene::Theme,
    strings,
    symbols as symbol,
    window_frame,
};

/// Posted to our own window to re-read the radios from outside a message.
const REFRESH: u32 = 0x8000 + 76;
const TIMER: usize = 1;
/// The sheet is a menu: it wants to know about clicks outside, and the spring
/// wants frames. One timer does both, at this cadence while it animates and a
/// slower one once it has settled.
const FRAME_MS: u32 = 16;
const WATCH_MS: u32 = 60;
/// Below this much of the fade the sheet's content is no longer readable, so
/// its glass is dropped; the constant matches the volume card's.
const GHOST_OPACITY: f32 = 0.10;
/// How many watch ticks between two polls of the WLAN service (about 1.2 s).
const POLL_TICKS: u32 = 20;

// Sheet metrics in logical pixels at 96 DPI, the same numbers the control
// centre uses so the two read as one family.
const WIDTH: f32 = 300.0;
const PAD: f32 = 16.0;
const HEAD_H: f32 = 44.0;
const CURRENT_H: f32 = 46.0;
const ROW: f32 = 38.0;
const FOOT_H: f32 = 38.0;
const BOTTOM: f32 = 6.0;
/// Divider (1) plus the air under it.
const DIV: f32 = 8.0;
const LIST_TOP: f32 = HEAD_H + CURRENT_H + DIV;
const SWITCH_W: f32 = 34.0;
const SWITCH_H: f32 = 20.0;
/// Height of the menu bar this hangs under, plus a little air.
const BAR_DROP: f32 = 28.0 + 6.0;
/// At most this many networks are listed: the sheet keeps a known maximum
/// height, and the rest are one click away in Settings.
const MAX_ROWS: usize = 5;
/// Windows' own pages for the things this panel hands over.
const WIFI_PAGE: &str = "ms-settings:network-wifi";
const NETWORK_PAGE: &str = "ms-settings:network";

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

/// Rebuilds the sheet after a theme change: every brush on it carries the old
/// theme's ink.
pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    start(gfx, theme)
}

/// Opens the sheet under `anchor` (a screen x, the glyph that was clicked), or
/// closes it if it is already up.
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
        // SAFETY: Posts to our own live window; the payload carries no
        // references, and the anchor is a plain coordinate.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                REFRESH,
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

/// What a click can land on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Id {
    /// The Wi-Fi switch in the header.
    Radio,
    /// A network row, by index into `self.networks.list`.
    Join(usize),
    /// "Network settings…".
    Settings,
}

/// The parts of a network row that change under the pointer.
struct RowVisuals {
    plate: ShapeVisual,
    /// The lock, for a network that would need a password.
    lock: Option<SpriteVisual>,
    /// The accent "Connect" that takes the lock's place under the pointer.
    join: Option<SpriteVisual>,
}

struct Panel {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    /// Everything the sheet draws lives here and is rebuilt on state changes.
    content: ContainerVisual,
    card: ContainerVisual,
    card_geometry: CompositionRoundedRectangleGeometry,

    width: f32,
    height: f32,
    scale: f32,
    screen: RECT,
    palette: Palette,

    clock: PanelClock,
    closing: bool,
    /// Fallback desktop-picture sprite when native host backdrop is unavailable.
    plate: Option<SpriteVisual>,
    _plate_brush: Option<CompositionSurfaceBrush>,
    shown_at: Instant,
    left_down: bool,
    watch_ticks: u32,
    anchor: i32,

    radios: Radios,
    networks: Networks,
    connection: Network,

    rows: Vec<RowVisuals>,
    /// The saved profile of each listed network, so a click knows what to join.
    profiles: Vec<Option<String>>,
    hits: Vec<(f32, f32, f32, f32, Id)>,
    hover: Option<usize>,
    _labels: Vec<LabelBrush>,
}

#[derive(Clone, Copy)]
struct Palette {
    ink: Ink,
    accent: Color,
    sub: Color,
    hover: Color,
    rail: Color,
    off: Color,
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
                off: rgba(21, 24, 29, 26),
                dim: rgba(86, 94, 104, 255),
            }
        } else {
            Self {
                ink: Ink::Light,
                accent: rgb(76, 168, 255),
                sub: rgba(170, 177, 186, 255),
                hover: rgba(255, 255, 255, 23),
                rail: rgba(255, 255, 255, 56),
                off: rgba(255, 255, 255, 36),
                dim: rgba(170, 177, 186, 255),
            }
        }
    }
}

impl Panel {
    fn new(gfx: &Gfx, theme: &Theme) -> Result<Self> {
        let palette = Palette::of(theme.light);
        // SAFETY: A class and a window are created on this UI thread; the
        // window lives until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaNetwork");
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
                w!("Winova Network"),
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
        // The scale comes from the monitor, not from `GetDpiForWindow`: a
        // window that has only just been created and still sits at (0, 0) is
        // answered for whatever monitor that corner belongs to, and here that
        // was 96 DPI on a 144 DPI desktop — the sheet came out a third too
        // small next to the bar it hangs from.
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
            width,
            height,
            scale,
            screen,
            palette,
            clock: PanelClock::new(muelle_core::motion::omega::PANEL),
            closing: true,
            plate,
            _plate_brush: None,
            shown_at: Instant::now(),
            left_down: false,
            watch_ticks: 0,
            anchor: 0,
            radios: Radios::default(),
            networks: Networks::default(),
            connection: Network::Offline,
            rows: Vec::new(),
            profiles: Vec::new(),
            hits: Vec::new(),
            hover: None,
            _labels: Vec::new(),
        };
        panel.read_state();
        panel.rebuild(gfx)?;
        Ok(panel)
    }

    fn px(&self, value: f32) -> f32 {
        (value * self.scale).round()
    }

    /// Reads the three sources the sheet shows. Blocking, a few milliseconds.
    fn read_state(&mut self) {
        self.radios = radios::state().unwrap_or_default();
        self.connection = status::network();
        if let Some(mock) = mock_networks() {
            // Same convention as the file manager's state seeds: an env var,
            // read at open, for looking at states this machine cannot produce.
            self.radios.wifi = RadioPower::On;
            self.networks = mock;
            return;
        }
        // The list is only worth asking for when the radio is on: with it off
        // the service has nothing to scan with.
        self.networks = if self.radios.wifi.is_on() {
            radios::networks()
        } else {
            Networks::default()
        };
    }

    /// Whether this machine has a wireless radio to show at all. One without
    /// one still gets the Wi-Fi block, switched off and marked unavailable:
    /// an absent radio is a state of the machine, and a sheet that silently
    /// omits it leaves the reader wondering where Wi-Fi went.
    fn has_wifi(&self) -> bool {
        self.radios.wifi != RadioPower::Absent
    }

    /// How many list rows the current state shows.
    fn row_count(&self) -> usize {
        if !self.has_wifi() || !self.radios.wifi.is_on() {
            // One row that says why the list is empty, so the block never
            // collapses to blank space.
            return 1;
        }
        self.networks.list.len().min(MAX_ROWS)
    }

    /* ------------------------------------------------------------- drawing */

    fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.content.Children()?.RemoveAll()?;
        self._labels.clear();
        self.rows.clear();
        self.profiles.clear();
        self.hits.clear();
        self.hover = None;

        let rows = self.row_count();
        let list_bottom = LIST_TOP + rows as f32 * ROW;
        let foot_top = list_bottom + DIV;
        let height = ((foot_top + FOOT_H + BOTTOM) * self.scale).round();
        self.height = height;
        let size = Vector2::new(self.width, height);
        self.root.SetSize(size)?;
        self.content.SetSize(size)?;
        self.card.SetSize(size)?;
        self.card_geometry.SetSize(size)?;
        self.place(false)?;

        self.draw_header(gfx)?;
        self.draw_current(gfx)?;
        self.divider(LIST_TOP - DIV / 2.0)?;
        self.draw_list(gfx, rows)?;
        self.divider(foot_top - DIV / 2.0)?;
        self.draw_footer(gfx, foot_top)?;
        Ok(())
    }

    fn draw_header(&mut self, gfx: &Gfx) -> Result<()> {
        // The compositor and the layer are cloned (both are COM handles to the
        // same objects) so the rest of the function can read `self` freely
        // while it writes visuals into that layer.
        let c = self.compositor.clone();
        let content = self.content.clone();
        let ink = self.palette.ink;
        let title = gfx.text_brush_weighted(
            strings::text().network_title,
            self.scale,
            BODY,
            Weight::Regular,
            ink,
        )?;
        let (x, y) = (self.px(PAD), self.px(15.0));
        put(&c, &content, &title, x, y)?;
        self._labels.push(title);

        // The switch. It is the radio's state, not the connection's: a machine
        // on a cable still has a Wi-Fi radio to turn on or off. Without a radio
        // the switch is drawn in its off position, dimmed and inert, which says
        // "off" and "cannot be switched on" in one glance.
        let present = self.has_wifi();
        let on = present && self.radios.wifi.is_on();
        let w = self.px(SWITCH_W);
        let h = self.px(SWITCH_H);
        let left = self.width - self.px(PAD) - w;
        let top = self.px(13.0);
        let track = self.rounded(w, h, h / 2.0, if on { self.palette.accent } else { self.palette.rail })?;
        track.SetOffset(Vector3::new(left, top, 0.0))?;
        if !present {
            track.SetOpacity(0.45)?;
        }
        content.Children()?.InsertAtTop(&track)?;
        let knob_side = (h - self.px(4.0)).max(1.0);
        let knob = self.rounded(
            knob_side,
            knob_side,
            knob_side / 2.0,
            rgb(255, 255, 255),
        )?;
        let knob_x = if on {
            left + w - self.px(2.0) - knob_side
        } else {
            left + self.px(2.0)
        };
        knob.SetOffset(Vector3::new(knob_x, top + self.px(2.0), 0.0))?;
        if !present {
            knob.SetOpacity(0.45)?;
        }
        content.Children()?.InsertAtTop(&knob)?;
        if !present {
            return Ok(());
        }
        // A hit this small needs slop: the switch is 20 px tall in a 44 px row.
        // Hits are kept in logical pixels, like every other rectangle here.
        self.hits.push((
            WIDTH - PAD - SWITCH_W - 10.0,
            2.0,
            SWITCH_W + 20.0,
            HEAD_H - 4.0,
            Id::Radio,
        ));
        Ok(())
    }

    fn draw_current(&mut self, gfx: &Gfx) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        let (side, name, sub) = match (self.connection, self.radios.wifi.is_on()) {
            (Network::Ethernet, _) => (
                Glyph::Ethernet,
                strings::text().network_ethernet.to_owned(),
                strings::text().network_connected.to_owned(),
            ),
            (Network::Wifi { .. }, true) => (
                Glyph::Wifi,
                self.networks
                    .connected
                    .clone()
                    .unwrap_or_else(|| strings::text().control_center_no_network.to_owned()),
                strings::text().network_connected.to_owned(),
            ),
            _ => (
                Glyph::Off,
                strings::text().control_center_no_network.to_owned(),
                strings::text().network_no_internet.to_owned(),
            ),
        };
        let cx = self.px(PAD + 9.0);
        let cy = self.px(HEAD_H + CURRENT_H / 2.0);
        let glyph = self.glyph(gfx, side, 18.0, self.palette.ink)?;
        put_centered(&c, &content, &glyph, cx, cy)?;
        self._labels.push(glyph);

        let ink = self.palette.ink;
        let label = gfx.text_brush_fitted(
            &name,
            self.scale,
            CAPTION,
            false,
            ink,
            self.px(WIDTH - PAD - 30.0 - PAD),
        )?;
        put(
            &c,
            &content,
            &label,
            self.px(PAD + 30.0),
            self.px(HEAD_H + 9.0),
        )?;
        self._labels.push(label);
        let note = gfx.text_brush_colored(&sub, self.scale, MICRO, Weight::Regular, self.palette.sub)?;
        put(
            &c,
            &content,
            &note,
            self.px(PAD + 30.0),
            self.px(HEAD_H + 25.0),
        )?;
        self._labels.push(note);
        Ok(())
    }

    fn draw_list(&mut self, gfx: &Gfx, rows: usize) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        if !self.has_wifi() || !self.radios.wifi.is_on() {
            // One line where the list would be, in the dim ink, so the sheet
            // still answers "why is there nothing here". No radio at all is a
            // different answer from a radio that is switched off.
            let note = gfx.text_brush_colored(
                if self.has_wifi() {
                    strings::text().network_wifi_off
                } else {
                    strings::text().network_wifi_unavailable
                },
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
        let ink = self.palette.ink;
        let items: Vec<_> = self.networks.list.iter().take(rows).cloned().collect();
        for (index, network) in items.iter().enumerate() {
            let top = LIST_TOP + index as f32 * ROW;
            let plate = self.rounded(
                self.px(WIDTH - 12.0),
                self.px(ROW - 4.0),
                self.px(9.0),
                self.palette.hover,
            )?;
            plate.SetOffset(Vector3::new(self.px(6.0), self.px(top + 2.0), 0.0))?;
            plate.SetIsVisible(false)?;
            content.Children()?.InsertAtTop(&plate)?;

            let cx = self.px(PAD + 8.0);
            let cy = self.px(top + ROW / 2.0);
            let glyph = self.glyph(gfx, Glyph::Wifi, 15.0, ink)?;
            put_centered(&c, &content, &glyph, cx, cy)?;
            self._labels.push(glyph);

            let name = gfx.text_brush_fitted(
                &network.ssid,
                self.scale,
                CAPTION,
                network.connected,
                ink,
                self.px(WIDTH - 30.0 - PAD - 60.0),
            )?;
            put_centered_impl(&c, &content, &name, self.px(PAD + 30.0), cy)?;
            self._labels.push(name);

            // The right-hand slot: a lock while the row is idle, the accent
            // word under the pointer. Both are built; hover only flips which
            // one is visible, so nothing is re-laid-out as the pointer moves.
            let mut lock = None;
            let mut join = None;
            if network.connected {
                let done = gfx.symbol_brush(symbol::CHECK_B, self.px(13.0) as u32)?;
                put_centered(
                    &c,
                    &content,
                    &done,
                    self.width - self.px(PAD + 4.0),
                    cy,
                )?;
                self._labels.push(done);
            } else {
                // The word the row offers under the pointer. Every row that is
                // not already connected has one: a saved profile joins on the
                // spot, an unsaved one opens Windows' own Wi-Fi page.
                let word = gfx.text_brush_colored(
                    strings::text().network_connect,
                    self.scale,
                    MICRO,
                    Weight::Regular,
                    self.palette.accent,
                )?;
                let visual = put_right(&c, &content, &word, self.width - self.px(PAD), cy)?;
                visual.SetIsVisible(false)?;
                self._labels.push(word);
                join = Some(visual);
                if network.secure {
                    let mark = gfx.symbol_brush(symbol::LOCK_B, self.px(13.0) as u32)?;
                    let visual = put_centered(
                        &c,
                        &content,
                        &mark,
                        self.width - self.px(PAD + 4.0),
                        cy,
                    )?;
                    self._labels.push(mark);
                    lock = Some(visual);
                }
            }
            self.rows.push(RowVisuals { plate, lock, join });
            self.profiles.push(network.profile.clone());
            self.hits.push((
                4.0,
                top + 2.0,
                WIDTH - 8.0,
                ROW - 4.0,
                Id::Join(index),
            ));
        }
        Ok(())
    }

    fn draw_footer(&mut self, gfx: &Gfx, top: f32) -> Result<()> {
        let c = self.compositor.clone();
        let content = self.content.clone();
        let ink = self.palette.ink;
        let label = gfx.text_brush_weighted(
            strings::text().network_settings,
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
        let chevron = self.glyph(gfx, Glyph::Disclosure, 12.0, ink)?;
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
        let rule = self.rounded(
            self.px(WIDTH - 24.0),
            1.0,
            0.5,
            self.palette.off,
        )?;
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

    /// One of the bar's own baked symbols, at a logical size.
    fn glyph(&self, gfx: &Gfx, which: Glyph, side: f32, ink: Ink) -> Result<LabelBrush> {
        let pixels = self.px(side) as u32;
        let (white, black) = which.bits();
        gfx.symbol_brush(if matches!(ink, Ink::Light) { white } else { black }, pixels)
    }

    /* ------------------------------------------------------------- window */

    /// Centres the sheet under the glyph that opened it, inside the screen.
    /// `show` also puts the window on screen: `SetWindowPos` alone will not
    /// make a window created without `WS_VISIBLE` appear.
    /// Whether the sheet's window is on screen. Asked before every screen read.
    fn on_screen(&self) -> bool {
        // SAFETY: Our own window.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Top-left of the sheet in screen coordinates. The window and the picture
    /// under its glass both start here.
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
        // SAFETY: Our own window; only its rectangle changes, and it is not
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
        // The glass: what is behind the sheet, taken while the window is
        // still hidden, and drawn under the tint like the menus do.
        // A window that is still fading out would be photographed into its own
        // glass; the picture is only taken while nothing of the sheet is on
        // screen.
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
        // SAFETY: Timers on our own window.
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
        // The spring is told to go home, not merely told that we are closing:
        // without a new target it stays where it is and the sheet never fades.
        self.clock.hide();
        // SAFETY: Timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
        }
        crate::menubar::note_network_closed();
        Ok(())
    }

    /// Re-reads the sources; rebuilds only when something actually changed,
    /// so an idle sheet is not a stream of text layouts.
    fn refresh(&mut self, gfx: &Gfx) -> Result<()> {
        let before = (self.radios, self.networks.clone(), self.connection);
        self.read_state();
        if before == (self.radios, self.networks.clone(), self.connection) {
            return Ok(());
        }
        self.rebuild(gfx)?;
        if !self.clock.settled() {
            self.root.SetOpacity(self.clock.value())?;
        }
        Ok(())
    }

    fn animate(&mut self) -> Result<()> {
        let value = self.clock.advance();
        self.root.SetOpacity(value)?;
        self.root.SetOffset(Vector3::new(
            0.0,
            // 8 px, exactly as the volume card: the two are opened from the
            // same bar and must not slide differently.
            ((1.0 - value) * -8.0 * self.scale).round(),
            0.0,
        ))?;
        if self.closing && value < GHOST_OPACITY {
            // The last frame the volume card uses. The glass is inside the
            // card now, so there is nothing window-level to switch off: the
            // window goes and takes the whole sheet with it.
            self.card.SetIsVisible(false)?;
            // SAFETY: Timer and window are ours.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        if self.clock.settled() || self.closing {
            if self.closing {
                return Ok(());
            }
            // Settled: drop to the slow tick, which only watches for clicks
            // outside and (every so often) asks the radios what changed.
            if self.watch_ticks == 0 {
                // SAFETY: Timer on our own window.
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER, WATCH_MS, None);
                }
            }
            self.watch_ticks += 1;
            if self.watch_ticks.is_multiple_of(POLL_TICKS) {
                // The dock's Gfx is needed to redraw; borrowed here rather
                // than stored, as the volume card does.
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
        // SAFETY: Both read state of this machine; the window is ours.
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

    fn press(&mut self, gfx: &Gfx, x: f32, y: f32) {
        let (lx, ly) = (x / self.scale, y / self.scale);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(hx, hy, hw, hh, _)| lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh)
            .map(|(_, _, _, _, id)| *id);
        match hit {
            Some(Id::Radio) => {
                let on = !self.radios.wifi.is_on();
                if radios::set(RadioKind::WiFi, on) {
                    self.radios.wifi = if on { RadioPower::On } else { RadioPower::Off };
                    let _ = self.refresh(gfx);
                }
            }
            Some(Id::Join(index)) => {
                // Clicking the network already in use changes nothing.
                if self.networks.list.get(index).is_some_and(|n| n.connected) {
                    return;
                }
                let profile = self.profiles.get(index).cloned().flatten();
                match profile {
                    // A saved profile joins without a password prompt.
                    Some(name) => {
                        if !radios::connect(&name) {
                            let _ = launcher::open(WIFI_PAGE);
                        }
                        self.watch_ticks = 0;
                        let _ = self.refresh(gfx);
                    }
                    // No profile: joining needs a password, and this sheet
                    // does not pretend to be Windows' own credential dialog.
                    None => {
                        let _ = launcher::open(WIFI_PAGE);
                        let _ = self.hide();
                    }
                }
            }
            Some(Id::Settings) => {
                let _ = launcher::open(NETWORK_PAGE);
                let _ = self.hide();
            }
            None => {}
        }
    }

    fn hover(&mut self, x: f32, y: f32) -> Result<()> {
        let (lx, ly) = (x / self.scale, y / self.scale);
        let row = self.hits.iter().rev().find_map(|(hx, hy, hw, hh, id)| {
            match id {
                Id::Join(index)
                    if lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh =>
                {
                    Some(*index)
                }
                _ => None,
            }
        });
        if row == self.hover {
            return Ok(());
        }
        self.hover = row;
        for (index, visuals) in self.rows.iter().enumerate() {
            let on = Some(index) == row;
            visuals.plate.SetIsVisible(on)?;
            if let Some(lock) = &visuals.lock {
                lock.SetIsVisible(!on)?;
            }
            if let Some(join) = &visuals.join {
                join.SetIsVisible(on)?;
            }
        }
        Ok(())
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: Our own window, destroyed once.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/* ------------------------------------------------------------------ glyph */

#[derive(Clone, Copy)]
enum Glyph {
    Wifi,
    Ethernet,
    Off,
    Disclosure,
}

impl Glyph {
    /// The white and black bakes of this symbol.
    fn bits(self) -> (&'static [u8], &'static [u8]) {
        match self {
            Self::Wifi => (symbol::NET_W, symbol::NET_B),
            Self::Ethernet => (symbol::ETHERNET_W, symbol::ETHERNET_B),
            Self::Off => (symbol::NET_OFF_W, symbol::NET_OFF_B),
            Self::Disclosure => (symbol::DISCLOSURE_W, symbol::DISCLOSURE_B),
        }
    }
}

/* ------------------------------------------------------------------ wndproc */

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        REFRESH => {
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
            crate::app::with_gfx(|gfx| {
                PANEL.with(|cell| {
                    if let Ok(mut panel) = cell.try_borrow_mut()
                        && let Some(panel) = panel.as_mut()
                    {
                        panel.press(gfx, x, y);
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
            // Esc and the shell's dismiss path are closes like any other: fade
            // the sheet, drop its glass and tell the bar its chip is done,
            // rather than snapping the window out from under the animation.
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

/// A hand-made network list, for previewing the sheet where the machine has no
/// wireless service running. Enabled by `WINOVA_NET_MOCK`.
fn mock_networks() -> Option<Networks> {
    std::env::var_os("WINOVA_NET_MOCK")?;
    let network = |ssid: &str, quality: u8, secure: bool, connected: bool, profile: Option<&str>| {
        radios::Network {
            ssid: ssid.to_owned(),
            quality,
            secure,
            connected,
            profile: profile.map(str::to_owned),
        }
    };
    Some(Networks {
        connected: Some("KZ-5G".to_owned()),
        list: vec![
            network("KZ-5G", 92, true, true, Some("KZ-5G")),
            network("CMCC-Office", 74, true, false, None),
            network("TP-LINK_2.4G", 61, true, false, Some("TP-LINK_2.4G")),
            network("iPhone 15", 48, true, false, None),
            network("Xiaomi_AX6000", 33, false, false, None),
        ],
    })
}

fn left_button_down() -> bool {
    // SAFETY: A query of the current button state; no window handles involved.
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

/// Left-aligned at `left`, vertically centred on `cy`.
fn put_centered_impl(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    left: f32,
    cy: f32,
) -> Result<SpriteVisual> {
    put(c, layer, item, left, cy - item.height / 2.0)
}

fn put_centered(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    cx: f32,
    cy: f32,
) -> Result<SpriteVisual> {
    put_centered_impl(c, layer, item, cx - item.width / 2.0, cy)
}

/// Right-aligned at `right`, vertically centred on `cy`.
fn put_right(
    c: &Compositor,
    layer: &ContainerVisual,
    item: &LabelBrush,
    right: f32,
    cy: f32,
) -> Result<SpriteVisual> {
    put_centered_impl(c, layer, item, right.round() - item.width, cy)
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
