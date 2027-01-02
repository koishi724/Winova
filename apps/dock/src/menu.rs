//! The dock's context menu, drawn like a macOS menu: frosted glass that
//! follows the light or dark theme, compact rows, the selection in the system
//! accent color, and submenus as separate panels that open to the side. Mouse
//! and full keyboard control (arrows, Home/End, Enter, Esc, Left/Right for
//! submenus and the underlined letters of the native menu).
//!
//! With a screen reader or high contrast on, the native Windows menu is used
//! instead: it is what assistive technology knows how to read and recolor.
//! The menu exists only while open.

use std::{
    cell::RefCell,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
                MonitorFromPoint, ScreenToClient,
            },
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                MAPVK_VK_TO_CHAR, MapVirtualKeyW, ReleaseCapture, SetFocus, VK_DOWN,
                VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
            },
            WindowsAndMessaging::{
                AppendMenuW, BringWindowToTop, CreatePopupMenu, CreateWindowExW,
                DefWindowProcW, DestroyMenu, DestroyWindow,
                GetForegroundWindow, HWND_TOPMOST, IDC_ARROW, KillTimer,
                LoadCursorW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
                PostMessageW, RegisterClassW, SPI_GETHIGHCONTRAST,
                SPI_GETSCREENREADER, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_SHOWWINDOW,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursor, SetForegroundWindow, SetTimer,
                SetWindowPos, ShowWindow, SwitchToThisWindow, SystemParametersInfoW,
                TPM_BOTTOMALIGN, TPM_CENTERALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TPM_TOPALIGN,
                TrackPopupMenuEx, WA_ACTIVE, WA_INACTIVE, WM_ACTIVATE,
                WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_KEYDOWN, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP,
                WM_APP, WM_SETCURSOR, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDOWN, WNDCLASSW,
                WNDCLASS_STYLES,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    UI::Composition::{
        CompositionRoundedRectangleGeometry, CompositionSurfaceBrush, Compositor,
        ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
    },
    core::{BOOL, HSTRING, Interface, PCSTR, PCWSTR, w},
};
use windows_numerics::{Vector2, Vector3};


use muelle_canvas::{Align, D2d, Paint, Quality, Radius, Rect, TextStyle, Weight};

use crate::{
    gfx::{Gfx, Ink, TextRun},
    window_frame,
};

/// The picture a row may carry, left of its label.
///
/// Rows are mostly words. A picture earns its place only when it is a sign
/// people already know, or when it is the only thing that separates rows that
/// read alike — a list of third-party commands. An icon on every line just
/// puts something in front of the word being read.
#[derive(Clone)]
pub enum Icon {
    /// A symbol baked from the same open icon set as the menu bar, in the
    /// theme's ink. The font glyph it replaced drew a hairline lighter than the
    /// bar's symbols, and the two sit close enough to be compared.
    Symbol {
        white: &'static [u8],
        black: &'static [u8],
    },
    /// The installing program's own icon.
    Image(std::sync::Arc<muelle_shell::icons::IconImage>),
}

#[derive(Clone)]
pub enum MenuItem {
    Action {
        command: u32,
        label: String,
        checked: bool,
        enabled: bool,
        /// Drawn in the column left of the label.
        icon: Option<Icon>,
    },
    /// A row that stays in the menu when it is used.
    ///
    /// A menu that closes on every click is the wrong shape for a list of
    /// switches: choosing "hide 打印" and then "hide 属性" should not mean
    /// right-clicking twice. The menu flips the mark in place and posts
    /// [`MENU_TOGGLED`], so the settings panel behaves like a panel.
    Toggle {
        command: u32,
        label: String,
        checked: bool,
        enabled: bool,
        icon: Option<Icon>,
    },
    /// A row that opens another panel beside it.
    Submenu {
        label: String,
        items: Vec<MenuItem>,
        enabled: bool,
        icon: Option<Icon>,
    },
    Separator,
}

impl MenuItem {
    pub fn action(command: u32, label: impl Into<String>) -> Self {
        Self::Action {
            command,
            label: label.into(),
            checked: false,
            enabled: true,
            icon: None,
        }
    }

    /// An action with a baked symbol in the row's icon column.
    pub fn symbol_action(
        command: u32,
        label: impl Into<String>,
        white: &'static [u8],
        black: &'static [u8],
    ) -> Self {
        Self::Action {
            command,
            label: label.into(),
            checked: false,
            enabled: true,
            icon: Some(Icon::Symbol { white, black }),
        }
    }

    pub fn submenu(label: impl Into<String>, items: Vec<MenuItem>) -> Self {
        Self::Submenu {
            label: label.into(),
            items,
            enabled: true,
            icon: None,
        }
    }

    /// A switch: stays in the menu, flips its mark, posts [`MENU_TOGGLED`].
    pub fn toggle(command: u32, label: impl Into<String>, checked: bool) -> Self {
        Self::Toggle {
            command,
            label: label.into(),
            checked,
            enabled: true,
            icon: None,
        }
    }

    fn is_toggle(&self) -> bool {
        matches!(self, Self::Toggle { .. })
    }

    /// The picture for this row, if it has one.
    fn icon(&self) -> Option<&Icon> {
        match self {
            Self::Action { icon, .. } | Self::Toggle { icon, .. } | Self::Submenu { icon, .. } => {
                icon.as_ref()
            }
            Self::Separator => None,
        }
    }

    fn label(&self) -> Option<&str> {
        match self {
            Self::Action { label, .. } | Self::Toggle { label, .. } | Self::Submenu { label, .. } => {
                Some(label)
            }
            Self::Separator => None,
        }
    }

    /// The command this row sends, if it sends one. A submenu and a separator
    /// send nothing, which is also why neither shows a shortcut.
    fn command(&self) -> Option<u32> {
        match self {
            Self::Action { command, .. } | Self::Toggle { command, .. } => Some(*command),
            _ => None,
        }
    }

    fn enabled(&self) -> bool {
        match self {
            Self::Action { enabled, .. }
            | Self::Toggle { enabled, .. }
            | Self::Submenu { enabled, .. } => *enabled,
            Self::Separator => false,
        }
    }

    fn submenu_items(&self) -> Option<&[MenuItem]> {
        match self {
            Self::Submenu { items, .. } => Some(items),
            _ => None,
        }
    }
}

/// Which surface asked for the menu. The command arrives later, as a message,
/// so the caller has to know whether the row was meant for the desktop's
/// icons, the dock's tiles, or the input-method picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Desktop = 1,
    Dock = 2,
    InputPicker = 3,
    /// The menu behind the name at the left end of the bar: the app in front,
    /// or Winova itself when the desktop has the foreground.
    AppMenu = 4,
}

/// Which way what sits at `anchor` grows.
///
/// A menu hung off the pointer opens downwards, away from the click. A menu
/// that belongs to a surface at the bottom of the screen — the dock — has to
/// open upwards instead: its anchor is the dock's top edge, and a panel that
/// grew downwards would cover the tiles it was opened from. Deciding that by
/// "does it fit below" alone is what put short menus on the dock: a plain
/// Win32 window offers three or four commands, the panel is a hundred pixels
/// tall, and it fit under the anchor and straight over the dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `anchor` is the panel's top edge; the panel hangs under it.
    Below,
    /// `anchor` is the panel's bottom edge; the panel stands on it.
    Above,
}

/// Posted to the owner window when a menu closes: `wParam` is the chosen
/// command (0 when it was dismissed), `lParam` the [`Kind`] that opened it.
pub const MENU_CHOICE: u32 = WM_APP + 74;

/// Posted to the owner when a [`MenuItem::Toggle`] row is flipped. `wParam` is
/// the row's command, `lParam` the [`Kind`]. The menu stays open, unlike
/// [`MENU_CHOICE`].
pub const MENU_TOGGLED: u32 = WM_APP + 76;

thread_local! {
    /// The open menu, if there is one. It cannot live on the caller's stack:
    /// the whole shell — dock, menu bar, desktop — is one thread, and a nested
    /// modal loop stops every surface from drawing until it closes. Instead the
    /// menu is stored here and fed by the shell's own message loop, which keeps
    /// ticking while it is up.
    static ACTIVE: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

/// Opens the menu at `anchor`, growing away from it in the direction `place`
/// names. The chosen command is posted back to `owner` as [`MENU_CHOICE`];
/// dismissing it posts 0.
pub fn open(
    gfx: &Gfx,
    owner: HWND,
    items: &[MenuItem],
    anchor: POINT,
    place: Place,
    dark: bool,
    kind: Kind,
) -> Result<()> {
    // Only one menu at a time: a second request replaces the first rather
    // than leaving its windows behind with the capture.
    if is_open() {
        close_active(None);
    }
    if needs_native_menu() {
        // The native menu is modal and cannot be fed by our loop; it is the
        // accessibility path, so it is worth the stall.
        let command = show_native(owner, items, anchor, place, dark);
        deliver(owner, kind, command);
        return Ok(());
    }
    // Development aid: how long the panel takes to be on screen. The same
    // number is printed by the Fileman menu, so the two stacks can be
    // compared without either one being flattered.
    let probe = std::env::var_os("WINOVA_MENU_PROBE").is_some();
    let started = Instant::now();
    match Popup::open(gfx, owner, items, anchor, place, dark, kind) {
        Ok(popup) => {
            if probe {
                eprintln!("[menu] presented in {:?}", started.elapsed());
            }
            trace(&format!(
                "open kind={kind:?} presented={:?}",
                started.elapsed()
            ));
            ACTIVE.with(|slot| *slot.borrow_mut() = Some(popup));
            Ok(())
        }
        Err(error) => {
            eprintln!("muelle: menú: {error:#}");
            let command = show_native(owner, items, anchor, place, dark);
            deliver(owner, kind, command);
            Ok(())
        }
    }
}

/// Feeds one message to the open menu. Returns true when the menu consumed it,
/// so the shell's loop skips the dispatch.
pub fn route(msg: &MSG) -> bool {
    if !is_open() {
        return false;
    }
    // The window procedure flags a lost foreground or capture. Nothing else
    // wakes us once that happens, so the flag is checked here rather than in a
    // loop of our own.
    if DISMISSED.swap(false, Ordering::Relaxed) {
        close_active(None);
        return true;
    }
    let handled = ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let popup = slot.as_mut()?;
        let gfx = popup.gfx.clone();
        Some(popup.handle(&gfx, msg))
    });
    let Some(handled) = handled else {
        return false;
    };
    if std::env::var_os("WINOVA_MENU_PROBE").is_some()
        && matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
    {
        eprintln!("[menu] key {} -> {:?}", msg.wParam.0, handled);
    }
    match handled {
        Handled::No => false,
        Handled::Yes => true,
        Handled::Close(command) => {
            close_active(command);
            true
        }
    }
}

/// Whether a menu is up. The desktop's 16 ms poll asks, so that the click
/// picking a row is not also read as a click on the wallpaper.
#[must_use]
pub fn is_open() -> bool {
    ACTIVE.with(|slot| slot.borrow().is_some())
}

/// Which surface owns the open menu, if there is one.
///
/// The menu bar draws a "selected" chip under the button that was clicked and
/// has to know whether the panel above it is still its own: pressing that
/// button again closes the menu instead of opening it a second time.
#[must_use]
pub fn open_kind() -> Option<Kind> {
    ACTIVE.with(|slot| slot.borrow().as_ref().map(|popup| popup.kind))
}

/// Records how long a menu took to appear, in `%LOCALAPPDATA%\Winova\menu.log`.
fn trace(line: &str) {
    crate::app::trace("menu.log", line);
}

/// Whether a screen point lies on one of the menu's panels.
///
/// The poll uses this to tell "the user clicked a row" from "the user clicked
/// away": the menu never gets the foreground, so Windows can take its mouse
/// capture back, and the click that should dismiss it then goes to whatever
/// window is underneath and the menu stays on screen.
#[must_use]
pub fn covers(screen: POINT) -> bool {
    ACTIVE.with(|slot| {
        let slot = slot.borrow();
        let Some(popup) = slot.as_ref() else {
            return false;
        };
        popup.hit(screen).is_some()
    })
}

/// Feeds the poll's pointer sample to the menu: highlights the row under the
/// cursor and opens its submenu, the same way `WM_MOUSEMOVE` does.
///
/// The drawn menu is a plain popup and usually never becomes the foreground
/// window, so Windows may revoke its mouse capture at any moment. Driving the
/// highlight from the shell's own 16 ms poll means it does not matter whether
/// that capture is still ours — and it keeps the menu usable even when another
/// application owns the pointer.
pub fn track(screen: POINT) {
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(popup) = slot.as_mut() else {
            return;
        };
        let Some((panel, row)) = popup.hit(screen) else {
            return;
        };
        if popup.panels[panel].hot == row {
            return;
        }
        let gfx = popup.gfx.clone();
        if let Err(error) = popup.set_hot(&gfx, panel, row, true) {
            eprintln!("muelle: menú: {error:#}");
        }
    });
}

/// A press the poll saw. Runs the row under the point, or closes the menu when
/// the press landed outside every panel.
pub fn press(screen: POINT) {
    let outcome: Option<Option<u32>> = ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(popup) = slot.as_mut() else {
            return None;
        };
        let gfx = popup.gfx.clone();
        Some(match popup.hit(screen) {
            Some((panel, Some(row))) => {
                // A switch stays up: flipping it is a setting, not a choice.
                if let Some(command) = popup.toggle(&gfx, panel, row) {
                    popup.post_toggled(command);
                    return None;
                }
                match popup.pick(&gfx, panel, row) {
                    Handled::Close(command) => command,
                    // A submenu opened, or the row swallowed the press.
                    _ => return None,
                }
            }
            // Padding or a separator: the menu stays.
            Some((_, None)) => return None,
            // Outside the menu: dismiss it, as a native menu would.
            None => None,
        })
    });
    if let Some(command) = outcome {
        close_active(command);
    }
}

/// A key the poll saw while the menu was up.
pub fn key(code: u16) {
    let outcome: Option<Option<u32>> = ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(popup) = slot.as_mut() else {
            return None;
        };
        let gfx = popup.gfx.clone();
        match popup.key(&gfx, code) {
            Handled::Close(command) => Some(command),
            _ => None,
        }
    });
    if let Some(command) = outcome {
        close_active(command);
    }
}

/// Dev aid: presses the row at `index` of the root panel as if the pointer were
/// over it. Exercises the poll's pick path — hit-test, command, delivery —
/// without a mouse, which the shell is not allowed to simulate.
#[must_use]
pub fn selftest_press(index: usize) -> bool {
    let point = ACTIVE.with(|slot| {
        let slot = slot.borrow();
        let popup = slot.as_ref()?;
        let panel = &popup.panels[0];
        let row = panel.rows.get(index)?;
        Some(POINT {
            x: panel.x + (panel.width / 2.0) as i32,
            y: panel.y + (row.top + row.height / 2.0) as i32,
        })
    });
    match point {
        Some(point) => {
            press(point);
            true
        }
        None => false,
    }
}

/// Row index of the first row whose label contains `text`.
///
/// `selftest_press` counts rows, and a probe cannot see them; labels are what
/// the probe actually knows ("删除"). Separators occupy rows too, so the two
/// indices have to come from the same list.
pub fn selftest_row(text: &str) -> Option<usize> {
    ACTIVE.with(|slot| {
        let slot = slot.borrow();
        let panel = &slot.as_ref()?.panels[0];
        panel
            .items
            .iter()
            .position(|item| item.label().is_some_and(|label| label.contains(text)))
    })
}


/// Closes the open menu as if the user had clicked outside it.
pub fn dismiss() {
    close_active(None);
}

fn close_active(command: Option<u32>) {
    let closed = ACTIVE.with(|slot| slot.borrow_mut().take());
    if let Some(popup) = closed {
        let (owner, kind) = popup.close(command.is_some());
        trace(&format!("close kind={kind:?} command={command:?}"));
        deliver(owner, kind, command);
    }
}

fn deliver(owner: HWND, kind: Kind, command: Option<u32>) {
    // SAFETY: Posting to our own window; both values ride in the parameters.
    unsafe {
        let _ = PostMessageW(
            Some(owner),
            MENU_CHOICE,
            WPARAM(command.unwrap_or(0) as usize),
            LPARAM(kind as isize),
        );
    }
}

/// A screen reader or high contrast is on.
fn needs_native_menu() -> bool {
    let mut reader = BOOL::default();
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: Each output is a valid structure of the size the call expects.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            Some((&raw mut reader).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let _ = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    reader.as_bool() || contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
}

/* ------------------------------------------------------------ Drawn menu */

/// Sizes in logical pixels, after the macOS menu: 26 px rows and a label a step
/// above body size, because the text is what carries a menu — no accent block,
/// no group headings, no second frame inside the panel.
///
/// The padding was a size class larger on the first pass (30 px rows, 42 px
/// label inset) and read as airy rather than calm: at 14.2 pt the label filled
/// less than half the row, while macOS gives the letters most of the height.
const PAD_Y: f32 = 4.0;
const ROW: f32 = 25.0;
const SEPARATOR: f32 = 11.0;
/// Inset used for separators and for hanging a submenu off its parent's edge.
const INSET: f32 = 5.0;
/// The selection is a plain band, corner to corner.
///
/// It was rounded by 6 px and inset by nothing, which put a rounded corner
/// inside a rounder panel outline: the sliver between the two arcs read as a
/// seam of background along the row's ends. Square and edge to edge, the band
/// meets the panel's own corner and DWM's rounding trims it — no seam, because
/// there is no second curve to disagree with the first.
const SLAB_INSET: f32 = 0.0;
/// The column a row's state is drawn in: a check mark, a switch, nothing.
const TEXT_LEFT_CHECKED: f32 = 18.0;
/// Left edge of the icon column, and the side of the box a program icon is
/// drawn in. Glyphs keep their own width and start at the same edge.
const ICON_LEFT: f32 = 11.0;
const ICON_SIDE: f32 = 19.0;
/// Nudge that puts a row icon's optical centre on the label's, in logical
/// pixels. Measured at 0.5 px, drawn as 1: half a pixel cannot be drawn, and
/// the eye wants the icon a hair low rather than a hair high.
const ICON_DROP: f32 = 1.0;
/// Where every label starts, with or without a picture beside it.
///
/// The gutter is what makes two panels look like one menu: the file menu has a
/// printer at the top and the desktop menu has nothing, and before this was
/// fixed the second one set its labels 28 px further left.
const TEXT_LEFT_ICON: f32 = 33.0;
/// Right padding of the label column.
const TEXT_RIGHT: f32 = 14.0;
/// The one column the chevron and the shortcut letter share, edge to edge.
///
/// They are told apart by how much ink they carry, not by where they sit: the
/// chevron is drawn in the label's own ink and weight, the letter at 45 %, so
/// the eye reads "a symbol" against "a hint". Setting the chevron one step
/// further out put two axes on the right of every panel, and a menu with a
/// chevron row above a letter row looked like it had been knocked askew.
const RIGHT_SLOT: f32 = 20.0;
/// The slot's right edge, the same air a chevron used to keep from the border.
const RIGHT_SLOT_RIGHT: f32 = 10.0;
/// Menu labels are a step larger than body text, at a weight that is *not*
/// heavier than body text.
///
/// The first pass answered "the text looks thin against the blur" with
/// semibold, and that was the wrong lever: it made the panel shout, and in
/// Chinese it did not even land on 600 (see [`interface_font`]), so the rows
/// read bolder than intended. Clarity at this size comes from the size — a
/// stem that spans 1.5 px instead of 1 px stays legible over a blurry
/// backdrop without gaining weight — and from one family for both scripts.
const FONT: f32 = crate::type_scale::STRONG;
/// Opacity of the shortcut column. Grey enough to sit behind the label, strong
/// enough to read: the same ink at 45 %.
const HINT_INK: f32 = 0.45;
const LABEL_WEIGHT: Weight = Weight::Medium;
/// The narrowest a panel may be, in logical pixels.
///
/// It used to be the *only* width, which elided a program's long verb even
/// with empty space beside it — the panel had room, the constant did not. The
/// width now comes from the labels (see [`measure`]) and this is the floor, so
/// a short menu is not wider than its content.
const MENU_MIN_WIDTH: f32 = 232.0;
/// Space kept between the menu and the screen's edges.
const MARGIN: f32 = 6.0;
/// The release of the click that opened the menu must not pick an item.
const ARM_DELAY: Duration = Duration::from_millis(300);
/// Checks that the menu still has the focus, in case Windows gave it away
/// without telling (it then could not see clicks elsewhere to close).
const FOCUS_TIMER: usize = 1;
const CHECK_MARK: char = '\u{E73E}';
/// The box the submenu chevron is drawn in. The glyph inside it is narrow and
/// tall (34×56 of the 64-pixel canvas), so the box is a little taller than the
/// cap height and a lot narrower than the font glyph it replaced.
const DISCLOSURE_SIDE: f32 = 15.0;
/// Corner radius of a panel, in logical pixels.
///
/// The window used to be rounded by DWM (`DWMWCP_ROUND`), which trims whatever
/// is drawn inside its frame. A layered window has no frame to trim, so the
/// pane draws its own outline and the radius is stated here: eight is what
/// Windows uses for a popup of this size.
const CORNER: f32 = 8.0;
/// How far the panel's shadow reaches beyond the pane, in logical pixels.
///
/// The bitmap is this much larger than the panel on every side, and the panel
/// is drawn offset by it. Fourteen is the blur a system popup gets, near enough
/// that the panel does not read as a cut-out lying on the wallpaper.
const SHADOW_PAD: f32 = 14.0;
/// Steps the shadow is built from: each is one ring further out and lighter,
/// which stands in for a blur without needing an effect graph.
const SHADOW_STEPS: usize = 12;
/// How far down the shadow is pushed, in logical pixels. Light comes from
/// above, and a shadow with no offset looks like an outline.
pub(crate) const SHADOW_DROP: f32 = 1.5;
/// Alpha of the innermost ring. The rings overlap, so what reaches the screen
/// at the pane's edge is this composited twelve times — about a fifth of the
/// way to black, which is what Windows' own popup shadow measures.
const SHADOW_INK: f32 = 0.05;
/// The baking resolution of the symbol assets in `assets/symbols`.
const SYMBOL_SIDE: u32 = 64;

/// Set by the window procedure when the menu loses the focus or the mouse.
static DISMISSED: AtomicBool = AtomicBool::new(false);
/// Set once the menu has been in the foreground. A menu that never got there
/// has nothing to lose, and must not close itself for it.
static HAD_FOCUS: AtomicBool = AtomicBool::new(false);

/// Puts the menu in the foreground, with the keyboard.
///
/// Clicking the click-through desktop leaves the session with *no* foreground
/// window, and then `SetForegroundWindow` is not allowed: the menu would
/// close itself a moment later, because it never became the foreground
/// window. Attaching to the thread that owns the foreground — or the window
/// under the pointer — is what makes it work, the same way the desktop layer
/// takes the foreground for a drag.
unsafe fn take_foreground(window: HWND) -> bool {
    // SAFETY: Calls on our own window and on the window that owns the
    // foreground; the thread is attached only for the two calls that need it.
    unsafe {
        let probe = std::env::var_os("WINOVA_MENU_PROBE").is_some();
        let started = Instant::now();
        let _ = BringWindowToTop(window);
        let after_top = started.elapsed();
        // Attaching the shell's only UI thread to an arbitrary foreground
        // thread can block while Windows synchronises their input queues. The
        // menu is already visible at this point, so that wait looked exactly
        // like a hang after opening it. Our owner and menu are on this thread;
        // use the ordinary foreground/focus calls instead of coupling the
        // whole shell to another application's message queue.
        let _ = SetForegroundWindow(window);
        let after_set = started.elapsed();
        let _ = SetFocus(Some(window));
        let after_focus = started.elapsed();
        let mut after_switch = after_focus;
        if GetForegroundWindow() != window {
            SwitchToThisWindow(window, true);
            after_switch = started.elapsed();
        }
        let front = GetForegroundWindow() == window;
        if probe {
            // Each step separately: the sum is what the user sees as "the
            // shell locking up the moment the menu opens".
            eprintln!(
                "[menu] foreground: {front} top={:?} setfg={:?} focus={:?} switch={:?}",
                after_top,
                after_set - after_top,
                after_focus - after_set,
                after_switch - after_focus
            );
        }
        front
    }
}

struct Row {
    /// `None` for a separator and for a row that opens a submenu.
    command: Option<u32>,
    enabled: bool,
    mnemonic: Option<char>,
    top: f32,
    height: f32,
}

/// Everything a panel needs in order to paint itself again.
struct Painted {
    /// `None` for separators.
    runs: Vec<Option<TextRun>>,
    text_left: f32,
    dark: bool,
    glass: bool,
    scale: f32,
}

/// Real-time DirectComposition popup surface backed by Windows 11 native
/// `HostBackdropBrush` (live GPU blur of whatever is behind the menu —
/// including Launchpad's icons, the animated Dock, and live wallpapers).
struct MenuWindow {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    shadow_sprite: SpriteVisual,
    glass_host: ContainerVisual,
    glass_clip: CompositionRoundedRectangleGeometry,
    backdrop_sprite: Option<SpriteVisual>,
    tint_sprite: SpriteVisual,
    content_sprite: SpriteVisual,
    _shadow_brush: Option<CompositionSurfaceBrush>,
    _content_brush: Option<CompositionSurfaceBrush>,
    shown: bool,
    last_shadow_key: (u32, u32, u32),
}

impl MenuWindow {
    fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn hide(&mut self) {
        self.shown = false;
        let _ = self.root.SetIsVisible(false);
        // SAFETY: Our own popup window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

/// One panel of the menu: the root, or a submenu opened beside it.
struct Panel {
    hwnd: HWND,
    window: MenuWindow,
    rows: Vec<Row>,
    /// Kept so a row's submenu can be built when it is first opened.
    items: Vec<MenuItem>,
    painted: Painted,
    /// Placed on screen at (`x`, `y`); (`dx`, `dy`) is the same corner in the
    /// root panel's coordinates, which is how pointer messages are routed.
    x: i32,
    y: i32,
    dx: f32,
    dy: f32,
    width: f32,
    height: f32,
    /// The panel and row this one hangs off, `None` for the root.
    parent: Option<(usize, usize)>,
    hot: Option<usize>,
}

impl Panel {
    fn row_at(&self, local_y: f32) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.enabled && local_y >= row.top && local_y < row.top + row.height)
    }

    /// Updates the live `HostBackdropBrush` glass layer + paints foreground
    /// rows/hover onto the DirectComposition surface.
    fn present(&mut self, gfx: &Gfx) -> Result<()> {
        let (width, height) = (self.width.max(1.0), self.height.max(1.0));
        let scale = self.painted.scale;
        let pad = (SHADOW_PAD * scale).round();
        let corner = (CORNER * scale).round();
        let (surface_w, surface_h) = (
            (width + pad * 2.0).ceil().max(1.0),
            (height + pad * 2.0).ceil().max(1.0),
        );

        let tone = crate::glass::Tone::of(self.painted.dark);
        let use_live_glass =
            self.painted.glass && self.window.backdrop_sprite.is_some();
        let tint_color = if use_live_glass {
            crate::glass::tint(tone)
        } else {
            crate::glass::opaque(tone)
        };

        self.window.root.SetSize(Vector2::new(surface_w, surface_h))?;
        self.window.glass_host.SetOffset(Vector3::new(pad, pad, 0.0))?;
        self.window.glass_host.SetSize(Vector2::new(width, height))?;
        self.window.glass_clip.SetSize(Vector2::new(width, height))?;
        self.window
            .glass_clip
            .SetCornerRadius(Vector2::new(corner, corner))?;
        if let Some(bg) = &self.window.backdrop_sprite {
            bg.SetIsVisible(use_live_glass)?;
        }
        let tint_brush = self
            .window
            .compositor
            .CreateColorBrushWithColor(tint_color)?;
        self.window.tint_sprite.SetBrush(&tint_brush)?;

        // Repaint the drop shadow only when the panel geometry changes.
        let shadow_key = (surface_w as u32, surface_h as u32, pad as u32);
        if self.window.last_shadow_key != shadow_key || self.window._shadow_brush.is_none() {
            let shadow_brush = gfx.draw(surface_w as u32, surface_h as u32, |canvas| {
                let pane = Rect::new(pad, pad, width, height);
                let drop = (SHADOW_DROP * scale).round();
                cast_shadow(canvas, pane, corner, pad, drop)
            })?;
            self.window
                .shadow_sprite
                .SetSize(Vector2::new(surface_w, surface_h))?;
            self.window.shadow_sprite.SetBrush(&shadow_brush)?;
            self.window._shadow_brush = Some(shadow_brush);
            self.window.last_shadow_key = shadow_key;
        }

        // Paint foreground items + clipped hover band onto the pane surface.
        let content_brush = gfx.draw(width.ceil() as u32, height.ceil() as u32, |canvas| {
            self.paint(gfx, canvas)
        })?;
        self.window
            .content_sprite
            .SetOffset(Vector3::new(pad, pad, 0.0))?;
        self.window
            .content_sprite
            .SetSize(Vector2::new(width, height))?;
        self.window.content_sprite.SetBrush(&content_brush)?;
        self.window._content_brush = Some(content_brush);
        self.window.root.SetIsVisible(true)?;

        let wx = self.x - pad as i32;
        let wy = self.y - pad as i32;
        let was_shown = self.window.shown;
        // SAFETY: Our own live DirectComposition popup window.
        unsafe {
            let mut flags = SWP_NOACTIVATE;
            if !was_shown {
                let _ = DwmFlush();
                flags |= SWP_SHOWWINDOW;
            }
            let _ = SetWindowPos(
                self.window.hwnd,
                Some(HWND_TOPMOST),
                wx,
                wy,
                surface_w as i32,
                surface_h as i32,
                flags,
            );
            if !was_shown {
                let _ = ShowWindow(self.window.hwnd, SW_SHOWNA);
            }
        }
        self.window.shown = true;

        if std::env::var_os("WINOVA_MENU_PROBE").is_some() {
            eprintln!("[menu] panel hot={:?} at {},{}", self.hot, self.x, self.y);
        }
        Ok(())
    }

    /// Draws the panel's foreground: hover band, subtle rim, separators, rows
    /// and marks (backdrop glass + shadow are GPU-composited underneath).
    fn paint(&self, gfx: &Gfx, canvas: &D2d) -> Result<()> {
        let scale = self.painted.scale;
        let px = |logical: f32| (logical * scale).round();
        let dark = self.painted.dark;
        let ink = if dark { Ink::Light } else { Ink::Dark };
        // The selection is a quiet wash, never the system accent: the emphasis
        // in this menu is the label, and one accent block would be the only
        // colour in an otherwise monochrome panel.
        let wash = if dark {
            muelle_canvas::Color::from_rgba8(255, 255, 255, 26)
        } else {
            muelle_canvas::Color::from_rgba8(0, 0, 0, 20)
        };
        let line = if dark {
            muelle_canvas::Color::from_rgba8(255, 255, 255, 32)
        } else {
            muelle_canvas::Color::from_rgba8(0, 0, 0, 28)
        };
        let rim = if dark {
            muelle_canvas::Color::from_rgba8(255, 255, 255, 34)
        } else {
            muelle_canvas::Color::from_rgba8(0, 0, 0, 26)
        };
        let bounds = Rect::new(0.0, 0.0, self.width, self.height);

        // Clip hover band strictly to the rounded panel silhouette so edge rows
        // hug the curve seamlessly with zero corner seam.
        let mut outline = canvas.path()?;
        outline.rounded_rect(bounds, px(CORNER));
        let mask = outline.build()?;
        canvas.push_mask(&mask, bounds, 1.0)?;

        if let Some(hot) = self.hot {
            let (top, height) = slab(&self.rows, hot, self.height);
            canvas.fill_rect(
                Rect::new(px(SLAB_INSET), top, self.width - px(SLAB_INSET) * 2.0, height),
                &Paint::solid(wash),
            )?;
        }
        canvas.pop_mask();

        // Crisp 1px hairline border matching the rest of Winova's glass surfaces.
        canvas.stroke_rounded(
            Rect::new(0.5, 0.5, (self.width - 1.0).max(1.0), (self.height - 1.0).max(1.0)),
            Radius::circular(px(CORNER)),
            &Paint::solid(rim),
            1.0,
        )?;

        let label = TextStyle::new(crate::gfx::interface_font(), FONT * scale).weight(LABEL_WEIGHT);
        let hint =
            TextStyle::new(crate::gfx::interface_font(), FONT * scale).weight(Weight::Regular);
        let slot = px(RIGHT_SLOT);
        let slot_left = self.width - px(RIGHT_SLOT_RIGHT) - slot;
        for (index, (item, run)) in self.items.iter().zip(&self.painted.runs).enumerate() {
            let row = &self.rows[index];
            let Some(run) = run else {
                let left = px(INSET) + px(5.0);
                canvas.fill_rect(
                    Rect::new(
                        left,
                        row.top + (row.height / 2.0).floor(),
                        self.width - left * 2.0,
                        scale.max(1.0).floor(),
                    ),
                    &Paint::solid(line),
                )?;
                continue;
            };
            let opacity = if item.enabled() { 1.0 } else { 0.35 };
            let text_left = px(self.painted.text_left);
            let text_top = row.top + ((row.height - run.height) / 2.0).round();
            canvas.text(
                &run.text,
                Rect::new(text_left, text_top, run.width, run.height),
                &label,
                &Paint::solid(ink.color().with_alpha(ink.alpha() * opacity)),
            )?;

            if let Some(icon) = item.icon() {
                let side = px(ICON_SIDE);
                // Box-centred sits half a pixel high: the label's box carries
                // descent space below the baseline and the icon's does not.
                let glyph = Rect::new(
                    px(ICON_LEFT),
                    row.top + ((row.height - side) / 2.0).round() + px(ICON_DROP),
                    side,
                    side,
                );
                match icon {
                    // A baked symbol and a program's icon share one box: the
                    // asset is normalised to a 64-pixel canvas, so the weight
                    // matches the bar whatever the row holds.
                    Icon::Symbol { white, black } => {
                        let data = if dark { white } else { black };
                        let bitmap = canvas.bitmap(data, SYMBOL_SIDE, SYMBOL_SIDE)?;
                        canvas.draw_bitmap_with(&bitmap, glyph, opacity, Quality::Cubic)?;
                    }
                    Icon::Image(image) => {
                        // Icons carry their own corner radius, and the ones the
                        // shell pads come back with a staircase bevel; one
                        // radius for all of them puts them in the same shape.
                        let mut corner = canvas.path()?;
                        corner.rounded_rect(glyph, side * 0.225);
                        let rounded = corner.build()?;
                        let bitmap = canvas.bitmap(&image.bgra, image.width, image.height)?;
                        canvas.push_mask(&rounded, glyph, opacity)?;
                        canvas.draw_bitmap_with(&bitmap, glyph, 1.0, Quality::Cubic)?;
                        canvas.pop_mask();
                    }
                }
            }

            // One column for both right-hand marks: a chevron and a letter sit
            // on one axis, and only their ink tells them apart.
            if item.submenu_items().is_some_and(|items| !items.is_empty()) {
                let side = px(DISCLOSURE_SIDE);
                let data = if dark {
                    crate::symbols::DISCLOSURE_W
                } else {
                    crate::symbols::DISCLOSURE_B
                };
                let bitmap = canvas.bitmap(data, SYMBOL_SIDE, SYMBOL_SIDE)?;
                canvas.draw_bitmap_with(
                    &bitmap,
                    Rect::new(
                        (slot_left + (slot - side) / 2.0).round(),
                        row.top + ((row.height - side) / 2.0).round(),
                        side,
                        side,
                    ),
                    opacity,
                    Quality::Cubic,
                )?;
            }
            if let Some(letter) = item.command().and_then(crate::desktop::shortcut) {
                let text = letter.to_ascii_uppercase().to_string();
                let hint_run = gfx.text_run(&text, scale, FONT, Weight::Regular, None)?;
                canvas.text(
                    &hint_run.text,
                    Rect::new(
                        (slot_left + (slot - hint_run.width) / 2.0).round(),
                        text_top + ((run.height - hint_run.height) / 2.0).round(),
                        hint_run.width,
                        hint_run.height,
                    ),
                    &hint,
                    &Paint::solid(ink.color().with_alpha(ink.alpha() * HINT_INK * opacity)),
                )?;
            }
            let checked = matches!(
                item,
                MenuItem::Action { checked: true, .. } | MenuItem::Toggle { checked: true, .. }
            );
            if checked {
                // Same size and baseline as the label: a capital has no
                // descender to balance the space below the baseline, so a
                // smaller mark centred in its own box sat a pixel high.
                let side = (18.0 * scale * 0.75).round();
                let mark = TextStyle::new(crate::gfx::icon_font(), 15.0 * scale * 0.75)
                    .align(Align::Center);
                canvas.text(
                    &CHECK_MARK.to_string(),
                    Rect::new(
                        text_left - side - px(6.0),
                        row.top + ((row.height - side) / 2.0).round(),
                        side,
                        side,
                    ),
                    &mark,
                    &Paint::solid(ink.color().with_alpha(ink.alpha() * opacity)),
                )?;
            }
        }
        Ok(())
    }

    /// The shadow the panel casts, painted by hand (kept for reference; live
    /// panels paint `cast_shadow` directly onto `shadow_sprite`).
    #[allow(dead_code)]
    fn shadow(&self, canvas: &D2d, pad: f32) -> Result<()> {
        if pad < 1.0 {
            return Ok(());
        }
        let scale = self.painted.scale;
        let pane = Rect::new(0.0, 0.0, self.width, self.height);
        let drop = (SHADOW_DROP * scale).round();
        cast_shadow(canvas, pane, (CORNER * scale).round(), pad, drop)
    }
}

/// Draws a soft shadow behind `pane`, reaching `pad` pixels outside it.
///
/// Every surface the shell paints itself needs one: a layered window has no
/// frame, and the shadow Windows draws for a frameless one follows the
/// window's rectangle rather than the shape drawn inside it. Rings of the same
/// rounded rectangle, each further out and lighter, stand in for a blur; the
/// alpha is squared so the outermost ring lands on nothing, which is what
/// keeps the shadow's own edge from showing as a faint square on a flat
/// wallpaper.
pub(crate) fn cast_shadow(
    canvas: &D2d,
    pane: Rect,
    radius: f32,
    pad: f32,
    drop: f32,
) -> Result<()> {
    if pad < 1.0 {
        return Ok(());
    }
    for step in 0..SHADOW_STEPS {
        let reach = pad * (step as f32 + 1.0) / SHADOW_STEPS as f32;
        // Counted from the pane outward: a shadow is dense where it leaves the
        // pane and gone where it ends. All rings land on the pane's edge, so
        // the overlap there is the shadow's full strength.
        let t = 1.0 - (step as f32 + 1.0) / SHADOW_STEPS as f32;
        let ink = SHADOW_INK * t * t;
        let alpha = (ink * 255.0).round().clamp(0.0, 255.0) as u8;
        canvas.fill_rounded(
            Rect::new(
                pane.x - reach,
                pane.y - reach + drop,
                pane.width + reach * 2.0,
                pane.height + reach * 2.0,
            ),
            Radius::circular(radius + reach),
            &Paint::solid(muelle_canvas::Color::from_rgba8(0, 0, 0, alpha)),
        )?;
    }
    Ok(())
}

/// Where the highlight band sits for `index`, and how tall it is.
///
/// The wash is square and spans the panel's full width, so a row that stopped
/// at its own box left a stripe of background between the band and the panel's
/// rounded edge — a seam, not the air macOS keeps around a menu item. On the
/// first and last rows the band therefore runs to the panel's edge, where DWM's
/// own rounding trims it; every row in between keeps its box.
fn slab(rows: &[Row], index: usize, panel_height: f32) -> (f32, f32) {
    let Some(row) = rows.get(index) else {
        return (0.0, 0.0);
    };
    let top = if index == 0 { 0.0 } else { row.top };
    let bottom = if index + 1 == rows.len() {
        panel_height
    } else {
        row.top + row.height
    };
    (top, (bottom - top).max(0.0))
}

/// The shell's glass colours, in the drawing layer's own type.
///
/// `glass` speaks `windows::UI::Color` because the compositor's brushes take
/// it; a panel painted by hand needs the same colour in `muelle_canvas`'s
/// form. One conversion, in one place, so the two never drift.
pub(crate) fn paint_color(color: windows::UI::Color) -> muelle_canvas::Color {
    muelle_canvas::Color::from_rgba8(color.R, color.G, color.B, color.A)
}

/// Runs for one panel's labels, made before the panel exists so a submenu can
/// be measured (and therefore placed) before its window is created.
struct Labels {
    /// `None` for separators.
    rows: Vec<Option<TextRun>>,
    width: f32,
    height: f32,
    /// Where every label starts, from the panel's left edge.
    text_left: f32,
}

struct Popup {
    /// `panels[0]` is the root; the last one is the deepest open submenu.
    panels: Vec<Panel>,
    owner: HWND,
    /// Who asked for it: the command has to go back to the right handler.
    kind: Kind,
    /// The compositor the panels were built on. Kept here because the shell's
    /// message loop, which now feeds this menu, has no other way to reach it.
    gfx: Gfx,
    previous: HWND,
    dark: bool,
    scale: f32,
    opened: Instant,
    armed: bool,
    /// Consecutive focus checks that found another window in front.
    missed_focus: u8,
}

/// Where a panel of `height` stands relative to `anchor_y`, inside the monitor.
///
/// `Below` hangs the panel off the anchor and `Above` stands it on top of it.
/// Each direction falls back to the other when its own side runs out — a
/// pointer menu close to the taskbar, a dock menu taller than the desktop —
/// and both clamp, so a panel never leaves the monitor.
fn fit_vertical(
    screen: RECT,
    margin: i32,
    anchor_y: i32,
    gap: i32,
    height: i32,
    place: Place,
) -> i32 {
    let highest = screen.top + margin;
    let lowest = (screen.bottom - margin - height).max(highest);
    match place {
        Place::Below => {
            let below = anchor_y + gap;
            if below + height <= screen.bottom - margin {
                below
            } else {
                (anchor_y - height).max(highest)
            }
        }
        Place::Above => {
            let above = anchor_y - height;
            if above >= highest {
                above
            } else {
                (anchor_y + gap).min(lowest)
            }
        }
    }
}

impl Popup {
    fn open(
        gfx: &Gfx,
        owner: HWND,
        items: &[MenuItem],
        anchor: POINT,
        place: Place,
        dark: bool,
        kind: Kind,
    ) -> Result<Self> {
        let started = Instant::now();
        // SAFETY: Read-only query on our own window.
        let scale = unsafe { GetDpiForWindow(owner) }.max(96) as f32 / 96.0;
        let px = |logical: f32| (logical * scale).round();
        let ink = if dark { Ink::Light } else { Ink::Dark };

        // The monitor is read before the panel is measured: the width comes
        // from the labels, and the monitor is what caps it.
        //
        // Centered on the anchor horizontally, upright inside its monitor
        // vertically — see `fit_vertical` for which side wins.
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `monitor` is a valid structure with its size set.
        unsafe {
            let _ = GetMonitorInfoW(
                MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            );
        }
        let screen: RECT = monitor.rcMonitor;
        let margin = px(MARGIN) as i32;
        let limit = (screen.right - screen.left - margin * 2) as f32;
        let labels = measure(gfx, items, scale, ink, px(MENU_MIN_WIDTH), limit)?;
        let measured = started.elapsed();
        let (width, height) = (labels.width, labels.height);
        let (w, h) = (width as i32, height as i32);
        let left = (anchor.x - w / 2).clamp(
            screen.left + margin,
            (screen.right - margin - w).max(screen.left + margin),
        );
        let top = fit_vertical(screen, margin, anchor.y, px(6.0) as i32, h, place);

        let root = build_panel(gfx, items, labels, dark, scale, left, top, 0.0, 0.0, None)?;
        let built = started.elapsed();
        let hwnd = root.hwnd;

        DISMISSED.store(false, Ordering::Relaxed);
        HAD_FOCUS.store(false, Ordering::Relaxed);
        // SAFETY: Our own window; the previous foreground is restored on close.
        let previous = unsafe {
            let previous = GetForegroundWindow();
            // Pooled menu windows were created at startup; re-assert top of the
            // topmost band so the menu always sits ABOVE full-screen topmost
            // overlays such as Launchpad.
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                0,
                0,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            // In front with the focus, so keys reach it and clicks elsewhere
            // close it, as the native menu does.
            take_foreground(hwnd);
            // Deliberately no `SetCapture`. The desktop's 16 ms poll hit-tests
            // the pointer, highlights rows and picks commands, so the menu does
            // not need the pointer — and asking for it broke both of those: the
            // dock's own hover capture took it away (WM_CAPTURECHANGED closed
            // the menu within a frame), and while the menu did hold it the dock
            // heard no WM_MOUSEMOVE and stopped magnifying.
            SetTimer(Some(hwnd), FOCUS_TIMER, 250, None);
            previous
        };
        // Where the time goes: text layout, panel construction, and the bind
        // plus the one refresh `reveal` waits for. A menu that feels slow
        // should say which of the three it is.
        trace(&format!(
            "open kind={kind:?} measure={measured:?} layout={:?} bind={:?}",
            built - measured,
            started.elapsed() - built
        ));
        Ok(Self {
            panels: vec![root],
            owner,
            kind,
            gfx: gfx.clone(),
            previous,
            dark,
            scale,
            opened: Instant::now(),
            armed: false,
            missed_focus: 0,
        })
    }

    fn owns(&self, hwnd: HWND) -> bool {
        owns_panel_handle(self.panels.iter().map(|panel| panel.hwnd), hwnd)
    }

    fn handle(&mut self, gfx: &Gfx, msg: &MSG) -> Handled {
        let root = self.panels[0].hwnd;
        match msg.message {
            WM_TIMER if msg.hwnd == root && msg.wParam.0 == FOCUS_TIMER => {
                // SAFETY: Read-only query.
                let front = unsafe { GetForegroundWindow() };
                // Only a menu that had the foreground can lose it. One that
                // never got it keeps the mouse capture, and closes on the
                // next click outside.
                if front == root {
                    self.missed_focus = 0;
                } else if HAD_FOCUS.load(Ordering::Relaxed)
                    && self.opened.elapsed() > ARM_DELAY
                {
                    // Two ticks, not one: the foreground goes through a null
                    // window for a moment while a window is created or
                    // destroyed, and closing on that blink made the menu
                    // vanish under the user's hand.
                    self.missed_focus += 1;
                    if self.missed_focus >= 2 {
                        return Handled::Close(None);
                    }
                }
                Handled::Yes
            }
            // Only pointer moves aimed at one of our menu panels belong to
            // the menu. The shell's message loop routes every thread message
            // through `route` first: swallowing the Dock input window's
            // `WM_MOUSEMOVE` here starved Dock magnification down to its
            // 80 ms fallback timer whenever a context menu was open.
            WM_MOUSEMOVE if self.owns(msg.hwnd) => {
                // Through `hit`, the same door the shell's 16 ms poll comes in,
                // so a pointer sample and a mouse message can never disagree
                // about which row is under the cursor. They did: this branch
                // read the client coordinates of the window, which carries the
                // shadow's padding, so it answered one row higher than the
                // poll. The two drove the highlight at once, the band hopped
                // between adjacent rows, and a row with a submenu had that
                // submenu built and torn down every frame it was under the
                // pointer.
                let screen = self.message_point(msg);
                if let Some((panel, hot)) = self.hit(screen) {
                    if let Err(error) = self.set_hot(gfx, panel, hot, true) {
                        eprintln!("muelle: menú: {error:#}");
                    }
                }
                if self.opened.elapsed() > ARM_DELAY {
                    self.armed = true;
                }
                Handled::Yes
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                if self.owns(msg.hwnd) =>
            {
                if self.hit(self.message_point(msg)).is_none() {
                    return Handled::Close(None);
                }
                self.armed = true;
                Handled::Yes
            }
            WM_LBUTTONUP | WM_RBUTTONUP if self.owns(msg.hwnd) => {
                if !self.armed && self.opened.elapsed() < ARM_DELAY {
                    return Handled::Yes;
                }
                let Some((panel, Some(row))) = self.hit(self.message_point(msg)) else {
                    return Handled::Yes;
                };
                self.pick(gfx, panel, row)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if msg.hwnd == root => self.key(gfx, msg.wParam.0 as u16),
            // Letters are handled from WM_KEYDOWN; drop the characters.
            WM_CHAR if msg.hwnd == root => Handled::Yes,
            _ => Handled::No,
        }
    }

    /// Takes the row's command, or opens the submenu hanging off it.
    fn pick(&mut self, gfx: &Gfx, panel: usize, row: usize) -> Handled {
        if self.panels[panel].items[row].is_toggle() {
            if let Some(command) = self.toggle(gfx, panel, row) {
                self.post_toggled(command);
            }
            return Handled::Yes;
        }
        if let Some(items) = self.panels[panel].items[row].submenu_items() {
            if items.is_empty() {
                return Handled::Yes;
            }
            if let Err(error) = self.open_child(gfx, panel, row) {
                eprintln!("muelle: menú: {error:#}");
            }
            return Handled::Yes;
        }
        Handled::Close(self.panels[panel].rows[row].command)
    }

    /// Flips the switch at `row`, if that row is one. Returns its command so the
    /// caller can tell the owner.
    fn toggle(&mut self, gfx: &Gfx, panel: usize, row: usize) -> Option<u32> {
        let item = self.panels.get_mut(panel)?.items.get_mut(row)?;
        let MenuItem::Toggle {
            command, checked, ..
        } = item
        else {
            return None;
        };
        *checked = !*checked;
        let command = *command;
        // The mark is part of the panel's pixels, so flipping a switch is a
        // repaint of the panel it sits in.
        if let Err(error) = self.panels[panel].present(gfx) {
            eprintln!("muelle: menú: {error:#}");
        }
        Some(command)
    }

    fn post_toggled(&self, command: u32) {
        // SAFETY: Posting to our own owner window; both values ride in the
        // parameters.
        unsafe {
            let _ = PostMessageW(
                Some(self.owner),
                MENU_TOGGLED,
                WPARAM(command as usize),
                LPARAM(self.kind as isize),
            );
        }
    }

    /// The screen point a mouse message carries.
    ///
    /// The coordinates in `lParam` are client coordinates of whichever panel
    /// received the message, and a panel's window is larger than the panel by
    /// the shadow's reach. Going through the screen and back through `hit`
    /// keeps one definition of where a panel is.
    fn message_point(&self, msg: &MSG) -> POINT {
        let mut point = POINT {
            x: (msg.lParam.0 & 0xFFFF) as i16 as i32,
            y: ((msg.lParam.0 >> 16) & 0xFFFF) as i16 as i32,
        };
        // SAFETY: our own window; `point` is a live POINT.
        unsafe {
            let _ = ClientToScreen(msg.hwnd, &mut point);
        }
        point
    }

    /// Which panel holds a point given in the root's coordinates.
    fn panel_at(&self, point: (f32, f32)) -> Option<usize> {
        // Deepest first: a submenu may overlap its parent's edge.
        self.panels
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, panel)| {
                let (dx, dy) = (point.0 - panel.dx, point.1 - panel.dy);
                (dx >= 0.0 && dy >= 0.0 && dx < panel.width && dy < panel.height).then_some(index)
            })
    }

    /// Where a screen point lands: the deepest panel, and the row under it.
    ///
    /// `None` for the panel means padding or a separator; `None` for the whole
    /// point means it is off the menu. The poll shares this with the click
    /// path, so hovering and clicking can never disagree about a row.
    fn hit(&self, screen: POINT) -> Option<(usize, Option<usize>)> {
        let root = self.panels[0].hwnd;
        let mut client = screen;
        // SAFETY: Our own window; `client` is a live POINT. A failure leaves
        // the screen coordinates in place, which simply miss every panel.
        let _ = unsafe { ScreenToClient(root, &mut client) };
        // The window carries the shadow as well, so its client origin sits one
        // shadow's reach above and left of the panel's own origin.
        let pad = (SHADOW_PAD * self.panels[0].painted.scale).round();
        let point = (client.x as f32 - pad, client.y as f32 - pad);
        let panel = self.panel_at(point)?;
        let local = point.1 - self.panels[panel].dy;
        Some((panel, self.panels[panel].row_at(local)))
    }

    fn key(&mut self, gfx: &Gfx, key: u16) -> Handled {
        let deepest = self.panels.len() - 1;
        match key {
            k if k == VK_ESCAPE.0 => {
                if deepest > 0 {
                    self.close_deeper(deepest - 1);
                    Handled::Yes
                } else {
                    Handled::Close(None)
                }
            }
            k if k == VK_RETURN.0 || k == VK_SPACE.0 => match self.panels[deepest].hot {
                Some(row) => self.pick(gfx, deepest, row),
                None => Handled::Yes,
            },
            k if k == VK_DOWN.0 => {
                self.step(gfx, deepest, 1);
                Handled::Yes
            }
            k if k == VK_UP.0 => {
                self.step(gfx, deepest, -1);
                Handled::Yes
            }
            k if k == VK_HOME.0 => {
                self.panels[deepest].hot = None;
                self.step(gfx, deepest, 1);
                Handled::Yes
            }
            k if k == VK_END.0 => {
                self.panels[deepest].hot = None;
                self.step(gfx, deepest, -1);
                Handled::Yes
            }
            // Right opens the submenu under the selection; Left walks back out.
            k if k == VK_RIGHT.0 => {
                match self.panels[deepest].hot {
                    Some(row) => {
                        if self.panels[deepest].items[row].submenu_items().is_some() {
                            if let Err(error) = self.open_child(gfx, deepest, row) {
                                eprintln!("muelle: menú: {error:#}");
                            }
                        }
                    }
                    None => {}
                }
                Handled::Yes
            }
            k if k == VK_LEFT.0 => {
                if deepest > 0 {
                    self.close_deeper(deepest - 1);
                }
                Handled::Yes
            }
            _ => {
                // SAFETY: Pure key translation.
                let typed = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_CHAR) };
                let Some(typed) =
                    char::from_u32(typed & 0xFFFF).map(|c| c.to_lowercase().next().unwrap_or(c))
                else {
                    return Handled::Yes;
                };
                // As the native menu: a letter picks the item it underlines.
                let rows = &self.panels[deepest].rows;
                let matches: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.enabled && row.mnemonic == Some(typed))
                    .map(|(index, _)| index)
                    .collect();
                match matches.as_slice() {
                    [only] => {
                        let only = *only;
                        if self.panels[deepest].items[only].submenu_items().is_some() {
                            if let Err(error) = self.open_child(gfx, deepest, only) {
                                eprintln!("muelle: menú: {error:#}");
                            }
                            Handled::Yes
                        } else {
                            Handled::Close(self.panels[deepest].rows[only].command)
                        }
                    }
                    [] => Handled::Yes,
                    many => {
                        let hot = self.panels[deepest].hot;
                        let next = many
                            .iter()
                            .copied()
                            .find(|&index| hot.is_none_or(|hot| index > hot))
                            .unwrap_or(many[0]);
                        if let Err(error) = self.set_hot(gfx, deepest, Some(next), true) {
                            eprintln!("muelle: menú: {error:#}");
                        }
                        Handled::Yes
                    }
                }
            }
        }
    }

    /// Moves the selection to the next enabled row of `panel`, wrapping.
    fn step(&mut self, gfx: &Gfx, panel: usize, by: isize) {
        let count = self.panels[panel].rows.len() as isize;
        if count == 0 {
            return;
        }
        let mut index = self.panels[panel]
            .hot
            .map_or(if by > 0 { -1 } else { count }, |hot| hot as isize);
        for _ in 0..count {
            index = (index + by).rem_euclid(count);
            if self.panels[panel].rows[index as usize].enabled {
                let hot = Some(index as usize);
                if let Err(error) = self.set_hot(gfx, panel, hot, false) {
                    eprintln!("muelle: menú: {error:#}");
                }
                return;
            }
        }
    }

    /// Highlights `hot` in `panel`, and, when `open_children` is set, opens or
    /// closes the panel hanging off it the way hovering a menu does.
    fn set_hot(
        &mut self,
        gfx: &Gfx,
        panel: usize,
        hot: Option<usize>,
        open_children: bool,
    ) -> Result<()> {
        if self.panels[panel].hot != hot {
            self.panels[panel].hot = hot;
            // The band is painted with the labels, so moving it is a repaint.
            // It costs one small frame and a blit, and in exchange the panel
            // is never a window with content on the way.
            self.panels[panel].present(gfx)?;
        }
        if open_children {
            self.sync_children(gfx, panel)?;
        }
        Ok(())
    }

    /// Makes the open panels below `panel` match the row it has highlighted.
    fn sync_children(&mut self, gfx: &Gfx, panel: usize) -> Result<()> {
        let hot = self.panels[panel].hot;
        let has_submenu = hot
            .and_then(|row| self.panels[panel].items.get(row))
            .is_some_and(|item| item.submenu_items().is_some() && item.enabled());
        if has_submenu {
            // Already showing this row's submenu? Panels are opened in order,
            // so the child of `panel` is always `panel + 1`.
            let showing = self.panels.len() > panel + 1
                && self.panels[panel + 1].parent == Some((panel, hot.unwrap_or(0)));
            if !showing {
                self.close_deeper(panel);
                self.open_child(gfx, panel, hot.unwrap_or(0))?;
            }
        } else {
            self.close_deeper(panel);
        }
        Ok(())
    }

    /// Builds the submenu hanging off `row` and places it beside `panel`.
    fn open_child(&mut self, gfx: &Gfx, panel: usize, row: usize) -> Result<()> {
        // Already open for this exact parent row? Keep it intact so clicking
        // or re-hovering a submenu row never tears down and flashes the panel.
        if self.panels.len() > panel + 1 && self.panels[panel + 1].parent == Some((panel, row)) {
            return Ok(());
        }
        let items = match self.panels[panel].items[row].submenu_items() {
            Some(items) if !items.is_empty() => items.to_vec(),
            _ => return Ok(()),
        };
        self.close_deeper(panel);

        let ink = if self.dark { Ink::Light } else { Ink::Dark };
        let screen = self.screen();
        let margin = (MARGIN * self.scale).round() as i32;
        // Never narrower than the root and never wider than the monitor: a
        // submenu is another panel of the same menu, not a second size class,
        // but a long verb in it still gets the room it needs.
        let root_width = self.panels[0].width;
        let limit = (screen.right - screen.left - margin * 2) as f32;
        let labels = measure(gfx, &items, self.scale, ink, root_width, limit)?;
        let (width, height) = (labels.width, labels.height);

        let parent = &self.panels[panel];
        let row_top = parent.y + parent.rows[row].top as i32;
        // Beside the parent, top-aligned with the row that opened it.
        let mut x = parent.x + parent.width as i32 - (INSET * self.scale).round() as i32;
        if x + width as i32 > screen.right - margin {
            x = parent.x - width as i32 + (INSET * self.scale).round() as i32;
        }
        let x = x.max(screen.left + margin);
        let y = row_top
            .min(screen.bottom - margin - height as i32)
            .max(screen.top + margin);

        let dx = parent.dx + (x - parent.x) as f32;
        let dy = parent.dy + (y - parent.y) as f32;
        let child = build_panel(
            gfx,
            &items,
            labels,
            self.dark,
            self.scale,
            x,
            y,
            dx,
            dy,
            Some((panel, row)),
        )?;
        self.panels.push(child);
        Ok(())
    }

    /// Parks every panel deeper than `panel`.
    fn close_deeper(&mut self, panel: usize) {
        while self.panels.len() > panel + 1 {
            if let Some(panel) = self.panels.pop() {
                park_window(panel.window);
            }
        }
    }

    fn screen(&self) -> RECT {
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let anchor = POINT {
            x: self.panels[0].x,
            y: self.panels[0].y,
        };
        // SAFETY: `monitor` is a valid structure with its size set.
        unsafe {
            let _ = GetMonitorInfoW(
                MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            );
        }
        monitor.rcMonitor
    }

    /// Tears the panel down and reports where the choice goes.
    fn close(self, chose: bool) -> (HWND, Kind) {
        let (owner, kind) = (self.owner, self.kind);
        // One line per menu: what closed it and whether it had the focus.
        // The desktop leaves the session with no foreground window, so a menu
        // that never got one has to keep working on the mouse alone.
        eprintln!(
            "[menu] closed: chose={chose} focus={} open={:?}",
            HAD_FOCUS.load(Ordering::Relaxed),
            self.opened.elapsed()
        );
        // SAFETY: Our own window for the timer, and the capture we took.
        unsafe {
            let _ = KillTimer(Some(self.panels[0].hwnd), FOCUS_TIMER);
            let _ = ReleaseCapture();
            if !chose {
                // Dismissing without a selection gives the focus back, as macOS does.
                let _ = SetForegroundWindow(self.previous);
            }
        }
        // The windows stay: the next menu takes them back with their bitmaps
        // already made, so opening one is a paint and a call.
        for panel in self.panels.into_iter().rev() {
            park_window(panel.window);
        }
        (owner, kind)
    }
}

/// Shared membership check behind [`Popup::owns`], testable without creating
/// windows (opening a real `Popup` calls `take_foreground` and steals focus).
fn owns_panel_handle(handles: impl IntoIterator<Item = HWND>, hwnd: HWND) -> bool {
    handles.into_iter().any(|panel| panel == hwnd)
}

#[derive(Debug)]
enum Handled {
    No,
    Yes,
    Close(Option<u32>),
}

/// One panel's label brushes and size.
///
/// `floor` is the narrowest the panel may be and `limit` the widest the monitor
/// allows; between them the width comes from the longest label. A label is only
/// re-cut when even `limit` cannot hold it, so a third-party verb is shown whole
/// instead of ending in an ellipsis beside its own empty space.
fn measure(
    gfx: &Gfx,
    items: &[MenuItem],
    scale: f32,
    _ink: Ink,
    floor: f32,
    limit: f32,
) -> Result<Labels> {
    let px = |logical: f32| (logical * scale).round();
    let disclosure = items
        .iter()
        .any(|item| item.submenu_items().is_some_and(|items| !items.is_empty()));

    let checked = items.iter().any(|item| {
        matches!(
            item,
            MenuItem::Action { checked: true, .. } | MenuItem::Toggle { checked: true, .. }
        )
    }) || items.iter().any(MenuItem::is_toggle);
    // One inset for every panel. A menu whose rows happen to carry pictures
    // used to indent its labels to clear them while a menu without any hugged
    // the left edge, so two panels side by side in the same session had their
    // text on different columns. The gutter is reserved whether or not a row
    // fills it, and the check mark sits in that same column.
    let text_left = TEXT_LEFT_ICON.max(if checked { TEXT_LEFT_CHECKED } else { 0.0 });
    let shortcuts = items
        .iter()
        .any(|item| item.command().and_then(crate::desktop::shortcut).is_some());

    // The right-hand columns are reserved by what this panel actually shows: a
    // menu with no chevrons should not pay for the chevron's column.
    let mut right = px(TEXT_RIGHT);
    if disclosure || shortcuts {
        right = right.max(px(RIGHT_SLOT_RIGHT) + px(RIGHT_SLOT));
    }
    let chrome = px(text_left) + right;

    // Measured unconstrained first: only then is it known how wide the panel
    // has to be, and the answer is what its longest row needs.
    let mut rows = Vec::with_capacity(items.len());
    let mut widest = 0.0f32;
    for item in items {
        rows.push(match item.label() {
            None => None,
            Some(label) => {
                let (text, _) = strip_mnemonic(label);
                let run = gfx.text_run(&text, scale, FONT, LABEL_WEIGHT, None)?;
                widest = widest.max(run.width);
                Some(run)
            }
        });
    }

    let width = (widest + chrome).max(floor).min(limit.max(floor));
    let room = (width - chrome).max(1.0);
    for (slot, item) in rows.iter_mut().zip(items) {
        if !slot.as_ref().is_some_and(|brush| brush.width > room) {
            continue;
        }
        if let Some(label) = item.label() {
            let (text, _) = strip_mnemonic(label);
            *slot = Some(gfx.text_run(&text, scale, FONT, LABEL_WEIGHT, Some(room))?);
        }
    }
    let mut height = px(PAD_Y) * 2.0;
    for item in items {
        height += px(match item {
            MenuItem::Separator => SEPARATOR,
            _ => ROW,
        });
    }
    Ok(Labels {
        rows,
        width,
        height,
        text_left,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_panel(
    gfx: &Gfx,
    items: &[MenuItem],
    labels: Labels,
    dark: bool,
    scale: f32,
    x: i32,
    y: i32,
    dx: f32,
    dy: f32,
    parent: Option<(usize, usize)>,
) -> Result<Panel> {
    let probe = std::env::var_os("WINOVA_MENU_PROBE").is_some();
    let started = Instant::now();
    let px = |logical: f32| (logical * scale).round();
    let (width, height) = (labels.width, labels.height);

    // Rows first: their tops are what the band under the pointer is cut from,
    // and the band is painted before the labels are.
    let mut rows = Vec::with_capacity(items.len());
    let mut top = px(PAD_Y);
    for item in items {
        let row_height = px(match item {
            MenuItem::Separator => SEPARATOR,
            _ => ROW,
        });
        rows.push(Row {
            command: item.command(),
            enabled: item.enabled(),
            // A label can carry its own `&` mnemonic; otherwise the row answers
            // to the letter shown in its shortcut column, so what is drawn and
            // what the keyboard does are one thing.
            mnemonic: item
                .label()
                .and_then(|label| strip_mnemonic(label).1)
                .or_else(|| item.command().and_then(crate::desktop::shortcut)),
            top,
            height: row_height,
        });
        top += row_height;
    }

    let glass = muelle_shell::system::transparency_enabled()
        && crate::effects::blur(crate::app::glass_blur());
    let painted = Painted {
        runs: labels.rows,
        text_left: labels.text_left,
        dark,
        glass,
        scale,
    };

    let mut panel = Panel {
        hwnd: HWND::default(),
        window: take_window(gfx, dark)?,
        rows,
        items: items.to_vec(),
        painted,
        x,
        y,
        dx,
        dy,
        width,
        height,
        parent,
        hot: None,
    };
    panel.hwnd = panel.window.hwnd();
    panel.present(gfx)?;
    if probe {
        eprintln!("[menu] panel {0:?}", started.elapsed());
    }
    Ok(panel)
}

// Windows kept warm between menus.
thread_local! {
    static WARM: RefCell<Vec<MenuWindow>> = const { RefCell::new(Vec::new()) };
}

/// How many windows stay warm. A menu nests one submenu deep, so four covers
/// the widest case with one to spare.
const WARM_LIMIT: usize = 4;

/// Takes a window for a panel: a warm one when there is one, otherwise a new
/// one. Both are painted the same way, so there is no cold case to handle.
fn take_window(gfx: &Gfx, dark: bool) -> Result<MenuWindow> {
    if let Some(mut window) = WARM.with(|pool| pool.borrow_mut().pop()) {
        window.hide();
        return Ok(window);
    }
    create_window(gfx, dark)
}

/// Fills the pool before the first menu is asked for (no-op when Gfx isn't
/// ready yet; menus warm themselves on first open).
pub fn warm_up(_count: usize) {}

/// Parks a panel's window for the next menu instead of destroying it.
fn park_window(mut window: MenuWindow) {
    window.hide();
    WARM.with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.len() < WARM_LIMIT {
            pool.push(window);
        } else {
            // SAFETY: not parked above, so this is the last owner of the
            // window; dropping it releases the composition target.
            unsafe {
                let _ = DestroyWindow(window.hwnd());
            }
        }
    });
}

fn create_window(gfx: &Gfx, dark: bool) -> Result<MenuWindow> {
    static CLASS: OnceLock<()> = OnceLock::new();
    // SAFETY: The class is registered once with a procedure that lives for
    // the whole process; the window is configured before it is shown.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaMenu");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                style: WNDCLASS_STYLES::default(),
                lpfnWndProc: Some(menu_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("Winova"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        // Enable native Windows 11 live `CreateHostBackdropBrush()` BEFORE
        // `CreateDesktopWindowTarget`, stripping window-level DWM shadow/frame.
        let host_backdrop = window_frame::card_backdrop(hwnd, dark);
        let c = gfx.compositor.clone();
        let target = c
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, true)?;

        let root = c.CreateContainerVisual()?;
        root.SetIsVisible(false)?;

        let shadow_sprite = c.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&shadow_sprite)?;

        let glass_clip = c.CreateRoundedRectangleGeometry()?;
        let glass_host = c.CreateContainerVisual()?;
        glass_host.SetClip(&c.CreateGeometricClipWithGeometry(&glass_clip)?)?;
        let backdrop_sprite = if host_backdrop {
            c.CreateHostBackdropBrush().ok().and_then(|brush| {
                let sp = c.CreateSpriteVisual().ok()?;
                sp.SetRelativeSizeAdjustment(Vector2::new(1.0, 1.0)).ok()?;
                sp.SetBrush(&brush).ok()?;
                glass_host.Children().ok()?.InsertAtTop(&sp).ok()?;
                Some(sp)
            })
        } else {
            None
        };
        let tint_sprite = c.CreateSpriteVisual()?;
        tint_sprite.SetRelativeSizeAdjustment(Vector2::new(1.0, 1.0))?;
        glass_host.Children()?.InsertAtTop(&tint_sprite)?;
        root.Children()?.InsertAtTop(&glass_host)?;

        let content_sprite = c.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&content_sprite)?;

        target.SetRoot(&root)?;
        Ok(MenuWindow {
            hwnd,
            _target: target,
            compositor: c,
            root,
            shadow_sprite,
            glass_host,
            glass_clip,
            backdrop_sprite,
            tint_sprite,
            content_sprite,
            _shadow_brush: None,
            _content_brush: None,
            shown: false,
            last_shadow_key: (0, 0, 0),
        })
    }
}

unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (w.0 & 0xFFFF) as u32;
            if state == WA_ACTIVE && unsafe { GetForegroundWindow() } == hwnd {
                HAD_FOCUS.store(true, Ordering::Relaxed);
            } else if state == WA_INACTIVE && HAD_FOCUS.load(Ordering::Relaxed) {
                // Only a menu that was in the foreground can lose it. One that
                // never got there — the desktop leaves the session with no
                // foreground window — has nothing to lose.
                DISMISSED.store(true, Ordering::Relaxed);
            }
        }
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize => {
            DISMISSED.store(true, Ordering::Relaxed);
        }
        WM_CANCELMODE => DISMISSED.store(true, Ordering::Relaxed),
        WM_SETCURSOR => {
            // SAFETY: The stock arrow cursor is owned by Windows.
            if let Ok(arrow) = unsafe { LoadCursorW(None, IDC_ARROW) } {
                unsafe { SetCursor(Some(arrow)) };
            }
            return LRESULT(1);
        }
        _ => {}
    }
    // SAFETY: Default handling for our own window.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// The label without its `&` marker, and the letter it marked.
fn strip_mnemonic(label: &str) -> (String, Option<char>) {
    let mut text = String::with_capacity(label.len());
    let mut mnemonic = None;
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('&') => text.push('&'),
            Some(next) => {
                mnemonic.get_or_insert(next.to_lowercase().next().unwrap_or(next));
                text.push(next);
            }
            None => {}
        }
    }
    (text, mnemonic)
}


/* ---------------------------------------------------------- Native menu */

fn show_native(
    owner: HWND,
    items: &[MenuItem],
    anchor: POINT,
    place: Place,
    dark: bool,
) -> Option<u32> {
    apply_theme(dark);
    // SAFETY: The menu is destroyed before returning, and strings live through each call.
    unsafe {
        let menu = append_menu(items)?;

        // Without making the window foreground, TrackPopupMenu does not dismiss
        // the menu when the user clicks outside it.
        let previous = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        // `TPM_*ALIGN` names the anchor's edge, not the menu's: a menu that
        // stands on the dock is bottom-aligned to it.
        let (align, y) = match place {
            Place::Below => (TPM_TOPALIGN, anchor.y + 6),
            Place::Above => (TPM_BOTTOMALIGN, anchor.y),
        };
        let chosen = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | align | TPM_CENTERALIGN).0,
            anchor.x,
            y,
            owner,
            None,
        );
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        let chosen = u32::try_from(chosen.0).ok().filter(|&command| command != 0);
        if chosen.is_none() {
            // Dismissing without a selection restores the previous focus, as in macOS.
            let _ = SetForegroundWindow(previous);
        }
        chosen
    }
}

/// Builds an `HMENU` for `items`, recursing into submenus. Destroying the
/// returned menu destroys the nested ones.
unsafe fn append_menu(
    items: &[MenuItem],
) -> Option<windows::Win32::UI::WindowsAndMessaging::HMENU> {
    // SAFETY: A fresh popup menu; every string outlives its call.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for item in items {
            let _ = match item {
                MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                MenuItem::Submenu {
                    label,
                    items,
                    enabled,
                    ..
                } => {
                    let child = append_menu(items)?;
                    let mut flags = MF_POPUP;
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    AppendMenuW(
                        menu,
                        flags,
                        child.0 as usize,
                        &HSTRING::from(label.as_str()),
                    )
                }
                MenuItem::Action {
                    command,
                    label,
                    checked,
                    enabled,
                    ..
                }
                | MenuItem::Toggle {
                    command,
                    label,
                    checked,
                    enabled,
                    ..
                } => {
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    AppendMenuW(
                        menu,
                        flags,
                        *command as usize,
                        &HSTRING::from(label.as_str()),
                    )
                }
            };
        }
        Some(menu)
    }
}

/// Windows has no public API for dark Win32 menus, so this uses `uxtheme.dll`
/// functions by ordinal, as Windows Terminal and Notepad++ do. If unavailable
/// on another Windows version, the menu remains light.
fn apply_theme(dark: bool) {
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;

    static FUNCTIONS: OnceLock<Option<(SetPreferredAppMode, FlushMenuThemes)>> = OnceLock::new();
    let functions = FUNCTIONS.get_or_init(|| {
        // SAFETY: Functions exported at these ordinals have these signatures
        // since Windows 10 1903, and the library is never unloaded.
        unsafe {
            let module = LoadLibraryW(w!("uxtheme.dll")).ok()?;
            let set = GetProcAddress(module, PCSTR(135 as *const u8))?;
            let flush = GetProcAddress(module, PCSTR(136 as *const u8))?;
            Some((
                std::mem::transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppMode>(
                    set,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemes>(flush),
            ))
        }
    });
    if let Some((set, flush)) = functions {
        // SAFETY: The function is resolved from the loaded module using its documented ordinal.
        unsafe {
            set(if dark { FORCE_DARK } else { FORCE_LIGHT });
            flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuItem, Row, slab, strip_mnemonic};

    fn rows(count: usize) -> Vec<Row> {
        (0..count)
            .map(|index| Row {
                command: Some(index as u32),
                enabled: true,
                mnemonic: None,
                top: 4.0 + index as f32 * 25.0,
                height: 25.0,
            })
            .collect()
    }

    #[test]
    fn the_highlight_should_stop_at_the_row_inside_the_panel() {
        let rows = rows(4);
        // 4 rows of 25 with 4 px of padding top and bottom.
        let panel = 8.0 + 4.0 * 25.0;
        let (top, height) = slab(&rows, 1, panel);
        assert_eq!((top, height), (29.0, 25.0));
    }

    #[test]
    fn the_first_and_last_rows_should_reach_the_panels_edges() {
        let rows = rows(4);
        let panel = 8.0 + 4.0 * 25.0;
        let (top, height) = slab(&rows, 0, panel);
        assert_eq!((top, height), (0.0, 29.0));
        let (top, height) = slab(&rows, 3, panel);
        assert_eq!((top, height), (79.0, panel - 79.0));
    }

    #[test]
    fn a_single_row_menu_is_both_first_and_last() {
        let rows = rows(1);
        let panel = 8.0 + 25.0;
        assert_eq!(slab(&rows, 0, panel), (0.0, panel));
    }

    #[test]
    fn strip_mnemonic_should_drop_the_marker_and_keep_its_letter() {
        assert_eq!(
            strip_mnemonic("Mostrar &escritorio"),
            ("Mostrar escritorio".to_owned(), Some('e'))
        );
        assert_eq!(
            strip_mnemonic("Show &Desktop"),
            ("Show Desktop".to_owned(), Some('d'))
        );
        assert_eq!(strip_mnemonic("A && B"), ("A & B".to_owned(), None));
    }

    #[test]
    fn a_submenu_row_has_no_command_but_keeps_its_children() {
        let item = MenuItem::submenu("New", vec![MenuItem::action(7, "Folder")]);
        assert!(item.submenu_items().is_some());
        assert_eq!(item.label(), Some("New"));
        assert!(item.enabled());
        assert!(MenuItem::Separator.submenu_items().is_none());
    }

    fn screen() -> windows::Win32::Foundation::RECT {
        windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }

    #[test]
    fn a_menu_that_stands_on_the_dock_grows_upwards_even_when_it_fits_below() {
        // 1080p, dock's top edge at 1000, a four-row menu: 120 px would have
        // fitted under the anchor, which is exactly how it ended up on top of
        // the dock. Standing on the anchor puts it at 880.
        let top = super::fit_vertical(screen(), 8, 1000, 6, 120, super::Place::Above);
        assert_eq!(top, 880);
    }

    #[test]
    fn an_upward_menu_flips_down_when_the_monitor_has_no_room_above() {
        let top = super::fit_vertical(screen(), 8, 40, 6, 200, super::Place::Above);
        assert_eq!(top, 46);
    }

    #[test]
    fn a_pointer_menu_still_opens_below_and_flips_only_at_the_bottom() {
        let top = super::fit_vertical(screen(), 8, 300, 6, 200, super::Place::Below);
        assert_eq!(top, 306);
        let top = super::fit_vertical(screen(), 8, 1000, 6, 200, super::Place::Below);
        assert_eq!(top, 800);
    }

    #[test]
    fn popup_owns_only_its_own_panels() {
        use windows::Win32::Foundation::HWND;
        let root = HWND(0x1001 as *mut core::ffi::c_void);
        let submenu = HWND(0x1002 as *mut core::ffi::c_void);
        let dock_input = HWND(0x2001 as *mut core::ffi::c_void);
        let panels = [root, submenu];

        assert!(super::owns_panel_handle(panels, root));
        assert!(super::owns_panel_handle(panels, submenu), "submenu panels belong too");
        assert!(
            !super::owns_panel_handle(panels, dock_input),
            "Dock input HWND is not a menu panel, so WM_MOUSEMOVE falls through to Handled::No"
        );
        assert!(!super::owns_panel_handle(panels, HWND::default()));
        assert!(!super::owns_panel_handle(Vec::new(), root));
    }
}
