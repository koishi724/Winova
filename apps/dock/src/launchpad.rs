//! Winova Launchpad: every installed app on a blurred desktop.
//!
//! Referenced in behavior and composition from GlassDock (MIT): a single
//! blurred backdrop, a plain grid, page dots and search. The implementation
//! is ours, on DirectComposition, so it opens without a WebView or a second
//! runtime. Folders are made by dropping one app onto another.

use crate::type_scale::{CAPTION, HERO_CUE, LABEL, STRONG};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_core::spring::Spring;
use muelle_shell::{
    apps::{self, AppEntry},
    launcher,
    system::{primary_monitor, uses_light_theme},
};
use serde::{Deserialize, Serialize};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionSurfaceBrush, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
            ShapeVisual, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmFlush, DwmSetWindowAttribute},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{AttachThreadInput, GetCurrentThreadId},
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::{
                Ime::{
                    CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR, HIMC,
                    IME_COMPOSITION_STRING, ImmGetCompositionStringW, ImmGetContext,
                    ImmReleaseContext, ImmSetCompositionWindow,
                },
                KeyboardAndMouse::{
                    SetFocus, VK_BACK, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT,
                    VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_UP,
                },
            },
            Shell::{
                FOLDERID_AppsFolder, FOLDERID_CommonPrograms, FOLDERID_Programs, KF_FLAG_DEFAULT,
                SHCNE_ASSOCCHANGED, SHCNE_CREATE, SHCNE_DELETE, SHCNE_RENAMEITEM, SHCNE_RMDIR,
                SHCNE_UPDATEDIR, SHCNRF_InterruptLevel, SHCNRF_ShellLevel,
                SHChangeNotifyDeregister, SHChangeNotifyEntry, SHChangeNotifyRegister,
                SHGetKnownFolderIDList,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GWL_EXSTYLE,
                GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId,
                HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IsWindowVisible,
                KillTimer, LoadCursorW, MA_ACTIVATE, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
                PostQuitMessage, RegisterClassW, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE,
                WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
                WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEHWHEEL,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER,
                WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    assets::Visuals,
    gfx::{Gfx, Ink, LabelBrush},
    strings, window_frame,
};

const ICON_LOGICAL: f32 = 70.0;
const SELECTION_HALO: f32 = 18.0;
const TILE_W: f32 = 138.0;
const TILE_H: f32 = 132.0;
/// Application names: the ladder's `LABEL`, not `BODY`, because the tile is
/// 96 px wide and a body-size name would clip against its neighbours.
const LABEL_FONT: f32 = crate::type_scale::LABEL;
const SEARCH_W: f32 = 420.0;
const SEARCH_H: f32 = 38.0;
const SEARCH_FONT: f32 = crate::type_scale::STRONG;
/// Where the search field sits, and where the grid starts below it.
const SEARCH_TOP: f32 = 72.0;
/// The folder's name, above its grid, is also the button that renames it.
const TITLE_FONT: f32 = crate::type_scale::TITLE;
const TITLE_TOP: f32 = 120.0;
const GRID_TOP: f32 = 156.0;
const OMEGA: f32 = 60.0;
/// Pages slide; a folder's contents grow out of its icon. Both use this.
const SLIDE_OMEGA: f32 = 34.0;
/// How small a folder's contents start (and end) while it opens.
const ZOOM_FROM: f32 = 0.86;
/// A mouse notch. Touchpads send fractions of it, which add up.
const WHEEL_DELTA: f32 = 120.0;
/// Wheel deltas older than this are forgotten, so a slow two-finger drift
/// does not suddenly complete a page turn minutes later.
const WHEEL_MEMORY: Duration = Duration::from_millis(400);
const ICONS_READY: u32 = 0x8000 + 41;
const ICON_SIDE: u32 = 128;
const ARM_DELAY: Duration = Duration::from_millis(140);
const DRAG_START: f32 = 9.0;
/// Holding a tile this long turns the drag into an arrangement: the tile can
/// be dropped anywhere, not just onto another icon.
const HOLD_TO_ARRANGE: Duration = Duration::from_millis(430);
const ARRANGE_TIMER: usize = 4;
/// How close to the window edge a dragged tile has to be for the grid to page
/// along with it. Generously wide so dragging toward either side turns pages
/// comfortably without hugging the very last pixels.
const ARRANGE_EDGE: f32 = 210.0;
/// Resting in the band this long turns the first page.
const EDGE_DWELL: Duration = Duration::from_millis(240);
/// Minimum settle time before committing a new dodge slot during fast drags,
/// preventing surrounding tiles from twitching back and forth.
const DODGE_DEBOUNCE: Duration = Duration::from_millis(65);
/// A pointer that stays in the band keeps turning pages, at this pace. Slower
/// than one page per slide on purpose: at slide pace a held tile raced through
/// four pages before the eye caught the first one.
const EDGE_REPEAT: Duration = Duration::from_millis(320);
/// Leaving the band by this much re-arms it; a few pixels of jitter near the
/// line must not, or a held tile would never let go of the edge.
const EDGE_RELEASE: f32 = 26.0;
/// The chevron shown on the side the grid is about to page to.
const EDGE_CUE_SIDE: f32 = 34.0;
/// How much the whole board grows and how far it drifts towards the
/// bottom-right corner while an app is being launched, as a fraction of the
/// screen. A short move, not a flight: it has to read as "the launcher hands
/// the click over", not as a slide transition.
const LAUNCH_GROW: f32 = 0.05;
const LAUNCH_DRIFT: f32 = 0.05;
const LAUNCH_OMEGA: f32 = 22.0;
/// An idle page dot, as a fraction of the selected one. One geometry serves
/// both, so a page turn is a scale, not a rebuild.
const DOT_IDLE: f32 = 0.7;
/// One row of the right-click menu, in logical pixels.
const MENU_ROW: f32 = 32.0;
/// The hide badge drawn on every tile while the board is open.
const BADGE_SIDE: f32 = 21.0;
const CARET_TIMER: usize = 3;
const CARET_BLINK: u32 = 530;
const NAME_LIMIT: usize = 40;
/// Where the window waits between openings.
const PARKED: i32 = -32_000;
/// Messages handled per frame. The modal loop takes messages for the whole
/// process, so an unbounded drain can starve the animation.
const MESSAGES_PER_FRAME: u32 = 48;

thread_local! {
    static PAD: RefCell<Option<Pad>> = const { RefCell::new(None) };
    static PAD_IME_EVENTS: RefCell<Vec<ImeEvent>> = const { RefCell::new(Vec::new()) };
    static PAD_CARET: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImeEvent {
    Start,
    Composition {
        result: Option<String>,
        comp: Option<String>,
    },
    End,
    Char(char),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ImeState {
    active: bool,
    composing: String,
    pending_commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImeAction {
    None,
    ComposingChanged,
    Commit(String),
    TypedChar(char),
}

impl ImeState {
    fn reset(&mut self) {
        self.active = false;
        self.composing.clear();
        self.pending_commit.clear();
    }

    fn is_composing(&self) -> bool {
        self.active || !self.composing.is_empty()
    }

    fn apply(&mut self, event: ImeEvent) -> ImeAction {
        match event {
            ImeEvent::Start => {
                self.active = true;
                if !self.composing.is_empty() {
                    self.composing.clear();
                    ImeAction::ComposingChanged
                } else {
                    ImeAction::None
                }
            }
            ImeEvent::Composition { result, comp } => {
                if let Some(text) = result {
                    self.composing.clear();
                    if !text.is_empty() {
                        self.pending_commit.push_str(&text);
                        ImeAction::Commit(text)
                    } else {
                        ImeAction::ComposingChanged
                    }
                } else if let Some(text) = comp {
                    if self.composing != text {
                        self.composing = text;
                        ImeAction::ComposingChanged
                    } else {
                        ImeAction::None
                    }
                } else {
                    ImeAction::None
                }
            }
            ImeEvent::End => {
                self.active = false;
                if !self.composing.is_empty() {
                    self.composing.clear();
                    ImeAction::ComposingChanged
                } else {
                    ImeAction::None
                }
            }
            ImeEvent::Char(ch) => {
                if let Some(rest) = self.pending_commit.strip_prefix(ch) {
                    self.pending_commit = rest.to_owned();
                    return ImeAction::None;
                }
                if self.is_composing() && ch.is_ascii() {
                    return ImeAction::None;
                }
                if !ch.is_ascii() && !self.composing.is_empty() {
                    self.composing.clear();
                }
                if !self.pending_commit.is_empty() {
                    self.pending_commit.clear();
                }
                if ch >= ' ' && ch != '\u{7f}' {
                    ImeAction::TypedChar(ch)
                } else {
                    ImeAction::None
                }
            }
        }
    }
}

fn push_pad_ime_event(hwnd: HWND, event: ImeEvent) {
    let wake = PAD_IME_EVENTS.with(|queue| {
        let mut queue = queue.borrow_mut();
        let was_empty = queue.is_empty();
        queue.push(event);
        was_empty
    });
    if wake {
        // SAFETY: `hwnd` is our own Launchpad window; `IME_WAKE` wakes `GetMessageW`
        // if a non-queued `SendMessageW` IME event arrived while the loop was idle.
        unsafe {
            let _ = PostMessageW(Some(hwnd), IME_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

fn clear_pad_ime_events() {
    PAD_IME_EVENTS.with(|queue| queue.borrow_mut().clear());
}

fn position_ime_window(hwnd: HWND, (x, y): (i32, i32)) {
    // SAFETY: The IME context belongs to this window and is released here.
    unsafe {
        let context = ImmGetContext(hwnd);
        if context.is_invalid() {
            return;
        }
        let form = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: POINT { x, y },
            rcArea: RECT::default(),
        };
        let _ = ImmSetCompositionWindow(context, &raw const form);
        let _ = ImmReleaseContext(hwnd, context);
    }
}

fn has_active_os_composition(hwnd: HWND) -> bool {
    // SAFETY: The IME context belongs to this window and is released here.
    unsafe {
        let context = ImmGetContext(hwnd);
        if context.is_invalid() {
            return false;
        }
        let bytes = ImmGetCompositionStringW(context, GCS_COMPSTR, None, 0);
        let _ = ImmReleaseContext(hwnd, context);
        bytes > 0
    }
}

/// Adds an executable or shortcut to Launchpad by placing a `.lnk` inside the
/// user's Start Menu `Programs\Winova Apps` folder and notifying Launchpad to
/// rescan immediately. Returns `Ok(true)` if added, `Ok(false)` if unsupported.
pub fn add_app_from_path(path: &Path) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "exe" | "lnk" | "bat" | "cmd" | "url") {
        return Ok(false);
    }
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Ok(false);
    };
    let dest_dir = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Winova Apps");
    fs::create_dir_all(&dest_dir)?;

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("应用")
        .to_owned();
    if ext == "lnk" || ext == "url" {
        if let Some(name) = path.file_name() {
            let dest = dest_dir.join(name);
            if dest != path {
                fs::copy(path, &dest)?;
            }
        }
    } else {
        let _ = muelle_shell::file_actions::create_shortcut(path, &dest_dir)?;
    }

    if let Some(raw) = PAD_WINDOW.get().map(|w| w.load(Ordering::Acquire))
        && raw != 0
    {
        // SAFETY: `PAD_WINDOW` holds our live Launchpad HWND.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut core::ffi::c_void)),
                APPS_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
    crate::island::push_event(winova_island_ipc::IslandEvent::Toast {
        kind: winova_island_ipc::ToastKind::Info,
        title: "已添加到启动台".to_owned(),
        subtitle: stem,
        duration_ms: 2800,
    });
    Ok(true)
}

/// Opens a native file dialog on a background thread so the user can pick an
/// `.exe` or `.lnk` file to add to Launchpad.
pub fn pick_and_add_app() {
    std::thread::Builder::new()
        .name("winova-launchpad-add-app".into())
        .spawn(|| {
            use windows::Win32::UI::Controls::Dialogs::{
                GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            };
            let mut file_buf = vec![0u16; 1024];
            let filter: Vec<u16> =
                "应用程序与快捷方式 (*.exe;*.lnk)\0*.exe;*.lnk\0所有文件 (*.*)\0*.*\0\0"
                    .encode_utf16()
                    .collect();
            let title: Vec<u16> = "添加应用到启动台\0".encode_utf16().collect();
            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
                lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
                nMaxFile: file_buf.len() as u32,
                lpstrTitle: windows::core::PCWSTR(title.as_ptr()),
                Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            // SAFETY: Valid `OPENFILENAMEW` with live backing buffers.
            if !unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
                return;
            }
            let len = file_buf.iter().position(|&u| u == 0).unwrap_or(0);
            if len == 0 {
                return;
            }
            let picked = PathBuf::from(String::from_utf16_lossy(&file_buf[..len]));
            if let Err(err) = add_app_from_path(&picked) {
                eprintln!("winova: launchpad add app failed: {err:#}");
            }
        })
        .ok();
}

static OPEN: AtomicBool = AtomicBool::new(false);
static PAD_WINDOW: OnceLock<AtomicIsize> = OnceLock::new();
/// The window the board hands the foreground back to when it closes. Kept
/// across opens, because the foreground at open time is not always the window
/// the user came from: the shell can take it during the same key-up.
static RETURN_TO: AtomicIsize = AtomicIsize::new(0);
const CLOSE_PAD: u32 = 0x8000 + 42;
/// Posted by the shell when programs were installed, removed or re-associated.
const APPS_CHANGED: u32 = 0x8000 + 43;
/// Posted by the rescan worker once the cached list is the new one.
const APPS_REFRESHED: u32 = 0x8000 + 44;
/// Posted when a synchronous `SendMessageW` IME event is queued for the modal loop.
const IME_WAKE: u32 = 0x8000 + 45;
/// How often a burst of install notifications is allowed to start a rescan.
const APPS_RESCAN_GAP: Duration = Duration::from_millis(1200);
/// A scan is also taken when the pad has not looked for a while, because an
/// installer that changes nothing about associations never broadcasts — and a
/// program that was installed with the shell closed is still a program.
const APPS_RESCAN_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GridItem {
    App(usize),
    Folder(usize),
}

/// How the hover/selection ring is drawn. `Soft` is what the pad used before:
/// one white ring, which disappears on a pale wallpaper.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HaloStyle {
    Soft,
    Rim,
}

/// `WINOVA_PAD_HALO=a` rolls back to the single white ring; anything else (or
/// nothing) gets the two-tone rim.
fn halo_style() -> HaloStyle {
    match std::env::var("WINOVA_PAD_HALO") {
        Ok(value) if value.eq_ignore_ascii_case("a") || value.eq_ignore_ascii_case("soft") => {
            HaloStyle::Soft
        }
        _ => HaloStyle::Rim,
    }
}

#[derive(Serialize, Deserialize)]
struct FolderData {
    name: String,
    apps: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct FolderFile {
    folders: Vec<FolderData>,
    /// Whether the system-tools folder has already been offered. A file written
    /// before the folder existed has no marker, so the seed runs once for it;
    /// after that the user's deletions stick.
    #[serde(default)]
    seeded: bool,
    /// The arrangement the user made by hand, in grid order. Empty means
    /// "alphabetical, as the scan found them".
    #[serde(default)]
    order: Vec<OrderSlot>,
}

/// One entry of the hand-made arrangement. Apps are keyed by id and folders by
/// name, because those are the two things that survive a rebuild: tile and
/// folder *indices* are re-derived on every scan, and an index saved today
/// points at a different app tomorrow.
///
/// Saving the whole list rather than a position per app is deliberate — it is
/// the only form that survives apps disappearing and coming back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "slot", rename_all = "snake_case")]
enum OrderSlot {
    App { id: String },
    Folder { name: String },
}

struct Folder {
    name: String,
    apps: Vec<usize>,
}

struct Tile {
    app: AppEntry,
    root: ContainerVisual,
    icon: SpriteVisual,
    brush: Option<CompositionSurfaceBrush>,
    /// The hide badge, built the first time the arrange board is opened.
    badge: Option<ContainerVisual>,
}

struct FolderTile {
    root: ContainerVisual,
    icons: Vec<SpriteVisual>,
}

#[derive(Clone, Copy)]
struct Drag {
    item: GridItem,
    start_x: f32,
    start_y: f32,
    root_offset: Vector3,
    moved: bool,
    /// When the button went down, so a long press can turn into an
    /// arrangement without any other gesture changing meaning.
    press_at: Instant,
    /// This tile came out of a folder mid-drag: it goes wherever it is put
    /// down, once, without leaving the board in arrange mode afterwards.
    free: bool,
}

/// The folder whose name is being typed, and what has been typed so far.
struct Rename {
    folder: usize,
    text: String,
}

/// What is under the pointer in a folder's title row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleHit {
    Back,
    Name,
}

struct Pad {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    blur: SpriteVisual,
    dim: SpriteVisual,
    grid: ContainerVisual,
    folder_layer: ContainerVisual,
    search_fill: ShapeVisual,
    search_icon: SpriteVisual,
    search_text: SpriteVisual,
    /// The text cursor, drawn because the field is a canvas, not an `EDIT`.
    caret: SpriteVisual,
    empty: SpriteVisual,
    selection: ShapeVisual,
    /// The dark ring just outside `selection`, invisible in the soft style.
    selection_edge: ShapeVisual,
    /// Whether the rim style is on: read once, from `WINOVA_PAD_HALO`.
    rim: bool,
    dots: ContainerVisual,
    /// One visual per page dot, kept between page turns. A fast wheel turns
    /// several pages per frame, and rebuilding the row every time was most of
    /// what made it stutter.
    dot_nodes: Vec<ContainerVisual>,
    /// How many pages `dot_nodes` was built for.
    dot_pages: usize,
    /// The folder view's name row: the back chip and the name, which doubles
    /// as the rename button.
    title: ContainerVisual,
    title_caret: SpriteVisual,
    tiles: Vec<Tile>,
    folder_tiles: Vec<FolderTile>,
    folders: Vec<Folder>,
    visuals: Visuals,
    filtered: Vec<GridItem>,
    /// The page the grid is heading for; `slide` is where it is right now, so
    /// a page turn can be caught half-way.
    page: usize,
    slide: Spring,
    /// 0 → 1 as content arrives (a folder opening or closing).
    zoom: Spring,
    zoom_center: Vector3,
    columns: usize,
    rows: usize,
    query: String,
    /// Wheel deltas not yet worth a page turn, and when they arrived.
    wheel: f32,
    wheel_at: Instant,
    rename: Option<Rename>,
    title_press: Option<TitleHit>,
    /// Where the title's name and its back chip are, in window pixels.
    title_box: [f32; 4],
    /// Right-click menu: the tile it acts on, drawn inside `menu_box`,
    /// styled identically to Winova's unified `crate::menu` glass sheet.
    menu: Option<GridItem>,
    menu_layer: ContainerVisual,
    menu_hover: SpriteVisual,
    menu_hot: Option<usize>,
    menu_box: [f32; 4],
    /// Set when a press was spent on the menu or the chip, so the matching
    /// release is not read as a click on empty space, which closes the pad.
    press_spent: bool,
    /// Timestamp when the context menu last closed, guarding against a trailing
    /// `WM_LBUTTONUP` clicking through to the app tile underneath the menu.
    menu_closed_at: Option<Instant>,
    /// The chip that brings the hidden apps back, and how many there are.
    hidden_chip: SpriteVisual,
    hidden_count: usize,
    hidden_box: [f32; 4],
    _hidden_label: Option<LabelBrush>,
    /// The user's own arrangement, applied on top of the scanned order.
    order: Vec<OrderSlot>,
    /// Arrange mode: a tile is being dragged to a place of its own choosing.
    arranging: bool,
    /// Slot index currently previewed for live dodge animation while dragging.
    dodge_slot: Option<usize>,
    /// Pending dodge slot awaiting `DODGE_DEBOUNCE` settle time during fast moves.
    dodge_pending: Option<(Option<usize>, Instant)>,
    /// What arrange mode says it is, at the bottom of the pad.
    hint_chip: SpriteVisual,
    /// The band the pointer is in while carrying a tile, the side it pages to
    /// and when it got there. `None` once the pointer leaves it.
    edge_band: Option<(bool, Instant)>,
    /// When the band last turned a page, which is what paces a long carry.
    edge_turned: Option<Instant>,
    /// Since when a tile carried out of an open folder has been resting
    /// beside it. Long enough and the folder view steps aside, leaving the
    /// tile in the hand over the board.
    folder_exit: Option<Instant>,
    /// Page-turn cue: index 0 points back, index 1 points forward.
    edge_cues: [ContainerVisual; 2],
    _edge_labels: [LabelBrush; 2],
    /// Badges are built on first use: an ordinary session never pays for them.
    badges_ready: bool,
    /// Last pointer position seen during a drag, which is what the edge-paging
    /// timer acts on.
    pointer: (f32, f32),
    back_box: [f32; 4],
    /// IME composition and commit deduplication state, driven synchronously from `pad_proc`.
    ime: ImeState,
    /// Where the caret goes, in window pixels, for the IME's candidate list.
    caret_at: (f32, f32),
    caret_on: bool,
    focused: bool,
    open_folder: Option<usize>,
    hovered: Option<GridItem>,
    selected: Option<usize>,
    drag: Option<Drag>,
    appear: Spring,
    /// 0 → 1 while an app is being launched: the board drifts towards the
    /// bottom-right corner, swelling slightly, and fades away.
    launch: Spring,
    launching: bool,
    /// The app the click asked for. It is started only once this window is off
    /// screen and out of the topmost band — see [`Self::close`].
    pending_launch: Option<String>,
    closing: bool,
    visible: bool,
    opened: Instant,
    previous: HWND,
    last_frame: Instant,
    scale: f32,
    screen: RECT,
    /// Tells the launcher when the installed set changed; held for the life of
    /// the window, so an install while the pad is closed is not missed.
    apps_watch: Option<AppsWatch>,
    /// When the last rescan was started, for the burst throttle.
    apps_rescan_at: Option<Instant>,
    _search_label: Option<LabelBrush>,
    _empty_label: Option<LabelBrush>,
}

/// Subscribes to "a program was installed or removed".
///
/// `SHCNE_ASSOCCHANGED` is what installers and `appwiz.cpl` broadcast, and
/// `shell:AppsFolder` reports its own directory updates beside it. The window
/// this is registered on exists for the whole session — parked off-screen when
/// the pad is closed — which is what makes the signal arrive even when nobody
/// is looking at the grid.
struct AppsWatch(u32);

impl AppsWatch {
    fn register(hwnd: HWND, message: u32) -> Option<Self> {
        // Watch `shell:AppsFolder` plus both Start Menu `Programs` folders so
        // desktop uninstallers that remove a `.lnk` without broadcasting
        // `SHCNE_ASSOCCHANGED` trigger an immediate rescan.
        let folders = [
            &FOLDERID_AppsFolder,
            &FOLDERID_Programs,
            &FOLDERID_CommonPrograms,
        ];
        // SAFETY: every PIDL returned by `SHGetKnownFolderIDList` is copied by
        // `SHChangeNotifyRegister` and freed below before returning.
        unsafe {
            let mut entries = Vec::with_capacity(folders.len());
            for folder in folders {
                if let Ok(pidl) =
                    SHGetKnownFolderIDList(folder, KF_FLAG_DEFAULT.0 as u32, None)
                {
                    entries.push(SHChangeNotifyEntry {
                        pidl,
                        fRecursive: true.into(),
                    });
                }
            }
            if entries.is_empty() {
                return None;
            }
            let events = SHCNE_ASSOCCHANGED
                | SHCNE_CREATE
                | SHCNE_DELETE
                | SHCNE_RMDIR
                | SHCNE_RENAMEITEM
                | SHCNE_UPDATEDIR;
            let id = SHChangeNotifyRegister(
                hwnd,
                SHCNRF_ShellLevel | SHCNRF_InterruptLevel,
                events.0 as i32,
                message,
                entries.len() as i32,
                entries.as_ptr(),
            );
            for entry in entries {
                windows::Win32::System::Com::CoTaskMemFree(Some(entry.pidl.cast()));
            }
            (id != 0).then_some(Self(id))
        }
    }
}

impl Drop for AppsWatch {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the registration this watch was handed, dropped
        // once, with the window it was made on still alive.
        unsafe {
            let _ = SHChangeNotifyDeregister(self.0);
        }
    }
}

/// Timing hook for the open path. Silent unless `WINOVA_PAD_PROBE` is set:
/// "it feels slow" needs numbers, not another guess.
fn probe(message: std::fmt::Arguments<'_>) {
    if std::env::var_os("WINOVA_PAD_PROBE").is_some() {
        eprintln!("[pad] {message}");
    }
}

/// Drops cached Launchpad icon brushes so the next open/pump re-renders
/// them with the updated icon backplate policy or effects tier.
pub fn invalidate_icons() {
    PAD.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let Some(pad) = slot.as_mut()
        {
            for tile in &mut pad.tiles {
                tile.brush = None;
            }
        }
    });
}

/// The Launchpad's window. `prepare` builds it at start-up, so this is set long
/// before the first open; zero only if the board could not be built at all.
#[must_use]
pub fn window() -> isize {
    PAD_WINDOW
        .get()
        .map(|value| value.load(Ordering::Relaxed))
        .unwrap_or_default()
}

/// Opens the Launchpad, or closes it if it is already open.
pub fn toggle(gfx: &Gfx, owner: HWND) -> Result<()> {
    let started = Instant::now();
    if OPEN.load(Ordering::Acquire) {
        let hwnd = window();
        if hwnd != 0 {
            // SAFETY: Posts to our own window, which the modal loop owns.
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), CLOSE_PAD, WPARAM(0), LPARAM(0));
            }
        }
        return Ok(());
    }
    let cached = PAD.with(|cell| cell.borrow_mut().take());
    let reused = cached.is_some();
    let mut pad = match cached {
        Some(pad) => pad,
        None => Pad::create(gfx, Look::read(owner))?,
    };
    probe(format_args!(
        "toggle: reused={reused} built in {:?}",
        started.elapsed()
    ));
    if pad.visible {
        pad.closing = true;
    }
    let result = pad.run(gfx);
    probe(format_args!(
        "toggle: returning after {:?}",
        started.elapsed()
    ));
    PAD.with(|cell| *cell.borrow_mut() = Some(pad));
    result
}

/// Builds the window and the grid ahead of the first Win press, so the first
/// open costs a `ShowWindow` instead of a window, a few hundred tiles and an
/// app scan. Called once, from the dock's start-up.
pub fn prepare(gfx: &Gfx, owner: HWND) {
    if PAD.with(|cell| cell.borrow().is_some()) {
        return;
    }
    match Pad::create(gfx, Look::read(owner)) {
        Ok(pad) => PAD.with(|cell| *cell.borrow_mut() = Some(pad)),
        Err(error) => eprintln!("winova: Launchpad: {error:#}"),
    }
}

struct Look {
    screen: RECT,
    scale: f32,
}

impl Look {
    fn read(owner: HWND) -> Self {
        // SAFETY: Read-only queries on live or standard handles.
        let scale = unsafe { GetDpiForWindow(owner) }.max(96) as f32 / 96.0;
        let screen = primary_monitor()
            .map(|monitor| monitor.screen)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            });
        Self { screen, scale }
    }
}

impl Pad {
    fn create(gfx: &Gfx, look: Look) -> Result<Self> {
        // SAFETY: A class and a window are created on this UI thread; the
        // window lives until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaLaunchpad");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(pad_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            // Parked off-screen with `WS_EX_NOACTIVATE` and without
            // `WS_EX_TOPMOST`: if the parked full-screen window were
            // activatable, minimizing the last desktop app would hand
            // foreground focus to it and make Wallpaper Engine pause playback
            // thinking a full-screen application took focus.
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova Launchpad"),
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
        // Full screen: rounding would expose the desktop at the edges.
        window_frame::apply(hwnd, !uses_light_theme(), false);
        let c = &gfx.compositor;
        // Must be set before the composition target exists, as in the dock:
        // afterwards DWM rejects it and the backdrop brush renders black.
        let enable = BOOL::from(true);
        let backdrop_ok = !std::env::var_os("WINOVA_PAD_NOBLUR").is_some()
            && unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_HOSTBACKDROPBRUSH,
                    (&raw const enable).cast(),
                    size_of::<BOOL>() as u32,
                )
                .is_ok()
            };
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = c.CreateContainerVisual()?;

        // One real backdrop, as GlassDock does: what is behind is blurred by
        // DWM, then a single flat tint keeps white labels readable. No
        // gradients, no glow layers.
        let blur = c.CreateSpriteVisual()?;
        if backdrop_ok && let Ok(brush) = c.CreateHostBackdropBrush() {
            blur.SetBrush(&brush)?;
        }
        let dim = c.CreateSpriteVisual()?;
        dim.SetBrush(&c.CreateColorBrushWithColor(if backdrop_ok {
            rgba(4, 10, 12, 58)
        } else {
            rgba(6, 12, 14, 232)
        })?)?;
        let grid = c.CreateContainerVisual()?;
        let folder_layer = c.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&blur)?;
        root.Children()?.InsertAtTop(&dim)?;
        // The selection is a halo behind the icon, so the geometry, the visual
        // size and the offset all use the same side (`SELECTION_HALO`).
        let halo = ((ICON_LOGICAL + SELECTION_HALO) * look.scale).round();
        // A white ring alone cannot be read on a pale wallpaper, which is most
        // of them. `WINOVA_PAD_HALO=a` brings back the old single ring, so the
        // change can be undone without a rebuild.
        let style = halo_style();
        let (fill, stroke, thickness) = match style {
            HaloStyle::Soft => (rgba(255, 255, 255, 20), rgba(255, 255, 255, 90), 1.0),
            HaloStyle::Rim => (rgba(255, 255, 255, 30), rgba(255, 255, 255, 216), 1.5),
        };
        // Just outside the white ring, and never filled: a filled rect here
        // would tint whatever shows through the icon's transparent pixels.
        let edge = rounded_stroked(
            gfx,
            halo + 2.0,
            halo + 2.0,
            25.0 * look.scale,
            rgba(0, 0, 0, 0),
            Some(rgba(0, 0, 0, 72)),
            1.5,
        )?;
        edge.SetIsVisible(false)?;
        let selection = rounded_stroked(
            gfx,
            halo,
            halo,
            24.0 * look.scale,
            fill,
            Some(stroke),
            thickness,
        )?;
        selection.SetIsVisible(false)?;
        // The halo lives inside the page layer: it has to slide with its page
        // and shrink with a folder, without any extra bookkeeping.
        grid.Children()?.InsertAtBottom(&selection)?;
        grid.Children()?.InsertAtBottom(&edge)?;
        root.Children()?.InsertAtTop(&grid)?;
        root.Children()?.InsertAtTop(&folder_layer)?;

        let ink = Ink::Light;
        let search_w = ((SEARCH_W * look.scale).round())
            .min((look.screen.right - look.screen.left) as f32 - 120.0 * look.scale)
            .max(220.0 * look.scale);
        let search_h = (SEARCH_H * look.scale).round();
        let search_fill = rounded(
            gfx,
            search_w,
            search_h,
            search_h / 2.0,
            rgba(255, 255, 255, 26),
            None,
        )?;
        root.Children()?.InsertAtTop(&search_fill)?;

        let search_icon = sprite(
            gfx,
            &gfx.glyph_brush(&[('\u{E721}', 1.0)], look.scale, ink)?,
        )?;
        root.Children()?.InsertAtTop(&search_icon)?;

        let search_text = sprite(
            gfx,
            &gfx.text_brush_sized(
                strings::text().launchpad_search,
                look.scale,
                SEARCH_FONT,
                false,
                ink,
            )?,
        )?;
        root.Children()?.InsertAtTop(&search_text)?;

        let caret = c.CreateSpriteVisual()?;
        caret.SetSize(Vector2::new(
            (1.5 * look.scale).max(1.0),
            (17.0 * look.scale).round(),
        ))?;
        caret.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 235))?)?;
        caret.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&caret)?;

        let empty_label = gfx
            .text_brush_sized(
                strings::text().launchpad_empty,
                look.scale,
                STRONG,
                false,
                ink,
            )
            .ok();
        let empty = match empty_label
            .as_ref()
            .and_then(|label| sprite(gfx, label).ok())
        {
            Some(visual) => visual,
            None => {
                let visual = c.CreateSpriteVisual()?;
                visual.SetSize(Vector2::new(1.0, 1.0))?;
                visual.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
                visual
            }
        };
        empty.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&empty)?;

        let dots = c.CreateContainerVisual()?;
        let _ = root.Children()?.InsertAtTop(&dots);

        let title = c.CreateContainerVisual()?;
        let _ = root.Children()?.InsertAtTop(&title);
        // Unified Winova context menu matching `crate::menu` (10 px radius,
        // 4 px outer pad, 28 px rows, left-aligned labels, live hover wash,
        // hairline separator before the hide action).
        let menu_layer = c.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&menu_layer)?;
        let pad = (4.0 * look.scale).round();
        let row_h = (28.0 * look.scale).round();
        let sep_h = (9.0 * look.scale).round();
        let menu_w = (204.0 * look.scale).round();
        let menu_h = pad * 2.0 + row_h * 5.0 + sep_h;
        let menu_bg = rounded(
            gfx,
            menu_w,
            menu_h,
            10.0 * look.scale,
            rgba(28, 30, 34, 242),
            Some(rgba(255, 255, 255, 34)),
        )?;
        menu_layer.Children()?.InsertAtTop(&menu_bg)?;

        let menu_hover = c.CreateSpriteVisual()?;
        menu_hover.SetSize(Vector2::new(menu_w - pad * 2.0, row_h))?;
        let hover_geom = c.CreateRoundedRectangleGeometry()?;
        hover_geom.SetSize(Vector2::new(menu_w - pad * 2.0, row_h))?;
        let hr = (6.0 * look.scale).round();
        hover_geom.SetCornerRadius(Vector2::new(hr, hr))?;
        menu_hover.SetClip(&c.CreateGeometricClipWithGeometry(&hover_geom)?)?;
        menu_hover.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 26))?)?;
        menu_hover.SetIsVisible(false)?;
        menu_layer.Children()?.InsertAtTop(&menu_hover)?;

        let sep = c.CreateSpriteVisual()?;
        sep.SetSize(Vector2::new(menu_w - pad * 4.0, 1.0))?;
        sep.SetOffset(Vector3::new(
            pad * 2.0,
            pad + row_h * 4.0 + (sep_h / 2.0).floor(),
            0.0,
        ))?;
        sep.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 24))?)?;
        menu_layer.Children()?.InsertAtTop(&sep)?;

        let menu_entries: [(usize, &str); 5] = [
            (0, "打开"),
            (1, "以管理员身份运行"),
            (2, "打开文件所在位置"),
            (3, strings::text().launchpad_edit),
            (4, strings::text().launchpad_hide),
        ];
        let mut _menu_labels = Vec::with_capacity(menu_entries.len());
        let text_left = pad + (10.0 * look.scale).round();
        for (idx, text) in menu_entries {
            let y_top = pad + idx as f32 * row_h + if idx >= 4 { sep_h } else { 0.0 };
            let label = gfx.text_brush_sized(text, look.scale, LABEL, false, Ink::Light)?;
            let glyph = sprite(gfx, &label)?;
            glyph.SetOffset(Vector3::new(
                text_left,
                (y_top + (row_h - label.height) / 2.0).round(),
                0.0,
            ))?;
            menu_layer.Children()?.InsertAtTop(&glyph)?;
            _menu_labels.push(label);
        }
        menu_layer.SetIsVisible(false)?;

        let hidden_chip = c.CreateSpriteVisual()?;
        hidden_chip.SetSize(Vector2::new(1.0, 1.0))?;
        hidden_chip.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        hidden_chip.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&hidden_chip)?;

        // Rides above the grid so a tile dragged in arrange mode never hides
        // under its neighbours.
        let hint_chip = c.CreateSpriteVisual()?;
        hint_chip.SetSize(Vector2::new(1.0, 1.0))?;
        hint_chip.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        hint_chip.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&hint_chip)?;

        // Page-turn cues: a chevron on each edge, shown only while a carried
        // tile sits in the paging band. Above the grid, under the hint chip.
        let (back_cue, back_label) = edge_cue(gfx, &c, '‹', look.scale)?;
        root.Children()?.InsertAtTop(&back_cue)?;
        let (forward_cue, forward_label) = edge_cue(gfx, &c, '›', look.scale)?;
        root.Children()?.InsertAtTop(&forward_cue)?;

        let title_caret = c.CreateSpriteVisual()?;
        title_caret.SetSize(Vector2::new(
            (1.5 * look.scale).max(1.0),
            (17.0 * look.scale).round(),
        ))?;
        title_caret.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 235))?)?;
        title_caret.SetIsVisible(false)?;
        let _ = root.Children()?.InsertAtTop(&title_caret);

        let visuals = Visuals::sized(hwnd, ICONS_READY, ICON_SIDE)?;
        let mut pad = Self {
            hwnd,
            _target: target,
            compositor: c.clone(),
            root,
            blur,
            dim,
            grid,
            folder_layer,
            search_fill,
            search_icon,
            search_text,
            caret,
            empty,
            selection,
            selection_edge: edge,
            rim: style == HaloStyle::Rim,
            dots,
            dot_nodes: Vec::new(),
            dot_pages: 0,
            title,
            title_caret,
            tiles: Vec::new(),
            folder_tiles: Vec::new(),
            folders: Vec::new(),
            visuals,
            filtered: Vec::new(),
            page: 0,
            slide: Spring::at(0.0, SLIDE_OMEGA),
            zoom: Spring::at(1.0, SLIDE_OMEGA),
            zoom_center: Vector3::new(0.0, 0.0, 0.0),
            columns: 7,
            rows: 5,
            query: String::new(),
            wheel: 0.0,
            wheel_at: Instant::now(),
            rename: None,
            title_press: None,
            title_box: [0.0; 4],
            menu: None,
            menu_layer,
            menu_hover,
            menu_hot: None,
            menu_box: [0.0; 4],
            press_spent: false,
            menu_closed_at: None,
            hidden_chip,
            hidden_count: apps::hidden_apps().len(),
            hidden_box: [0.0; 4],
            _hidden_label: None,
            order: Vec::new(),
            arranging: false,
            dodge_slot: None,
            dodge_pending: None,
            hint_chip,
            edge_band: None,
            edge_turned: None,
            folder_exit: None,
            edge_cues: [back_cue, forward_cue],
            _edge_labels: [back_label, forward_label],
            badges_ready: false,
            pointer: (0.0, 0.0),
            back_box: [0.0; 4],
            ime: ImeState::default(),
            caret_at: (0.0, 0.0),
            caret_on: true,
            focused: true,
            open_folder: None,
            hovered: None,
            selected: None,
            drag: None,
            appear: Spring::at(0.0, OMEGA),
            launch: Spring::at(0.0, LAUNCH_OMEGA),
            launching: false,
            pending_launch: None,
            closing: false,
            visible: false,
            opened: Instant::now(),
            previous: HWND::default(),
            last_frame: Instant::now(),
            scale: look.scale,
            screen: look.screen,
            apps_watch: None,
            apps_rescan_at: None,
            _search_label: None,
            _empty_label: empty_label,
        };
        // Registered on this window, which outlives every open: a program
        // installed with the pad closed still reaches the launcher.
        pad.apps_watch = AppsWatch::register(hwnd, APPS_CHANGED);
        pad._target.SetRoot(&pad.root)?;
        pad.root.SetOpacity(0.0)?;
        pad.place()?;
        // DWM allocates the window's composition surface when it is first
        // shown, and for a full-screen window that takes the better part of a
        // second. Doing it now, with nothing drawn (the root is transparent),
        // is what makes the first Win press a show instead of a wait.
        let (w, h) = pad.size();
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                PARKED,
                PARKED,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        pad.rebuild_apps(gfx)?;
        PAD_WINDOW
            .get_or_init(|| AtomicIsize::new(0))
            .store(hwnd.0 as isize, Ordering::Relaxed);
        Ok(pad)
    }

    fn place(&mut self) -> Result<()> {
        let (w, h) = self.size();
        self.root.SetSize(Vector2::new(w, h))?;
        self.root
            .SetCenterPoint(Vector3::new(w / 2.0, h / 2.0, 0.0))?;
        self.blur.SetSize(Vector2::new(w, h))?;
        self.dim.SetSize(Vector2::new(w, h))?;
        self.grid.SetSize(Vector2::new(w, h))?;
        self.folder_layer.SetSize(Vector2::new(w, h))?;
        self.dots.SetSize(Vector2::new(w, h))?;
        self.title.SetSize(Vector2::new(w, h))?;
        self.layout_search()?;
        self.layout_empty()?;
        Ok(())
    }

    fn size(&self) -> (f32, f32) {
        (
            (self.screen.right - self.screen.left) as f32,
            (self.screen.bottom - self.screen.top) as f32,
        )
    }

    fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    fn search_box(&self) -> (f32, f32, f32, f32) {
        let (w, _) = self.size();
        let width = self
            .px(SEARCH_W)
            .min(w - self.px(120.0))
            .max(self.px(220.0));
        (w, width, ((w - width) / 2.0).round(), self.px(SEARCH_TOP))
    }

    fn layout_search(&mut self) -> Result<()> {
        let (_, _width, x, y) = self.search_box();
        let height = self.px(SEARCH_H);
        self.search_fill.SetOffset(Vector3::new(x, y, 0.0))?;
        let icon = self.px(16.0);
        self.search_icon.SetSize(Vector2::new(icon, icon))?;
        self.search_icon.SetOffset(Vector3::new(
            x + self.px(18.0),
            y + ((height - icon) / 2.0).round(),
            0.0,
        ))?;
        let text_h = self
            ._search_label
            .as_ref()
            .map_or_else(|| self.px(SEARCH_FONT + 4.0), |l| l.height);
        self.search_text.SetOffset(Vector3::new(
            x + self.px(46.0),
            (y + (height - text_h) / 2.0).round(),
            0.0,
        ))?;
        Ok(())
    }

    /// The folder view's name row: a back chip and the folder's name, which
    /// doubles as the rename button. Both boxes are recorded here, so drawing
    /// and hit-testing cannot drift apart.
    fn layout_title(&mut self, gfx: &Gfx) -> Result<()> {
        self.title.Children()?.RemoveAll()?;
        self.title_caret.SetIsVisible(false)?;
        self.title_box = [0.0; 4];
        self.back_box = [0.0; 4];
        let Some(index) = self.open_folder else {
            return Ok(());
        };
        let Some(name) = self.folders.get(index).map(|folder| folder.name.clone()) else {
            return Ok(());
        };
        let renaming = self
            .rename
            .as_ref()
            .is_some_and(|rename| rename.folder == index);
        let mut text = match &self.rename {
            Some(rename) if renaming => {
                let mut text = rename.text.clone();
                // What the IME is still composing shows where it will land.
                text.push_str(&self.ime.composing);
                text
            }
            _ => name,
        };
        if text.trim().is_empty() {
            // An empty name still needs a line to type on.
            text.push(' ');
        }
        let (w, _) = self.size();
        let label = gfx.text_brush_sized(&text, self.scale, TITLE_FONT, true, Ink::Light)?;
        let x = ((w - label.width) / 2.0).round();
        let y = self.px(TITLE_TOP);
        if renaming {
            let pad = self.px(9.0);
            let height = self.px(28.0);
            let field = rounded(
                gfx,
                label.width + pad * 2.0,
                height,
                self.px(7.0),
                rgba(255, 255, 255, 30),
                None,
            )?;
            field.SetOffset(Vector3::new(
                (x - pad).round(),
                (y - (height - label.height) / 2.0).round(),
                0.0,
            ))?;
            self.title.Children()?.InsertAtTop(&field)?;
        }
        let visual = sprite(gfx, &label)?;
        visual.SetOffset(Vector3::new(x, y, 0.0))?;
        self.title.Children()?.InsertAtTop(&visual)?;
        self.title_box = [x, y, label.width, label.height];

        // The back chip sits just left of the name, so it follows the name
        // instead of colliding with a long one.
        let chip = gfx.glyph_brush(&[('\u{E72B}', 1.0)], self.scale, Ink::Light)?;
        let side = self.px(26.0);
        let chip_x = (x - self.px(12.0) - side).max(self.px(20.0)).round();
        let chip_y = (y - (side - label.height) / 2.0).round();
        let plate = rounded(gfx, side, side, side / 2.0, rgba(255, 255, 255, 22), None)?;
        plate.SetOffset(Vector3::new(chip_x, chip_y, 0.0))?;
        self.title.Children()?.InsertAtTop(&plate)?;
        let glyph = sprite(gfx, &chip)?;
        glyph.SetOffset(Vector3::new(
            (chip_x + (side - chip.width) / 2.0).round(),
            (chip_y + (side - chip.height) / 2.0).round(),
            0.0,
        ))?;
        self.title.Children()?.InsertAtTop(&glyph)?;
        self.back_box = [chip_x, chip_y, side, side];

        if renaming {
            self.title_caret.SetOffset(Vector3::new(
                (x + label.width + self.px(1.0)).round(),
                (y - self.px(2.0)).round(),
                0.0,
            ))?;
            self.title_caret.SetIsVisible(self.caret_on)?;
            self.set_caret_at(
                (x + label.width).round(),
                (y + label.height + self.px(6.0)).round(),
            );
        }
        Ok(())
    }

    /// What a click in the title row lands on.
    fn title_hit(&self, x: f32, y: f32) -> Option<TitleHit> {
        if self.open_folder.is_none() {
            return None;
        }
        let [bx, by, bw, bh] = self.back_box;
        if bw > 0.0 && x >= bx && x < bx + bw && y >= by && y < by + bh {
            return Some(TitleHit::Back);
        }
        let [tx, ty, tw, th] = self.title_box;
        let pad = self.px(8.0);
        if tw > 0.0 && x >= tx - pad && x < tx + tw + pad && y >= ty - pad && y < ty + th + pad {
            return Some(TitleHit::Name);
        }
        None
    }

    fn start_rename(&mut self, gfx: &Gfx) -> Result<()> {
        let Some(index) = self.open_folder else {
            return Ok(());
        };
        let Some(name) = self.folders.get(index).map(|folder| folder.name.clone()) else {
            return Ok(());
        };
        self.rename = Some(Rename {
            folder: index,
            text: name,
        });
        self.ime.reset();
        clear_pad_ime_events();
        self.layout_title(gfx)
    }

    fn commit_rename(&mut self, gfx: &Gfx) -> Result<()> {
        let Some(rename) = self.rename.take() else {
            return Ok(());
        };
        let name = rename.text.trim().to_owned();
        let old = self
            .folders
            .get_mut(rename.folder)
            .filter(|_| !name.is_empty())
            .map(|folder| std::mem::replace(&mut folder.name, name.clone()));
        if let Some(old) = old {
            // The saved arrangement keys folders by name; a rename that did not
            // follow would drop the tile to the back of the grid.
            for slot in &mut self.order {
                if let OrderSlot::Folder { name: saved } = slot
                    && *saved == old
                {
                    *saved = name.clone();
                }
            }
        }
        self.ime.reset();
        clear_pad_ime_events();
        self.save_folders();
        self.rebuild_folder_visuals(gfx)?;
        self.set_query(gfx)
    }

    fn cancel_rename(&mut self, gfx: &Gfx) -> Result<()> {
        self.rename = None;
        self.ime.reset();
        clear_pad_ime_events();
        self.set_query(gfx)
    }

    fn layout_empty(&mut self) -> Result<()> {
        let (w, h) = self.size();
        let size = self.empty.Size()?;
        self.empty.SetOffset(Vector3::new(
            ((w - size.X) / 2.0).round(),
            (h * 0.52).round(),
            0.0,
        ))?;
        Ok(())
    }

    /// Walks the installed set on a worker and asks for a rebuild when it
    /// lands. Guarded so repeated opens or bursts never stack concurrent scans.
    fn rescan_apps(&mut self) {
        static RESCAN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
        if RESCAN_IN_FLIGHT.swap(true, Ordering::AcqRel) {
            return;
        }
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                RESCAN_IN_FLIGHT.store(false, Ordering::Release);
            }
        }
        let target = self.hwnd.0 as usize;
        let spawned = std::thread::Builder::new()
            .name("winova-pad-rescan".into())
            .spawn(move || {
                let _reset = ResetGuard;
                let _ = apps::refresh_installed_apps();
                // SAFETY: the handle is captured as a number; posting to a window
                // that has gone away is a no-op.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut _)),
                        APPS_REFRESHED,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        if spawned.is_err() {
            RESCAN_IN_FLIGHT.store(false, Ordering::Release);
        }
    }

    fn rebuild_apps(&mut self, gfx: &Gfx) -> Result<()> {
        let scan = Instant::now();
        let list = apps::installed_apps();
        probe(format_args!("apps: {} in {:?}", list.len(), scan.elapsed()));
        let build = Instant::now();
        if list
            == self
                .tiles
                .iter()
                .map(|tile| tile.app.clone())
                .collect::<Vec<_>>()
        {
            self.refresh_folder_icons()?;
            return Ok(());
        }
        self.grid.Children()?.RemoveAll()?;
        // The halo is a child of the page layer, so clearing the layer takes
        // it with it: put it back at the bottom, under every tile.
        self.grid.Children()?.InsertAtBottom(&self.selection)?;
        self.grid.Children()?.InsertAtBottom(&self.selection_edge)?;
        self.folder_layer.Children()?.RemoveAll()?;
        self.tiles.clear();
        self.folder_tiles.clear();
        let ink = Ink::Light;
        let icon_side = self.px(ICON_LOGICAL);
        let placeholder = gfx.placeholder_brush(icon_side.max(1.0) as u32, false)?;
        let tile_w = self.px(TILE_W);
        let tile_h = self.px(TILE_H);
        for app in list {
            let root = gfx.compositor.CreateContainerVisual()?;
            root.SetSize(Vector2::new(tile_w, tile_h))?;
            let icon = gfx.compositor.CreateSpriteVisual()?;
            icon.SetSize(Vector2::new(icon_side, icon_side))?;
            icon.SetOffset(Vector3::new(
                ((tile_w - icon_side) / 2.0).round(),
                self.px(6.0),
                0.0,
            ))?;
            icon.SetBrush(&placeholder)?;
            let label =
                gfx.text_brush_sized(&shorten(&app.name, 18), self.scale, LABEL_FONT, false, ink)?;
            let label_visual = gfx.compositor.CreateSpriteVisual()?;
            label_visual.SetSize(Vector2::new(label.width, label.height))?;
            label_visual.SetOffset(Vector3::new(
                ((tile_w - label.width) / 2.0).round(),
                icon_side + self.px(14.0),
                0.0,
            ))?;
            label_visual.SetBrush(&label.brush)?;
            root.Children()?.InsertAtTop(&icon)?;
            root.Children()?.InsertAtTop(&label_visual)?;
            let badge = if self.badges_ready {
                let badge = self.badge_visual(gfx)?;
                badge.SetOffset(Vector3::new(self.badge_left(), 0.0, 0.0))?;
                badge.SetIsVisible(self.arranging)?;
                root.Children()?.InsertAtTop(&badge)?;
                Some(badge)
            } else {
                None
            };
            root.SetIsVisible(false)?;
            self.grid.Children()?.InsertAtTop(&root)?;
            self.tiles.push(Tile {
                app,
                root,
                icon,
                brush: None,
                badge,
            });
        }
        probe(format_args!("tiles: built in {:?}", build.elapsed()));
        self.folders = load_folders(&self.tiles);
        self.order = load_order();
        self.seed_system_folder();
        if prune_stale_launchpad_file(&self.tiles) {
            self.save_folders();
        }
        self.rebuild_folder_visuals(gfx)?;
        self.query.clear();
        self.open_folder = None;
        self.set_query(gfx)?;
        // The grid was rebuilt from scratch, so every tile is back to its
        // placeholder: ask for the bitmaps again or the pad stays grey until
        // the next time it is opened.
        self.prime_icons();
        self.pump(gfx)?;
        Ok(())
    }

    /// Windows' own tools — task manager, event viewer, the management
    /// snap-ins, the accessibility tools — are a third of the list and none of
    /// them is what the pad is for. Fold them into one folder, once.
    ///
    /// The marker in `launchpad.json` is what makes it "once": a file without
    /// it was written before the folder existed, so the folder is added and the
    /// file marked. Deleting the folder afterwards keeps it deleted. An empty
    /// folder is worse than a loose icon, so nothing happens when the tool list
    /// is too short to be worth one.
    fn seed_system_folder(&mut self) {
        let Some(path) = folder_path() else {
            return;
        };
        let seeded = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<FolderFile>(&bytes).ok())
            .is_some_and(|file| file.seeded);
        if seeded {
            return;
        }
        let tools: Vec<usize> = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, tile)| apps::is_system_tool(&tile.app.name))
            .map(|(index, _)| index)
            .collect();
        if tools.len() >= 2 {
            self.folders.push(Folder {
                name: "系统工具".to_owned(),
                apps: tools,
            });
        }
        self.save_folders();
    }

    fn prime_icons(&mut self) {
        for tile in &self.tiles {
            if tile.brush.is_none() {
                let _ = self.visuals.get(&tile.app.id, "");
            }
        }
    }

    fn pump(&mut self, gfx: &Gfx) -> Result<()> {
        let changed = self.visuals.collect();
        // A rebuilt grid starts grey while every bitmap is still cached, and a
        // cache hit posts no ready message, so "nothing arrived" is not the
        // same as "nothing to do".
        if changed.is_empty() && self.tiles.iter().all(|tile| tile.brush.is_some()) {
            return Ok(());
        }
        let side = self.px(ICON_LOGICAL);
        let mut updates = Vec::new();
        for (index, tile) in self.tiles.iter().enumerate() {
            if tile.brush.is_some() {
                continue;
            }
            let Some(visual) = self.visuals.get(&tile.app.id, "") else {
                continue;
            };
            let side = side.min(visual.icon.width as f32).max(1.0);
            if let Ok(brush) = gfx.app_icon_brush(&tile.app.id, &visual.icon, side as u32) {
                updates.push((index, brush));
            }
        }
        let refreshed = !updates.is_empty();
        for (index, brush) in updates {
            let tile = &mut self.tiles[index];
            let _ = tile.icon.SetBrush(&brush);
            tile.brush = Some(brush);
        }
        if refreshed {
            self.refresh_folder_icons()?;
        }
        Ok(())
    }

    fn rebuild_folder_visuals(&mut self, gfx: &Gfx) -> Result<()> {
        self.folder_layer.Children()?.RemoveAll()?;
        self.folder_tiles.clear();
        let icon_side = self.px(ICON_LOGICAL);
        let tile_w = self.px(TILE_W);
        let tile_h = self.px(TILE_H);
        for folder in &self.folders {
            let root = gfx.compositor.CreateContainerVisual()?;
            root.SetSize(Vector2::new(tile_w, tile_h))?;
            let card = rounded(
                gfx,
                icon_side,
                icon_side,
                18.0 * self.scale,
                rgba(255, 255, 255, 34),
                None,
            )?;
            card.SetOffset(Vector3::new(
                ((tile_w - icon_side) / 2.0).round(),
                self.px(6.0),
                0.0,
            ))?;
            root.Children()?.InsertAtTop(&card)?;
            let mut icons = Vec::new();
            for _ in 0..4 {
                let mini = gfx.compositor.CreateSpriteVisual()?;
                mini.SetSize(Vector2::new(1.0, 1.0))?;
                mini.SetBrush(&gfx.compositor.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
                mini.SetIsVisible(false)?;
                root.Children()?.InsertAtTop(&mini)?;
                icons.push(mini);
            }
            let label = gfx.text_brush_sized(
                &shorten(&folder.name, 18),
                self.scale,
                LABEL_FONT,
                false,
                Ink::Light,
            )?;
            let label_visual = gfx.compositor.CreateSpriteVisual()?;
            label_visual.SetSize(Vector2::new(label.width, label.height))?;
            label_visual.SetOffset(Vector3::new(
                ((tile_w - label.width) / 2.0).round(),
                icon_side + self.px(14.0),
                0.0,
            ))?;
            label_visual.SetBrush(&label.brush)?;
            root.Children()?.InsertAtTop(&label_visual)?;
            root.SetIsVisible(false)?;
            self.folder_layer.Children()?.InsertAtTop(&root)?;
            self.folder_tiles.push(FolderTile { root, icons });
        }
        self.refresh_folder_icons()
    }

    fn refresh_folder_icons(&mut self) -> Result<()> {
        let icon_side = self.px(ICON_LOGICAL);
        let card_x = ((self.px(TILE_W) - icon_side) / 2.0).round();
        let card_y = self.px(6.0);
        let mini_gap = self.px(6.0);
        for (folder_index, folder) in self.folders.iter().enumerate() {
            let Some(folder_tile) = self.folder_tiles.get_mut(folder_index) else {
                continue;
            };
            let members: Vec<&Tile> = folder
                .apps
                .iter()
                .filter_map(|&index| self.tiles.get(index))
                .collect();
            for mini in &folder_tile.icons {
                mini.SetIsVisible(false)?;
            }
            if members.len() == 1 {
                let mini = &folder_tile.icons[0];
                let side = (36.0 * self.scale).round();
                mini.SetSize(Vector2::new(side, side))?;
                mini.SetOffset(Vector3::new(
                    card_x + ((icon_side - side) / 2.0).round(),
                    card_y + ((icon_side - side) / 2.0).round(),
                    0.0,
                ))?;
                if let Some(brush) = &members[0].brush {
                    mini.SetBrush(brush)?;
                    mini.SetIsVisible(true)?;
                }
            } else {
                let side = (27.0 * self.scale).round();
                let span = 2.0 * side + mini_gap;
                let left = (card_x + (icon_side - span) / 2.0).round();
                let top = (card_y + (icon_side - span) / 2.0).round();
                for (slot, mini) in folder_tile.icons.iter().enumerate().take(4) {
                    let Some(member) = members.get(slot) else {
                        break;
                    };
                    mini.SetSize(Vector2::new(side, side))?;
                    mini.SetOffset(Vector3::new(
                        left + (slot % 2) as f32 * (side + mini_gap),
                        top + (slot / 2) as f32 * (side + mini_gap),
                        0.0,
                    ))?;
                    if let Some(brush) = &member.brush {
                        mini.SetBrush(brush)?;
                        mini.SetIsVisible(true)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn grid_items(&self) -> Vec<GridItem> {
        let mut items = Vec::new();
        let mut emitted = vec![false; self.folders.len()];
        let folder_of = |tile: usize| {
            self.folders
                .iter()
                .position(|folder| folder.apps.contains(&tile))
        };
        for tile in 0..self.tiles.len() {
            match folder_of(tile) {
                Some(folder) => {
                    if !emitted[folder] {
                        items.push(GridItem::Folder(folder));
                        emitted[folder] = true;
                    }
                }
                None => items.push(GridItem::App(tile)),
            }
        }
        self.arrange_items(items)
    }

    /// The saved arrangement, laid over a freshly scanned list.
    ///
    /// Everything the arrangement knows about comes first, in its order; then
    /// whatever it has never seen — an app installed since, a folder made a
    /// minute ago. An id that no longer exists is simply skipped, which is what
    /// makes hiding, uninstalling and reinstalling harmless.
    fn arrange_items(&self, items: Vec<GridItem>) -> Vec<GridItem> {
        if self.order.is_empty() {
            return items;
        }
        let mut used = vec![false; items.len()];
        let mut out = Vec::with_capacity(items.len());
        for slot in &self.order {
            for (position, item) in items.iter().enumerate() {
                if used[position] {
                    continue;
                }
                let same = match (slot, item) {
                    (OrderSlot::App { id }, GridItem::App(index)) => self
                        .tiles
                        .get(*index)
                        .is_some_and(|tile| tile.app.id == *id),
                    (OrderSlot::Folder { name }, GridItem::Folder(index)) => self
                        .folders
                        .get(*index)
                        .is_some_and(|folder| folder.name == *name),
                    _ => false,
                };
                if same {
                    used[position] = true;
                    out.push(*item);
                    break;
                }
            }
        }
        for (position, item) in items.iter().enumerate() {
            if !used[position] {
                out.push(*item);
            }
        }
        out
    }

    fn slot_of(&self, item: GridItem) -> Option<OrderSlot> {
        match item {
            GridItem::App(index) => self.tiles.get(index).map(|tile| OrderSlot::App {
                id: tile.app.id.clone(),
            }),
            GridItem::Folder(index) => self.folders.get(index).map(|folder| OrderSlot::Folder {
                name: folder.name.clone(),
            }),
        }
    }

    fn set_query(&mut self, gfx: &Gfx) -> Result<()> {
        let raw_needle = self.query.trim();
        let needle = raw_needle.to_lowercase();
        self.filtered = if let Some(folder_index) = self.open_folder {
            let Some(folder) = self.folders.get(folder_index) else {
                self.open_folder = None;
                return self.set_query(gfx);
            };
            folder
                .apps
                .iter()
                .copied()
                .filter(|&index| {
                    needle.is_empty()
                        || self.tiles.get(index).is_some_and(|tile| {
                            tile.app.name.to_lowercase().contains(&needle)
                                || muelle_shell::search::score(&tile.app.name, raw_needle).is_some()
                        })
                })
                .map(GridItem::App)
                .collect()
        } else if needle.is_empty() {
            self.grid_items()
        } else {
            let mut scored: Vec<(u32, GridItem)> = Vec::new();
            let mut seen = HashSet::new();
            for (index, tile) in self.tiles.iter().enumerate() {
                let s = muelle_shell::search::score(&tile.app.name, raw_needle)
                    .or_else(|| tile.app.name.to_lowercase().contains(&needle).then_some(1));
                if let Some(rank) = s
                    && seen.insert(index)
                {
                    scored.push((rank, GridItem::App(index)));
                }
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            let mut items: Vec<GridItem> = scored.into_iter().map(|(_, it)| it).collect();
            for (folder_index, folder) in self.folders.iter().enumerate() {
                if folder.name.to_lowercase().contains(&needle)
                    || muelle_shell::search::score(&folder.name, raw_needle).is_some()
                {
                    items.retain(|item| *item != GridItem::Folder(folder_index));
                    items.push(GridItem::Folder(folder_index));
                }
            }
            items
        };
        self.page = 0;
        // A new result set starts at the first page, immediately: sliding
        // back through the pages the old set had would be a lie about where
        // the results come from.
        self.slide = Spring::at(0.0, SLIDE_OMEGA);
        self.hovered = None;
        self.selected = (!self.filtered.is_empty()).then_some(0);
        let typed = format!("{}{}", self.query, self.ime.composing);
        let placeholder = typed.is_empty();
        let text = if placeholder {
            strings::text().launchpad_search.to_owned()
        } else {
            typed
        };
        let label = gfx.text_brush_sized(&text, self.scale, SEARCH_FONT, false, Ink::Light)?;
        let width = label.width;
        let label_height = label.height;
        self.search_text
            .SetSize(Vector2::new(label.width, label.height))?;
        self.search_text.SetBrush(&label.brush)?;
        self._search_label = Some(label);
        // The caret, magnifier icon, and placeholder/query text all share the
        // exact vertical center line of the search pill.
        let (_, _, box_x, box_y) = self.search_box();
        let field_h = self.px(SEARCH_H);
        let caret_h = self.px(17.0);
        let line_left = box_x + self.px(46.0);
        let caret_x = if placeholder {
            line_left
        } else {
            line_left + width + self.px(1.0)
        };
        self.set_caret_at(
            caret_x.round(),
            (box_y + field_h - self.px(4.0)).round(),
        );
        self.caret.SetOffset(Vector3::new(
            caret_x.round(),
            (box_y + (field_h - caret_h) / 2.0).round(),
            0.0,
        ))?;
        self.search_text.SetOffset(Vector3::new(
            if placeholder {
                (line_left + self.px(7.0)).round()
            } else {
                line_left.round()
            },
            (box_y + (field_h - label_height) / 2.0).round(),
            0.0,
        ))?;
        self.empty.SetIsVisible(self.filtered.is_empty())?;
        self.layout_grid()?;
        self.layout_title(gfx)?;
        self.layout_chip(gfx)?;
        Ok(())
    }

    fn layout_grid(&mut self) -> Result<()> {
        self.dodge_slot = None;
        self.dodge_pending = None;
        let (w, h) = self.size();
        let pitch_x = self.px(TILE_W);
        let pitch_y = self.px(TILE_H);
        self.columns = ((w - self.px(80.0)) / pitch_x).floor().clamp(4.0, 7.0) as usize;
        let top = self.px(GRID_TOP);
        let bottom = self.px(154.0);
        self.rows = (((h - top - bottom) / pitch_y).floor()).clamp(3.0, 5.0) as usize;
        let per_page = self.columns * self.rows;
        let pages = self.filtered.len().div_ceil(per_page.max(1)).max(1);
        self.page = self.page.min(pages - 1);
        self.slide.target = self.page as f32;
        let grid_w = self.columns as f32 * pitch_x;
        let grid_h = self.rows as f32 * pitch_y;
        let x0 = ((w - grid_w) / 2.0).round();
        let y0 = (top + ((h - top - bottom - grid_h) / 2.0).max(0.0)).round();
        for tile in &mut self.tiles {
            tile.root.SetIsVisible(false)?;
        }
        for tile in &mut self.folder_tiles {
            tile.root.SetIsVisible(false)?;
        }
        // Every page is laid out, side by side: turning a page is then one
        // offset on the page layer, not a rebuild of the grid mid-slide.
        for (index, &item) in self.filtered.iter().enumerate() {
            let page = index / per_page;
            let slot = index % per_page;
            let column = slot % self.columns;
            let row = slot / self.columns;
            let root = match item {
                GridItem::App(index) => &self.tiles[index].root,
                GridItem::Folder(index) => &self.folder_tiles[index].root,
            };
            let _ = root.StopAnimation(windows::core::h!("Offset"));
            root.SetOffset(Vector3::new(
                x0 + page as f32 * w + column as f32 * pitch_x,
                y0 + row as f32 * pitch_y,
                0.0,
            ))?;
            root.SetIsVisible(true)?;
        }
        self.selection_hit()?;
        self.layout_dots(pages, x0, grid_w, self.dots_y(), self.open_folder.is_none())?;
        Ok(())
    }

    /// Just under the last row of icons, not at the bottom of the screen:
    /// the Dock is visible through the backdrop, and dots on top of it read
    /// as part of the Dock.
    fn dots_y(&self) -> f32 {
        let (_, y0, _) = self.grid_origin();
        (y0 + self.rows as f32 * self.px(TILE_H) + self.px(22.0)).round()
    }

    fn layout_dots(
        &mut self,
        pages: usize,
        x0: f32,
        grid_w: f32,
        y: f32,
        visible: bool,
    ) -> Result<()> {
        if pages <= 1 || !visible {
            if self.dot_pages != 0 {
                self.dots.Children()?.RemoveAll()?;
                self.dot_nodes.clear();
                self.dot_pages = 0;
            }
            return Ok(());
        }
        let gap = self.px(19.0);
        let total = (pages as f32 - 1.0) * gap;
        let start = x0 + (grid_w - total) / 2.0;
        let active = self.px(10.0);
        let rim = self.px(2.0);
        // The dots are built once, at the selected size; the idle ones are the
        // same shape scaled down. Rebuilding them per page turn meant a fresh
        // geometry, brush and visual for every dot on every notch, and a fast
        // wheel turns several pages inside one frame.
        if self.dot_pages != pages {
            self.dots.Children()?.RemoveAll()?;
            self.dot_nodes.clear();
            for _ in 0..pages {
                let node = self.compositor.CreateContainerVisual()?;
                node.SetSize(Vector2::new(active, active))?;
                node.SetCenterPoint(Vector3::new(active / 2.0, active / 2.0, 0.0))?;
                let dark = rounded_in(
                    &self.compositor,
                    active + rim,
                    active + rim,
                    (active + rim) / 2.0,
                    rgba(0, 0, 0, 95),
                    None,
                )?;
                dark.SetOffset(Vector3::new(-rim / 2.0, -rim / 2.0, 0.0))?;
                node.Children()?.InsertAtTop(&dark)?;
                let dot = rounded_in(
                    &self.compositor,
                    active,
                    active,
                    active / 2.0,
                    rgba(255, 255, 255, 250),
                    None,
                )?;
                node.Children()?.InsertAtTop(&dot)?;
                node.SetIsVisible(true)?;
                self.dots.Children()?.InsertAtTop(&node)?;
                self.dot_nodes.push(node);
            }
            self.dot_pages = pages;
        }
        // A window resize moves the row without changing how many pages there
        // are, so the shapes stay and only their offsets follow the grid.
        let top = (y - self.px(1.5)).round();
        for (index, node) in self.dot_nodes.iter().enumerate() {
            let left = (start + index as f32 * gap - self.px(1.5)).round();
            node.SetOffset(Vector3::new(left, top, 0.0))?;
        }
        self.restyle_dots()
    }

    /// Marks the current page's dot. Two properties per dot, no allocation:
    /// this runs on every page turn, including the fast ones.
    fn restyle_dots(&mut self) -> Result<()> {
        for (index, node) in self.dot_nodes.iter().enumerate() {
            let active = index == self.page;
            let scale = if active { 1.0 } else { DOT_IDLE };
            node.SetScale(Vector3::new(scale, scale, 1.0))?;
            node.SetOpacity(if active { 1.0 } else { 0.68 })?;
        }
        Ok(())
    }

    /// The chip that says how many apps are hidden, and brings them back.
    fn layout_chip(&mut self, gfx: &Gfx) -> Result<()> {
        if self.hidden_count == 0 {
            self.hidden_box = [0.0; 4];
            self.hidden_chip.SetIsVisible(false)?;
            return Ok(());
        }
        let text =
            strings::text()
                .launchpad_hidden
                .replacen("{}", &self.hidden_count.to_string(), 1);
        let label = gfx.text_brush_sized(&text, self.scale, LABEL, false, Ink::Light)?;
        self.hidden_chip
            .SetSize(Vector2::new(label.width, label.height))?;
        self.hidden_chip.SetBrush(&label.brush)?;
        let (x0, _, pitch_x) = self.grid_origin();
        let grid_w = self.columns as f32 * pitch_x;
        let x = (x0 + grid_w - label.width).round();
        let y = (self.dots_y() - self.px(2.0)).round();
        self.hidden_chip.SetOffset(Vector3::new(x, y, 0.0))?;
        self.hidden_chip.SetIsVisible(true)?;
        self.hidden_box = [x, y, label.width, label.height];
        self._hidden_label = Some(label);
        Ok(())
    }

    fn show_menu(&mut self, gfx: &Gfx, item: GridItem, x: f32, y: f32) -> Result<()> {
        use crate::menu::{Kind, MenuItem, Place};
        self.menu = Some(item);
        let is_real_file = match item {
            GridItem::App(idx) => self
                .tiles
                .get(idx)
                .is_some_and(|t| !t.app.id.starts_with("shell:")),
            GridItem::Folder(_) => false,
        };
        let mut items = vec![
            MenuItem::action(1, "打开"),
            MenuItem::action(2, "以管理员身份运行"),
        ];
        if is_real_file {
            items.push(MenuItem::action(3, "打开文件所在位置"));
        }
        items.push(MenuItem::action(6, "打开开始菜单位置"));
        items.push(MenuItem::action(4, "排列图标"));
        items.push(MenuItem::Separator);
        items.push(MenuItem::action(5, "从 Launchpad 隐藏"));

        let anchor = POINT {
            x: self.screen.left + x.round() as i32,
            y: self.screen.top + y.round() as i32,
        };
        // Reuse the exact same frosted acrylic `crate::menu` panel used by Desktop
        // and Dock, synced to the user's current Dark/Light setting.
        let dark = crate::app::is_dark();
        crate::menu::open(gfx, self.hwnd, &items, anchor, Place::Below, dark, Kind::Desktop)?;
        Ok(())
    }

    fn menu_row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !inside_box(self.menu_box, x, y) {
            return None;
        }
        let pad = (4.0 * self.scale).round();
        let row_h = (28.0 * self.scale).round();
        let sep_h = (9.0 * self.scale).round();
        let ly = y - self.menu_box[1] - pad;
        if ly < 0.0 {
            return None;
        }
        let four_h = row_h * 4.0;
        if ly < four_h {
            return Some((ly / row_h).floor() as usize);
        }
        if ly >= four_h + sep_h && ly < four_h + sep_h + row_h {
            return Some(4);
        }
        None
    }

    fn update_menu_hover(&mut self, x: f32, y: f32) {
        let hot = self.menu_row_at(x, y);
        if hot == self.menu_hot {
            return;
        }
        self.menu_hot = hot;
        if let Some(idx) = hot {
            let pad = (4.0 * self.scale).round();
            let row_h = (28.0 * self.scale).round();
            let sep_h = (9.0 * self.scale).round();
            let y_top = pad + idx as f32 * row_h + if idx >= 4 { sep_h } else { 0.0 };
            let _ = self.menu_hover.SetOffset(Vector3::new(pad, y_top, 0.0));
            let _ = self.menu_hover.SetIsVisible(true);
        } else {
            let _ = self.menu_hover.SetIsVisible(false);
        }
    }

    fn hide_menu(&mut self) {
        if crate::menu::is_open() {
            crate::menu::dismiss();
            self.menu_closed_at = Some(Instant::now());
        }
        let _ = self.menu_layer.SetIsVisible(false);
        let _ = self.menu_hover.SetIsVisible(false);
        self.menu_hot = None;
        self.menu = None;
        self.menu_box = [0.0; 4];
    }

    /// Takes one app out of the grid. The chip left behind is the only way
    /// back, which is why it appears the moment anything is hidden.
    fn hide_app(&mut self, gfx: &Gfx, index: usize) -> Result<()> {
        let page = self.page;
        if let Some(tile) = self.tiles.get(index) {
            apps::set_app_hidden(&tile.app, true);
        }
        self.hidden_count = apps::hidden_apps().len();
        self.rebuild_apps(gfx)?;
        self.keep_page(page)?;
        self.layout_chip(gfx)
    }

    /// Puts the grid back on the page it was on.
    ///
    /// Rebuilding the app list re-derives the filter, and a new result set
    /// starts at the first page — right after a search, wrong after hiding one
    /// tile. The user is looking at page four and has to still be there.
    fn keep_page(&mut self, page: usize) -> Result<()> {
        let per_page = self.columns * self.rows;
        self.page = kept_page(page, self.filtered.len(), per_page);
        // Jumped, not slid: the tiles under it were rebuilt a moment ago, and
        // sliding back across pages that the new set may no longer have would
        // animate through empty space.
        self.slide = Spring::at(self.page as f32, SLIDE_OMEGA);
        self.layout_grid()
    }

    fn restore_hidden(&mut self, gfx: &Gfx) -> Result<()> {
        apps::restore_hidden_apps();
        self.hidden_count = apps::hidden_apps().len();
        self.rebuild_apps(gfx)?;
        self.layout_chip(gfx)
    }

    /// The dots' row, so drawing them and hitting them agree.
    fn dots_span(&self) -> (usize, f32, f32, f32) {
        let pages = self.page_count();
        let (x0, _, pitch_x) = self.grid_origin();
        let grid_w = self.columns as f32 * pitch_x;
        let gap = self.px(16.0);
        let total = (pages as f32 - 1.0) * gap;
        let (_, h) = self.size();
        (pages, x0 + (grid_w - total) / 2.0, gap, h - self.px(104.0))
    }

    /// A page dot under the pointer, if any. Aimed with a generous margin:
    /// a five-pixel dot is not something to hit exactly.
    fn dot_at(&self, x: f32, y: f32) -> Option<usize> {
        let (pages, start, gap, top) = self.dots_span();
        if pages <= 1 || self.open_folder.is_some() {
            return None;
        }
        if y < top - self.px(12.0) || y > top + self.px(19.0) {
            return None;
        }
        let index = ((x - start) / gap).round();
        if index < 0.0 || index >= pages as f32 {
            return None;
        }
        if (x - (start + index * gap)).abs() > self.px(10.0) {
            return None;
        }
        Some(index as usize)
    }

    fn selection_hit(&mut self) -> Result<()> {
        let per_page = self.columns * self.rows;
        let page_start = self.page * per_page;
        let page_end = self.filtered.len().min(page_start + per_page);
        let target = self.hovered.or_else(|| {
            self.selected
                .and_then(|slot| self.filtered.get(page_start + slot).copied())
        });
        let Some(target) = target else {
            self.selection.SetIsVisible(false)?;
            self.selection_edge.SetIsVisible(false)?;
            return Ok(());
        };
        if !self.filtered[page_start..page_end].contains(&target) {
            self.selection.SetIsVisible(false)?;
            self.selection_edge.SetIsVisible(false)?;
            return Ok(());
        }
        let root = match target {
            GridItem::App(index) => &self.tiles[index].root,
            GridItem::Folder(index) => &self.folder_tiles[index].root,
        };
        let offset = root.Offset()?;
        let icon = self.px(ICON_LOGICAL);
        let halo = self.px(ICON_LOGICAL + SELECTION_HALO);
        let x = (offset.X + (self.px(TILE_W) - halo) / 2.0).round();
        let y = (offset.Y + self.px(6.0) - (halo - icon) / 2.0).round();
        self.selection.SetOffset(Vector3::new(x, y, 0.0))?;
        self.selection_edge
            .SetOffset(Vector3::new(x - 1.0, y - 1.0, 0.0))?;
        self.selection.SetIsVisible(true)?;
        self.selection_edge.SetIsVisible(self.rim)?;
        Ok(())
    }

    fn page_count(&self) -> usize {
        let per_page = self.columns * self.rows;
        self.filtered.len().div_ceil(per_page.max(1)).max(1)
    }

    /// Turns one page, and says whether it did. A carry needs the answer: the
    /// tile is only moved by a screen width when the page under it moved too.
    fn step_page(&mut self, forward: bool) -> bool {
        // Arranging pages along with the drag: it is how a tile gets carried to
        // another page at all.
        if self.open_folder.is_some() || (self.drag.is_some() && !self.arranging) {
            return false;
        }
        let pages = self.page_count();
        let target = if forward {
            (self.page + 1).min(pages.saturating_sub(1))
        } else {
            self.page.saturating_sub(1)
        };
        if target == self.page {
            return false;
        }
        self.page = target;
        // Only the target moves: the grid slides there on its spring.
        self.slide.target = target as f32;
        self.selected = Some(0);
        self.hovered = None;
        // The grid is already laid out — every page sits beside the others and
        // the page layer's offset is what moves. Relaying it per notch was
        // what made a fast wheel hitch: several notches arrive in one frame,
        // and each one touched every tile and rebuilt the dot row.
        let _ = self.restyle_dots();
        let _ = self.selection_hit();
        true
    }

    /// Accumulates wheel notches and turns a page once one is complete. A
    /// mouse sends 120 at a time; a touchpad sends a stream of smaller
    /// deltas, which must not each flip a page.
    fn wheel_by(&mut self, delta: f32) {
        if self.wheel_at.elapsed() > WHEEL_MEMORY {
            self.wheel = 0.0;
        }
        self.wheel_at = Instant::now();
        self.wheel += delta;
        while self.wheel.abs() >= WHEEL_DELTA {
            let forward = self.wheel > 0.0;
            self.wheel -= WHEEL_DELTA.copysign(self.wheel);
            self.step_page(forward);
        }
    }

    /// The page the pointer is actually over, which is not the target page
    /// while the grid is still sliding.
    fn visible_page(&self) -> usize {
        let page = self.slide.value.max(0.0).round() as usize;
        page.min(self.page_count().saturating_sub(1))
    }

    /// How far the page layer is drawn from its resting place, in pixels.
    fn grid_shift(&self) -> f32 {
        -(self.slide.value * self.size().0)
    }

    fn move_selection(&mut self, dx: isize, dy: isize) {
        if self.filtered.is_empty() {
            return;
        }
        let per_page = self.columns * self.rows;
        let page_start = self.page * per_page;
        let page_end = self.filtered.len().min(page_start + per_page);
        if page_start >= page_end {
            return;
        }
        let current = self.selected.unwrap_or(0).min(page_end - page_start - 1);
        let mut row = current / self.columns;
        let mut column = current % self.columns;
        if dx < 0 {
            if column == 0 {
                if row == 0 {
                    self.step_page(false);
                } else {
                    row -= 1;
                    column = self.columns - 1;
                }
            } else {
                column -= 1;
            }
        } else if dx > 0 {
            if column + 1 >= self.columns || current + 1 >= page_end - page_start {
                if row + 1 >= self.rows || current + 1 >= page_end - page_start {
                    self.step_page(true);
                    return;
                }
                row += 1;
                column = 0;
            } else {
                column += 1;
            }
        } else if dy < 0 {
            if row == 0 {
                self.step_page(false);
                return;
            }
            row -= 1;
        } else if dy > 0 {
            if row + 1 >= self.rows || (row + 1) * self.columns + column >= page_end - page_start {
                self.step_page(true);
                return;
            }
            row += 1;
        }
        let target = row * self.columns + column;
        if page_start + target < page_end {
            self.selected = Some(target);
            self.hovered = None;
            let _ = self.selection_hit();
        }
    }

    fn activate(&mut self, gfx: &Gfx, item: GridItem) -> Result<()> {
        match item {
            GridItem::Folder(index) => {
                probe(format_args!("activate folder {index}"));
                // The folder's contents grow out of its own icon, so the eye
                // follows the thing that was clicked.
                let center = self.folder_center(index);
                self.zoom_from(center, 0.0);
                self.open_folder = Some(index);
                self.query.clear();
                self.set_query(gfx)?;
            }
            GridItem::App(index) => {
                // The process is started from `close`, not here: this window is
                // a full-screen topmost one, and a game that builds its
                // full-screen window while such a window is above it comes up
                // in a scaled composition where its menu cursor is mapped
                // wrong — for the whole life of the process.
                self.pending_launch = Some(self.tiles[index].app.id.clone());
                // The board drifts towards the corner it is leaving from and
                // fades, so the click reads as the app taking over rather than
                // the launcher blinking off.
                self.launching = true;
                self.launch = Spring::at(0.0, LAUNCH_OMEGA);
                self.launch.target = 1.0;
                self.drag = None;
            }
        }
        Ok(())
    }

    fn close_folder(&mut self, gfx: &Gfx) -> Result<()> {
        self.open_folder = None;
        self.rename = None;
        self.title_press = None;
        self.folder_exit = None;
        self.query.clear();
        self.ime.reset();
        clear_pad_ime_events();
        // Out of the middle of the screen: the folder's icon may be a page
        // away by now, and shrinking into it would slide the whole grid.
        let (w, h) = self.size();
        self.zoom_from(Vector3::new(w / 2.0, h / 2.0, 0.0), 0.35);
        self.set_query(gfx)
    }

    /// Takes one app out of the open folder and puts it on the board at the
    /// pointer, then leaves the folder view so the user can see where it went.
    ///
    /// This is what a drop outside a folder's icons means, whether the tile
    /// was carried out and left to rest or simply let go past the edge. The
    /// old path closed the folder and let the app fall back into scan order,
    /// which is why it reappeared on the last page instead of where it was
    /// dropped.
    fn detach_from_folder(&mut self, gfx: &Gfx, app: usize, x: f32, y: f32) -> Result<()> {
        let Some(index) = self.open_folder else {
            return self.layout_grid();
        };
        let drop = self.main_slot_at(x, y);
        let id = self.tiles[app].app.id.clone();
        let mut slots = self.current_slots();
        let before = self.folder_snapshot();
        if let Some(folder) = self.folders.get_mut(index) {
            folder.apps.retain(|&slot| slot != app);
        }
        // A folder of one is no folder: it dissolves and its last app takes
        // the folder's place in the arrangement.
        if self
            .folders
            .get(index)
            .is_some_and(|folder| folder.apps.len() < 2)
        {
            self.folders.remove(index);
        }
        self.repair_slots(&mut slots, &before, Some(app));
        let at = drop.min(slots.len());
        slots.insert(at, OrderSlot::App { id });
        self.adopt_slots(slots);
        self.open_folder = None;
        self.rename = None;
        self.title_press = None;
        self.query.clear();
        self.ime.reset();
        clear_pad_ime_events();
        // Out of the middle of the screen, as when a folder closes by itself.
        let (w, h) = self.size();
        self.zoom_from(Vector3::new(w / 2.0, h / 2.0, 0.0), 0.35);
        self.rebuild_folder_visuals(gfx)?;
        self.set_query(gfx)
    }

    /// The grid slot at `(x, y)`, clamped to the grid. A drop past the last
    /// column lands in that row's last slot, and one left of the grid in the
    /// row's first: taking a tile out of a folder is a statement about where
    /// it goes, so "somewhere near here" has to mean something.
    fn main_slot_at(&self, x: f32, y: f32) -> usize {
        let (x0, y0, pitch_x) = self.grid_origin();
        let pitch_y = self.px(TILE_H);
        let column = ((x - x0) / pitch_x)
            .floor()
            .clamp(0.0, (self.columns - 1) as f32);
        let row = ((y - y0) / pitch_y)
            .floor()
            .clamp(0.0, (self.rows - 1) as f32);
        row as usize * self.columns + column as usize
    }

    /// Starts, or drops, the wait that hands a tile from an open folder to
    /// the board. The band is the space either side of the folder's own icons:
    /// carrying a tile back over them is a rearrange, and cancels the wait.
    fn track_folder_exit(&mut self, x: f32) {
        if self.beside_folder(x) {
            self.folder_exit.get_or_insert_with(Instant::now);
        } else {
            self.folder_exit = None;
        }
    }

    fn beside_folder(&self, x: f32) -> bool {
        let (x0, _, pitch_x) = self.grid_origin();
        let used = self.columns.min(self.filtered.len().max(1));
        x < x0 || x > x0 + used as f32 * pitch_x
    }

    /// Whether a tile carried beside the folder has rested there long enough
    /// to be handed to the board.
    fn folder_exit_due(&self) -> bool {
        self.folder_exit
            .is_some_and(|since| since.elapsed() >= EDGE_DWELL)
    }

    /// Whether a point is off the tile area: margins, the search row, the
    /// band under the grid. Dropping there is what "dragging out" means.
    fn outside_grid(&self, x: f32, y: f32) -> bool {
        let (x0, y0, pitch_x) = self.grid_origin();
        let page_x = x0 + self.page as f32 * self.size().0;
        let width = self.columns as f32 * pitch_x;
        let height = self.rows as f32 * self.px(TILE_H);
        let local = x - self.grid_shift();
        local < page_x || local > page_x + width || y < y0 || y > y0 + height
    }

    fn set_caret_at(&mut self, x: f32, y: f32) {
        self.caret_at = (x, y);
        PAD_CARET.with(|cell| cell.set((x.round() as i32, y.round() as i32)));
    }

    /// Applies IME and `WM_CHAR` events captured synchronously inside `pad_proc`.
    fn drain_ime_events(&mut self, gfx: &Gfx) {
        let events = PAD_IME_EVENTS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
        if events.is_empty() {
            return;
        }
        let mut dirty = false;
        for event in events {
            match self.ime.apply(event) {
                ImeAction::Commit(text) => {
                    if let Some(rename) = self.rename.as_mut() {
                        rename.text.push_str(&text);
                        if rename.text.chars().count() > NAME_LIMIT {
                            rename.text = rename.text.chars().take(NAME_LIMIT).collect();
                        }
                    } else {
                        self.query.push_str(&text);
                        if self.query.chars().count() > 60 {
                            self.query = self.query.chars().take(60).collect();
                        }
                    }
                    self.focused = true;
                    dirty = true;
                }
                ImeAction::TypedChar(ch) => {
                    if let Some(rename) = self.rename.as_mut() {
                        if rename.text.chars().count() < NAME_LIMIT {
                            rename.text.push(ch);
                        }
                    } else if self.query.chars().count() < 60 {
                        self.query.push(ch);
                    }
                    self.focused = true;
                    dirty = true;
                }
                ImeAction::ComposingChanged => {
                    self.focused = true;
                    dirty = true;
                }
                ImeAction::None => {}
            }
        }
        if dirty {
            if self.rename.is_some() {
                let _ = self.layout_title(gfx);
            } else {
                let _ = self.set_query(gfx);
            }
            self.move_composition();
        }
    }

    /// Puts the IME's candidate list under the caret instead of in the top
    /// left corner of the screen.
    fn move_composition(&self) {
        let (x, y) = self.caret_at;
        position_ime_window(self.hwnd, (x.round() as i32, y.round() as i32));
    }

    fn group_apps(&mut self, gfx: &Gfx, a: usize, b: usize) -> Result<()> {
        if a == b {
            return Ok(());
        }
        let (id_a, id_b) = (self.tiles[a].app.id.clone(), self.tiles[b].app.id.clone());
        let mut slots = self.current_slots();
        let before = self.folder_snapshot();
        // The new folder stands where the first of the two icons stood. It
        // used to be appended, which put every folder the user made on the
        // last page.
        let anchor = slots.iter().position(|slot| match slot {
            OrderSlot::App { id } => *id == id_a || *id == id_b,
            OrderSlot::Folder { .. } => false,
        });
        slots.retain(|slot| match slot {
            OrderSlot::App { id } => *id != id_a && *id != id_b,
            OrderSlot::Folder { .. } => true,
        });
        for folder in &mut self.folders {
            folder.apps.retain(|&index| index != a && index != b);
        }
        self.folders.retain(|folder| folder.apps.len() > 1);
        let name = self.fresh_folder_name();
        self.folders.push(Folder {
            name: name.clone(),
            apps: vec![a, b],
        });
        let at = anchor.unwrap_or(slots.len()).min(slots.len());
        slots.insert(at, OrderSlot::Folder { name });
        self.repair_slots(&mut slots, &before, None);
        self.adopt_slots(slots);
        self.rebuild_folder_visuals(gfx)?;
        self.open_folder = None;
        self.set_query(gfx)
    }

    fn add_to_folder(&mut self, gfx: &Gfx, folder_index: usize, app: usize) -> Result<()> {
        if self
            .folders
            .get(folder_index)
            .is_some_and(|folder| folder.apps.contains(&app))
        {
            return Ok(());
        }
        let id = self.tiles[app].app.id.clone();
        let mut slots = self.current_slots();
        let before = self.folder_snapshot();
        slots.retain(|slot| match slot {
            OrderSlot::App { id: other } => *other != id,
            OrderSlot::Folder { .. } => true,
        });
        for folder in &mut self.folders {
            folder.apps.retain(|&index| index != app);
        }
        let Some(folder) = self.folders.get_mut(folder_index) else {
            return Ok(());
        };
        folder.apps.push(app);
        self.folders.retain(|folder| folder.apps.len() > 1);
        self.repair_slots(&mut slots, &before, Some(app));
        self.adopt_slots(slots);
        self.rebuild_folder_visuals(gfx)?;
        self.open_folder = None;
        self.set_query(gfx)
    }

    /// The arrangement as it stands on screen, in the keys that survive a
    /// rebuild. Reading it back through `grid_items` also picks up anything
    /// the arrangement had never seen, which is what keeps the list complete.
    fn current_slots(&self) -> Vec<OrderSlot> {
        self.grid_items()
            .iter()
            .filter_map(|item| self.slot_of(*item))
            .collect()
    }

    /// The folders as they were before a change, so an app freed by one that
    /// dissolved can be put back where that folder stood.
    fn folder_snapshot(&self) -> Vec<(String, Vec<usize>)> {
        self.folders
            .iter()
            .map(|folder| (folder.name.clone(), folder.apps.clone()))
            .collect()
    }

    /// Repairs the arrangement after the folder set changed.
    ///
    /// A folder slot whose folder is gone is replaced, in place, by the apps
    /// that folder used to hold — taking one app out of a two-app folder must
    /// leave the other one where the folder was, not on the last page. Slots
    /// for folders that still exist are left alone.
    fn repair_slots(
        &self,
        slots: &mut Vec<OrderSlot>,
        before: &[(String, Vec<usize>)],
        moving: Option<usize>,
    ) {
        let mut out = Vec::with_capacity(slots.len() + 4);
        for slot in slots.drain(..) {
            let OrderSlot::Folder { ref name } = slot else {
                out.push(slot);
                continue;
            };
            if self.folders.iter().any(|folder| folder.name == *name) {
                out.push(slot);
                continue;
            }
            let Some((_, apps)) = before.iter().find(|(old, _)| old == name) else {
                continue;
            };
            for &app in apps {
                // The tile the user is carrying goes where the pointer says;
                // adding it here as well would list the same app twice.
                if Some(app) == moving
                    || self.folders.iter().any(|folder| folder.apps.contains(&app))
                {
                    continue;
                }
                if let Some(tile) = self.tiles.get(app) {
                    out.push(OrderSlot::App {
                        id: tile.app.id.clone(),
                    });
                }
            }
        }
        *slots = out;
    }

    /// Makes `slots` the saved arrangement and writes it out.
    fn adopt_slots(&mut self, slots: Vec<OrderSlot>) {
        self.order = slots;
        self.save_folders();
    }

    /// A folder name no other folder carries. The arrangement keys folders by
    /// name, so two folders sharing one would swap places on the next open.
    fn fresh_folder_name(&self) -> String {
        let base = strings::text().launchpad_folder;
        if !self.folders.iter().any(|folder| folder.name == base) {
            return base.to_owned();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|name| !self.folders.iter().any(|folder| folder.name == *name))
            .unwrap_or_else(|| format!("{base} 2"))
    }

    fn save_folders(&self) {
        let data = FolderFile {
            seeded: true,
            folders: self
                .folders
                .iter()
                .filter_map(|folder| {
                    Some(FolderData {
                        name: folder.name.clone(),
                        apps: folder
                            .apps
                            .iter()
                            .filter_map(|&index| {
                                self.tiles.get(index).map(|tile| tile.app.id.clone())
                            })
                            .collect(),
                    })
                })
                .collect(),
            order: self.order.clone(),
        };
        if let Some(path) = folder_path() {
            let _ = fs::create_dir_all(path.parent().unwrap_or(&path));
            if let Ok(bytes) = serde_json::to_vec(&data) {
                let _ = fs::write(path, bytes);
            }
        }
    }

    #[allow(clippy::unnecessary_wraps)]
    fn open(&mut self) -> Result<()> {
        self.closing = false;
        self.visible = true;
        OPEN.store(true, Ordering::Release);
        self.opened = Instant::now();
        self.last_frame = self.opened;
        self.appear = Spring::at(0.0, OMEGA);
        self.appear.target = 1.0;
        self.launch = Spring::at(0.0, LAUNCH_OMEGA);
        self.launching = false;
        self.pending_launch = None;
        self.folder_exit = None;
        self.apply()?;
        let (w, h) = self.size();
        // SAFETY: Our own window; put it at the top of the topmost band so it
        // covers the Dock and menu bar as a true full-screen launcher should.
        unsafe {
            self.previous = GetForegroundWindow();
            // Where the foreground goes when the board closes. Kept from the
            // last non-shell window instead of the current one: the Win key-up
            // lets the shell take the foreground before the board opens, and
            // handing it back to that would leave the user exactly where they
            // were stuck instead of back in the window they pressed Win from.
            if !self.previous.is_invalid()
                && !crate::app::is_ours(self.previous)
                && !muelle_shell::start_menu::in_front()
                // Hidden windows are not a place to go back to (see `close`).
                && IsWindowVisible(self.previous).as_bool()
            {
                RETURN_TO.store(self.previous.0 as isize, Ordering::Release);
            }
            crate::trace::trace!(
                "pad: abierto, anterior={} nuestro={} start_delante={} vuelta={}",
                self.previous.0 as isize,
                crate::app::is_ours(self.previous),
                muelle_shell::start_menu::in_front(),
                RETURN_TO.load(Ordering::Acquire)
            );
            // Allow focus while Launchpad is open so keyboard search and IME
            // work; `close()` restores `WS_EX_NOACTIVATE` when parking again.
            set_activatable(self.hwnd, true);
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.screen.left,
                self.screen.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            )?;
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            if std::env::var_os("WINOVA_PAD_NOFG").is_none() {
                force_foreground(self.hwnd);
            }
            // The menu bar stays on top, the Dock goes under the launcher.
            if std::env::var_os("WINOVA_PAD_NORESTACK").is_none() {
                crate::app::restack_shell();
            }
            // The caret blinks on a timer; the modal loop is otherwise idle.
            SetTimer(Some(self.hwnd), CARET_TIMER, CARET_BLINK, None);
        }
        self.focused = true;
        self.caret_on = true;
        self.caret.SetIsVisible(true)?;
        self.move_composition();
        // Icons are read from the shell off the UI thread; asking for them at
        // start-up would spend the first second of the session on a grid
        // nobody has asked to see yet.
        self.prime_icons();
        Ok(())
    }

    fn close(&mut self) {
        // The app the click asked for starts at the very end of this, once the
        // board is off screen.
        let launching = self.launching;
        self.visible = false;
        self.focused = false;
        self.ime.reset();
        clear_pad_ime_events();
        self.press_spent = false;
        self.drag = None;
        self.folder_exit = None;
        self.launching = false;
        self.launch = Spring::at(0.0, LAUNCH_OMEGA);
        self.hide_menu();
        // The board does not survive the pad: the next open starts on plain
        // icons that launch when clicked.
        self.leave_arrange();
        OPEN.store(false, Ordering::Release);
        // SAFETY: Our own window; the previous foreground is restored.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), CARET_TIMER);
            let _ = KillTimer(Some(self.hwnd), ARRANGE_TIMER);
            // Parked off the desktop rather than hidden. Showing a full-screen
            // composition window again costs DWM a few hundred milliseconds,
            // and the launcher is supposed to appear on the key release;
            // parked, it keeps its surface and takes neither pixels nor input.
            //
            // Always drop out of `HWND_TOPMOST` and re-apply `WS_EX_NOACTIVATE`
            // while parked: otherwise minimizing the last app on the desktop
            // lets Windows auto-focus this off-screen 1920x1080 window, which
            // makes Wallpaper Engine pause the live wallpaper.
            set_activatable(self.hwnd, false);
            let (w, h) = self.size();
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_NOTOPMOST),
                PARKED,
                PARKED,
                w as i32,
                h as i32,
                SWP_NOACTIVATE,
            );
            // When an app was just launched the foreground belongs to it:
            // handing it back here takes it away from the window that is
            // still coming up, which is how a game ends up not allowed into a
            // true full-screen mode.
            // The way back. `SetForegroundWindow` alone is refused for a
            // process that is not already in front, and the board never keeps
            // the foreground, so the hand-back silently did nothing and the
            // user was left with a keyboard that went nowhere. The attach
            // trick a drag uses is what actually moves it.
            if !launching {
                // The shell shows the search panel again a moment after the
                // board closes — measured at +70 ms — so the watch has to
                // outlive the board itself.
                muelle_shell::start_menu::watch_for(2500);
                let remembered = RETURN_TO.load(Ordering::Acquire);
                let target = if remembered != 0 {
                    HWND(remembered as *mut _)
                } else {
                    self.previous
                };
                // A window that is not on screen must never be given the
                // foreground: forcing it there leaves the keyboard pointing at
                // a window nobody can see. The search panel's invisible island
                // does exactly that, and the desktop then looks frozen — the
                // keys go somewhere, they just never arrive.
                // SAFETY: Read-only queries on a window that may have closed;
                // both are safe on a stale handle.
                let usable = !target.is_invalid()
                    && IsWindowVisible(target).as_bool()
                    && !muelle_shell::start_menu::is_surface_window(target);
                if usable {
                    let moved = crate::desktop::bring_to_front(target);
                    crate::trace::trace!(
                        "pad: vuelta a hwnd={} desde {}, movido={moved}",
                        target.0 as isize,
                        remembered != 0
                    );
                } else {
                    crate::trace::trace!(
                        "pad: cerrado sin destino visible (hwnd={}, recordado={remembered})",
                        target.0 as isize
                    );
                }
            }
        }
        if let Some(id) = self.pending_launch.take() {
            std::thread::spawn(move || {
                if let Err(error) = launcher::open(&id) {
                    eprintln!("winova: launchpad: {error}");
                }
            });
        }
    }

    fn apply(&mut self) -> Result<()> {
        let (w, h) = self.size();
        let value = self.appear.value.clamp(0.0, 1.0);
        let out = self.launch.value.clamp(0.0, 1.0);
        let scale = (0.96 + 0.04 * value) * (1.0 + LAUNCH_GROW * out);
        self.root
            .SetOpacity((value * (1.0 - out)).clamp(0.0, 1.0))?;
        // The whole board drifts towards the bottom-right corner while it
        // fades — the way macOS hands the click over to the app. Scaling about
        // a corner looked like a zoom instead of a departure, so the move is a
        // real translation and the scale is only enough to keep it from
        // reading as a flat slide.
        self.root.SetOffset(Vector3::new(
            w * LAUNCH_DRIFT * out,
            h * LAUNCH_DRIFT * out,
            0.0,
        ))?;
        self.root.SetScale(Vector3::new(scale, scale, 1.0))?;

        // The page layer slides between pages and grows out of a folder's
        // icon. Both layers carry the same transform, so a folder tile and the
        // apps around it never come apart mid-animation.
        let shift = (self.slide.value * w).round();
        let zoom = self.zoom.value.clamp(0.0, 1.0);
        let grow = ZOOM_FROM + (1.0 - ZOOM_FROM) * zoom;
        let fade = 0.25 + 0.75 * zoom;
        for layer in [&self.grid, &self.folder_layer] {
            layer.SetOffset(Vector3::new(-shift, 0.0, 0.0))?;
            layer.SetCenterPoint(self.zoom_center)?;
            layer.SetScale(Vector3::new(grow, grow, 1.0))?;
            layer.SetOpacity(fade)?;
        }
        self.title.SetOpacity(fade)?;
        Ok(())
    }

    fn run(&mut self, gfx: &Gfx) -> Result<()> {
        // Programs are installed and removed while the shell runs, and the
        // scan behind `installed_apps` is cached per session: without this the
        // grid a user opens is the one the last launch drew. The cached fast
        // path makes an unchanged list a comparison, not a walk.
        self.rebuild_apps(gfx)?;
        // An installer that only writes files broadcasts nothing this window
        // hears, so the list is also re-walked when it is old.
        let now = Instant::now();
        if self
            .apps_rescan_at
            .is_none_or(|at| now.duration_since(at) > APPS_RESCAN_INTERVAL)
        {
            self.apps_rescan_at = Some(now);
            self.rescan_apps();
        }
        if !self.visible {
            self.pump(gfx)?;
            // Every open starts on the full grid, as macOS does: the last
            // search and the last opened folder are not carried over.
            self.query.clear();
            self.ime.reset();
            clear_pad_ime_events();
            self.open_folder = None;
            self.set_query(gfx)?;
            let opening = Instant::now();
            self.open()?;
            probe(format_args!("open: shown after {:?}", opening.elapsed()));
        }
        if self.closing {
            self.appear.target = 0.0;
        }
        let mut msg = MSG::default();
        // Frame times of the page slide, in milliseconds, until it settles.
        let mut slide_frames: Vec<f32> = Vec::new();
        loop {
            let animating = !self.appear.is_settled()
                || !self.slide.is_settled()
                || !self.zoom.is_settled()
                || !self.launch.is_settled()
                || crate::app::dock_animating();
            if animating {
                // Pump messages across ALL windows on the UI thread (bounded by
                // `MESSAGES_PER_FRAME`) so the dock, menu bar, tray, and WGC
                // glass updates are never starved while Launchpad animates.
                let mut drained = 0u32;
                while drained < MESSAGES_PER_FRAME
                    && unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() }
                {
                    if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                        unsafe { PostQuitMessage(msg.wParam.0 as i32) };
                        self.close();
                        return Ok(());
                    }
                    if crate::menu::route(&msg) {
                        continue;
                    }
                    drained += 1;
                    self.drain_ime_events(gfx);
                    match self.handle(gfx, &msg) {
                        Handled::Close => {
                            self.closing = true;
                            self.appear.target = 0.0;
                        }
                        Handled::No => unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        },
                        Handled::Yes => {}
                    }
                    self.drain_ime_events(gfx);
                    self.pump(gfx)?;
                }
                let now = Instant::now();
                let raw = (now - self.last_frame).as_secs_f32();
                let dt = raw.min(0.05);
                self.last_frame = now;
                if muelle_shell::system::reduce_motion() {
                    self.appear.snap();
                    self.slide.snap();
                    self.zoom.snap();
                    self.launch.snap();
                } else {
                    self.appear.step(dt);
                    self.slide.step(dt);
                    self.zoom.step(dt);
                    self.launch.step(dt);
                }
                if !self.slide.is_settled() {
                    slide_frames.push(raw * 1000.0);
                }
                if self.slide.is_settled() && !slide_frames.is_empty() {
                    let mut sorted = slide_frames.clone();
                    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let worst = sorted.last().copied().unwrap_or(0.0);
                    let median = sorted[sorted.len() / 2];
                    let janky = sorted.iter().filter(|frame| **frame > 20.0).count();
                    probe(format_args!(
                        "frames: n={} worst={worst:.1}ms median={median:.1}ms over20={janky} all={:?}",
                        sorted.len(),
                        sorted
                            .iter()
                            .map(|f| (f * 10.0).round() / 10.0)
                            .collect::<Vec<_>>()
                    ));
                    slide_frames.clear();
                }
                self.apply()?;
                if crate::app::dock_animating() {
                    crate::app::tick_dock();
                }
                unsafe {
                    let _ = DwmFlush();
                }
            } else {
                // SAFETY: Standard modal loop; WM_QUIT is left for the dock.
                let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                if got.0 <= 0 {
                    if got.0 == 0 {
                        unsafe { PostQuitMessage(msg.wParam.0 as i32) };
                    }
                    self.close();
                    return Ok(());
                }
                if crate::menu::route(&msg) {
                    continue;
                }
                self.drain_ime_events(gfx);
                match self.handle(gfx, &msg) {
                    Handled::Close => {
                        self.closing = true;
                        self.appear.target = 0.0;
                    }
                    Handled::No => unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    },
                    Handled::Yes => {}
                }
                self.drain_ime_events(gfx);
                self.pump(gfx)?;
                // Springs may have been snapped by the message (reduce
                // motion), so the frame is drawn even when nothing is left
                // to animate.
                self.apply()?;
                if crate::app::dock_animating() {
                    crate::app::tick_dock();
                }
                // The loop sat in `GetMessageW` for however long the pad was
                // idle. Leaving `last_frame` there would hand the first frame
                // of the next animation the whole idle gap, and the spring
                // would jump a third of the way in one step — which is what a
                // page turn looked like: a hitch, then a glide.
                self.last_frame = Instant::now();
            }
            if self.closing && self.appear.is_settled() {
                break;
            }
            if self.launching && self.launch.is_settled() {
                break;
            }
        }
        self.close();
        Ok(())
    }

    fn handle(&mut self, gfx: &Gfx, msg: &MSG) -> Handled {
        if msg.hwnd != self.hwnd {
            return Handled::No;
        }
        let x = (msg.lParam.0 & 0xFFFF) as i16 as f32;
        let y = ((msg.lParam.0 >> 16) & 0xFFFF) as i16 as f32;
        match msg.message {
            WM_CLOSE | CLOSE_PAD => Handled::Close,
            APPS_CHANGED => {
                // Installers broadcast in bursts — one per association, often
                // several a second. One rescan per burst keeps the walk off
                // this thread's back without missing the last notification.
                let now = Instant::now();
                if self
                    .apps_rescan_at
                    .is_none_or(|at| now.duration_since(at) > APPS_RESCAN_GAP)
                {
                    self.apps_rescan_at = Some(now);
                    self.rescan_apps();
                }
                Handled::Yes
            }
            APPS_REFRESHED => {
                // The list underneath is the new one: rebuild the grid, then
                // stay on the page the user is looking at. A rebuild in the
                // middle of a drag would leave the tile in mid-air.
                if !self.arranging {
                    let page = self.page;
                    if self.rebuild_apps(gfx).is_ok() {
                        let _ = self.keep_page(page);
                    }
                }
                Handled::Yes
            }
            WM_ACTIVATE if (msg.wParam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                if crate::menu::is_open() || self.menu.is_some() {
                    Handled::Yes
                } else {
                    self.close_if_armed()
                }
            }
            WM_KILLFOCUS => {
                if crate::menu::is_open() || self.menu.is_some() {
                    Handled::Yes
                } else {
                    self.close_if_armed()
                }
            }
            crate::menu::MENU_CHOICE => {
                let cmd = msg.wParam.0 as u32;
                let item = self.menu.take();
                // Guard against the mouse-up from clicking a menu row falling
                // through onto the tile underneath Launchpad.
                self.press_spent = true;
                self.menu_closed_at = Some(Instant::now());
                // Restore keyboard focus to Launchpad if we are staying open,
                // and IMMEDIATELY restack the shell so the Dock stays above
                // Launchpad instead of getting buried after consecutive clicks.
                if cmd == 0 || cmd == 4 || cmd == 5 {
                    unsafe {
                        force_foreground(self.hwnd);
                    }
                    if std::env::var_os("WINOVA_PAD_NORESTACK").is_none() {
                        crate::app::restack_shell();
                    }
                }
                match (cmd, item) {
                    (1, Some(it)) => {
                        let _ = self.activate(gfx, it);
                    }
                    (2, Some(GridItem::App(index))) => {
                        if let Some(tile) = self.tiles.get(index) {
                            let id = tile.app.id.clone();
                            let _ = crate::shell_work::dispatch(
                                crate::shell_work::Action::OpenAsAdmin { id },
                            );
                            return Handled::Close;
                        }
                    }
                    (3, Some(GridItem::App(index))) => {
                        if let Some(tile) = self.tiles.get(index) {
                            let path = tile.app.id.clone();
                            if !path.starts_with("shell:") {
                                let _ = crate::shell_work::dispatch(
                                    crate::shell_work::Action::Reveal { path },
                                );
                                return Handled::Close;
                            }
                        }
                    }
                    (6, Some(GridItem::App(index))) => {
                        if let Some(tile) = self.tiles.get(index) {
                            let target = find_start_menu_location(&tile.app.name, &tile.app.id);
                            let path = target.to_string_lossy().into_owned();
                            let action = if target.is_file() {
                                crate::shell_work::Action::Reveal { path }
                            } else {
                                crate::shell_work::Action::Open { id: path }
                            };
                            let _ = crate::shell_work::dispatch(action);
                            return Handled::Close;
                        }
                    }
                    (4, _) => {
                        if self.open_folder.is_some() {
                            let _ = self.close_folder(gfx);
                        }
                        let _ = self.enter_arrange(gfx);
                    }
                    (5, Some(GridItem::App(index))) => {
                        let _ = self.hide_app(gfx, index);
                    }
                    _ => {}
                }
                Handled::Yes
            }
            WM_MOUSEMOVE => {
                self.pointer = (x, y);
                if let Some(mut drag) = self.drag.take() {
                    let threshold = self.px(DRAG_START);
                    let dx = x - drag.start_x;
                    let dy = y - drag.start_y;
                    if !drag.moved && dx.hypot(dy) > threshold {
                        drag.moved = true;
                    }
                    if drag.moved && (self.arranging || drag.free) {
                        // Free placement: the tile goes where the pointer is,
                        // and surrounding icons smoothly slide aside to make room.
                        let _ = self.follow_pointer(&drag);
                        if drag.free {
                            let _ = self.mark_free_drop(drag.item, x, y);
                        } else {
                            let _ = self.mark_drop(drag.item, x, y);
                        }
                    } else if drag.moved && matches!(drag.item, GridItem::App(_)) {
                        let _ = self.follow_pointer(&drag);
                        if self.open_folder.is_some() {
                            // Carrying a tile out of a folder. Resting beside
                            // the folder's icons is what takes it out of the
                            // folder, so that wait is watched from here.
                            self.track_folder_exit(x);
                            self.hovered = None;
                            let _ = self.selection.SetIsVisible(false);
                            let _ = self.selection_edge.SetIsVisible(false);
                        } else {
                            self.hovered = self.item_at(x, y).filter(|item| *item != drag.item);
                            let _ = self.selection_hit();
                        }
                    }
                    self.drag = Some(drag);
                    return Handled::Yes;
                }
                if crate::menu::is_open() {
                    return Handled::Yes;
                }
                self.hovered = self.item_at(x, y);
                let _ = self.selection_hit();
                Handled::Yes
            }
            WM_LBUTTONDOWN => {
                self.pointer = (x, y);
                if crate::menu::is_open() || self.menu.is_some() {
                    self.hide_menu();
                    self.press_spent = true;
                    return Handled::Yes;
                }
                if self.hidden_count > 0 && inside_box(self.hidden_box, x, y) {
                    self.press_spent = true;
                    let _ = self.restore_hidden(gfx);
                    return Handled::Yes;
                }
                if let Some(app) = self.badge_at(x, y) {
                    self.press_spent = true;
                    let _ = self.hide_app(gfx, app);
                    return Handled::Yes;
                }
                probe(format_args!(
                    "down {x},{y} item={:?} page={} slide={:.3} shift={:.1} open={:?}",
                    self.item_at(x, y),
                    self.page,
                    self.slide.value,
                    self.grid_shift(),
                    self.open_folder
                ));
                // A click elsewhere keeps the name that was being typed: the
                // click is about to change what is on screen anyway.
                if self.rename.is_some() {
                    let _ = self.commit_rename(gfx);
                }
                if let Some(hit) = self.title_hit(x, y) {
                    self.title_press = Some(hit);
                    return Handled::Yes;
                }
                if let Some(page) = self.dot_at(x, y) {
                    self.press_spent = true;
                    if page != self.page {
                        self.page = page;
                        self.slide.target = page as f32;
                        self.selected = Some(0);
                        self.hovered = None;
                        let _ = self.layout_grid();
                    }
                    return Handled::Yes;
                }
                if let Some(item) = self.item_at(x, y) {
                    let root = match item {
                        GridItem::App(index) => &self.tiles[index].root,
                        GridItem::Folder(index) => &self.folder_tiles[index].root,
                    };
                    if let Ok(root_offset) = root.Offset() {
                        self.drag = Some(Drag {
                            item,
                            start_x: x,
                            start_y: y,
                            root_offset,
                            moved: false,
                            press_at: Instant::now(),
                            free: false,
                        });
                        // Watches for the hold that starts an arrangement.
                        // Started here rather than at open so an idle pad
                        // wakes up for nothing.
                        unsafe {
                            SetTimer(Some(self.hwnd), ARRANGE_TIMER, 60, None);
                        }
                    }
                    Handled::Yes
                } else if self.search_contains(x, y) {
                    self.press_spent = true;
                    // The field is drawn, not a control: the pad has to take
                    // the keyboard itself, or the click types into whatever
                    // window was focused before.
                    // SAFETY: Our own live window; the call only changes
                    // which window owns the foreground and the focus.
                    unsafe {
                        force_foreground(self.hwnd);
                    }
                    if std::env::var_os("WINOVA_PAD_NORESTACK").is_none() {
                        crate::app::restack_shell();
                    }
                    self.focused = true;
                    self.caret_on = true;
                    let _ = self.caret.SetIsVisible(true);
                    self.move_composition();
                    Handled::Yes
                } else if self.open_folder.is_some() {
                    // The press is spent closing the folder: the matching
                    // WM_LBUTTONUP must not fall through and close the entire
                    // Launchpad right after the folder closes.
                    self.press_spent = true;
                    let _ = self.close_folder(gfx);
                    Handled::Yes
                } else if self.arranging {
                    // Empty space is the way out, exactly as the hint says.
                    // The press is spent here: leaving the board must not also
                    // close the pad on the release that follows it, or "click
                    // empty space when done" would mean "and lose the pad".
                    self.press_spent = true;
                    self.leave_arrange();
                    let _ = self.layout_grid();
                    Handled::Yes
                } else {
                    Handled::Close
                }
            }
            // A real right click always carries the pointer position; drop the
            // positionless ones so a stray message cannot close a menu that a
            // real click just opened. Open the context menu on `WM_RBUTTONUP`
            // (matching Desktop & Widgets) so releasing the right button never
            // steals focus back from the newly opened `crate::menu` popup.
            WM_RBUTTONDOWN if msg.lParam.0 == 0 => Handled::No,
            WM_RBUTTONDOWN => {
                self.hide_menu();
                Handled::Yes
            }
            WM_RBUTTONUP if msg.lParam.0 == 0 => Handled::No,
            WM_RBUTTONUP => {
                if self.rename.is_none() && !self.arranging {
                    match self.item_at(x, y) {
                        Some(item @ GridItem::App(_)) => {
                            if let Err(error) = self.show_menu(gfx, item, x, y) {
                                eprintln!("winova: Launchpad: menu: {error}");
                            }
                        }
                        // The wallpaper takes the other way in. There is no
                        // permanent button, so the two gestures that already
                        // exist — hold a tile, or right-click the background —
                        // are what the mode is reached with.
                        None if self.open_folder.is_none() && !self.search_contains(x, y) => {
                            let _ = self.enter_arrange(gfx);
                        }
                        _ => {}
                    }
                }
                Handled::Yes
            }
            WM_LBUTTONUP => {
                // The hold watcher has done its job either way.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), ARRANGE_TIMER);
                }
                if std::mem::take(&mut self.press_spent) {
                    return Handled::Yes;
                }
                // Never let a stray mouse-up immediately after dismissing or
                // clicking the right-click context menu activate a tile under it.
                if self
                    .menu_closed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(260))
                {
                    return Handled::Yes;
                }
                if let Some(hit) = self.title_press.take() {
                    match hit {
                        TitleHit::Back => {
                            let _ = self.close_folder(gfx);
                        }
                        TitleHit::Name => {
                            let _ = self.start_rename(gfx);
                        }
                    }
                    return Handled::Yes;
                }
                if self.arranging {
                    // The board stays open: several tiles in a row is the
                    // point. Empty space or Esc is what closes it.
                    self.edge_band = None;
                    self.edge_turned = None;
                    self.folder_exit = None;
                    let _ = self.hide_edge_cues();
                    if let Some(drag) = self.drag.take()
                        && drag.moved
                    {
                        let _ = self.commit_arrange(drag.item, x, y, false);
                    }
                    return Handled::Yes;
                }
                if let Some(drag) = self.drag.take() {
                    self.folder_exit = None;
                    if drag.moved && drag.free {
                        // A tile taken out of a folder: this drop is the one
                        // placement the gesture makes, so the board is not
                        // left in arrange mode behind it.
                        let _ = self.commit_arrange(drag.item, x, y, true);
                        return Handled::Yes;
                    }
                    if drag.moved {
                        if let GridItem::App(app) = drag.item {
                            let target = self.item_at(x, y);
                            if self.open_folder.is_some() {
                                // Inside a folder the only gesture is dragging
                                // out: off the folder's icons and the app
                                // leaves, which is how a folder gets undone.
                                // It leaves at the pointer, not at the end of
                                // the board.
                                if self.beside_folder(x) || self.outside_grid(x, y) {
                                    let _ = self.detach_from_folder(gfx, app, x, y);
                                } else {
                                    let _ = self.layout_grid();
                                }
                            } else {
                                match target {
                                    Some(GridItem::App(other)) if other != app => {
                                        let _ = self.group_apps(gfx, app, other);
                                    }
                                    Some(GridItem::Folder(folder)) => {
                                        let _ = self.add_to_folder(gfx, folder, app);
                                    }
                                    _ => {
                                        let _ = self.layout_grid();
                                    }
                                }
                            }
                        } else {
                            let _ = self.layout_grid();
                        }
                        return Handled::Yes;
                    }
                    if self.item_at(x, y) == Some(drag.item) {
                        let _ = self.activate(gfx, drag.item);
                        return Handled::Yes;
                    }
                    return Handled::Yes;
                }
                // Only close on empty-space release when there was no tile press;
                // never activate a tile from an orphaned `WM_LBUTTONUP` whose
                // `WM_LBUTTONDOWN` belonged to a popup menu.
                if self.item_at(x, y).is_some() || self.search_contains(x, y) {
                    // Ignore orphaned release over a tile or search box.
                } else if self.open_folder.is_some() {
                    let _ = self.close_folder(gfx);
                } else {
                    return Handled::Close;
                }
                Handled::Yes
            }
            WM_MOUSEWHEEL => {
                let delta = ((msg.wParam.0 >> 16) & 0xFFFF) as i16;
                // Scrolling up walks back a page, the way any list does.
                self.wheel_by(-f32::from(delta));
                Handled::Yes
            }
            WM_MOUSEHWHEEL => {
                let delta = ((msg.wParam.0 >> 16) & 0xFFFF) as i16;
                // A trackpad's two-finger swipe arrives here, not above.
                self.wheel_by(f32::from(delta));
                Handled::Yes
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => self.key(gfx, msg.wParam.0 as u16),
            WM_TIMER if msg.wParam.0 == ARRANGE_TIMER => {
                if let Some(drag) = self.drag {
                    if !self.arranging
                        && !drag.moved
                        && self.query.is_empty()
                        && drag.press_at.elapsed() >= HOLD_TO_ARRANGE
                    {
                        let _ = self.enter_arrange(gfx);
                    } else if self.arranging && drag.moved {
                        // Commit any pending debounced dodge once the cursor settles.
                        let (px, py) = self.pointer;
                        if drag.free {
                            let _ = self.mark_free_drop(drag.item, px, py);
                        } else {
                            let _ = self.mark_drop(drag.item, px, py);
                        }
                        // Held against an edge, the grid pages along — the
                        // only way to carry a tile past the screen's width.
                        let _ = self.edge_page();
                    } else if drag.moved
                        && self.open_folder.is_some()
                        && self.folder_exit_due()
                        && let GridItem::App(app) = drag.item
                    {
                        // The tile has rested beside the folder long enough:
                        // hand it to the board, and keep it in the hand.
                        let (x, y) = self.pointer;
                        self.folder_exit = None;
                        let _ = self.detach_from_folder(gfx, app, x, y);
                        if let Some(root) = self.tiles.get(app).map(|tile| &tile.root)
                            && let Ok(offset) = root.Offset()
                        {
                            let mut drag = drag;
                            drag.start_x = x;
                            drag.start_y = y;
                            drag.root_offset = offset;
                            drag.free = true;
                            self.drag = Some(drag);
                            let _ = self.follow_pointer(&drag);
                            let _ = self.mark_free_drop(drag.item, x, y);
                        }
                    }
                }
                Handled::Yes
            }
            WM_TIMER if msg.wParam.0 == CARET_TIMER => {
                self.caret_on = !self.caret_on;
                let typing_name = self.rename.is_some();
                let _ = self
                    .caret
                    .SetIsVisible(self.caret_on && self.focused && !typing_name);
                if typing_name {
                    let _ = self.title_caret.SetIsVisible(self.caret_on);
                }
                Handled::Yes
            }
            IME_WAKE => Handled::Yes,
            _ => Handled::No,
        }
    }

    fn close_if_armed(&self) -> Handled {
        // Windows reads the same key-up as a Win tap and opens Start on top of
        // the board. Closing here would leave the user looking at Start, which
        // is the opposite of what the Win key is for; `app` closes the menu a
        // moment later and the board takes the screen back.
        if muelle_shell::start_menu::in_front() {
            return Handled::Yes;
        }
        // A launching app takes the foreground on its way up; that is the
        // board doing its job, not a click somewhere else.
        if self.launching {
            return Handled::Yes;
        }
        if self.opened.elapsed() > ARM_DELAY && self.drag.is_none() {
            Handled::Close
        } else {
            Handled::Yes
        }
    }

    /// Keys while a folder's name is being typed. Everything else falls
    /// through, so letters still reach the field as characters.
    fn rename_key(&mut self, gfx: &Gfx, key: u16) -> Handled {
        match key {
            k if k == VK_ESCAPE.0 => {
                let _ = self.cancel_rename(gfx);
                Handled::Yes
            }
            k if k == VK_RETURN.0 => {
                let _ = self.commit_rename(gfx);
                Handled::Yes
            }
            k if k == VK_BACK.0 => {
                if let Some(rename) = &mut self.rename {
                    rename.text.pop();
                }
                let _ = self.layout_title(gfx);
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn key(&mut self, gfx: &Gfx, key: u16) -> Handled {
        const VK_PROCESSKEY: u16 = 0xE5;
        if key == VK_PROCESSKEY {
            // Let the modal pump call `TranslateMessage` + `DispatchMessageW`
            // so Windows IME/TSF receives every composition keystroke instead
            // of being starved after the first letter.
            return Handled::No;
        }
        if self.ime.is_composing() {
            if (key == VK_BACK.0 || key == VK_ESCAPE.0 || key == VK_RETURN.0)
                && !has_active_os_composition(self.hwnd)
            {
                self.ime.reset();
                if self.rename.is_some() {
                    let _ = self.layout_title(gfx);
                } else {
                    let _ = self.set_query(gfx);
                }
            } else {
                return Handled::No;
            }
        }
        if self.rename.is_some() {
            return self.rename_key(gfx, key);
        }
        match key {
            k if k == VK_ESCAPE.0 => {
                if self.arranging {
                    // Esc leaves the board, it does not close the pad.
                    self.leave_arrange();
                    let _ = self.layout_grid();
                    Handled::Yes
                } else if self.open_folder.is_some() {
                    let _ = self.close_folder(gfx);
                    Handled::Yes
                } else {
                    Handled::Close
                }
            }
            k if k == VK_RETURN.0 => {
                let per_page = self.columns * self.rows;
                if let Some(item) = self
                    .selected
                    .and_then(|slot| self.filtered.get(self.page * per_page + slot).copied())
                {
                    let _ = self.activate(gfx, item);
                }
                Handled::Yes
            }
            k if k == VK_BACK.0 => {
                if self.open_folder.is_some() && self.query.is_empty() {
                    let _ = self.close_folder(gfx);
                } else {
                    self.query.pop();
                    let _ = self.set_query(gfx);
                }
                Handled::Yes
            }
            k if k == VK_LEFT.0 => {
                self.move_selection(-1, 0);
                Handled::Yes
            }
            k if k == VK_RIGHT.0 => {
                self.move_selection(1, 0);
                Handled::Yes
            }
            k if k == VK_UP.0 => {
                self.move_selection(0, -1);
                Handled::Yes
            }
            k if k == VK_DOWN.0 => {
                self.move_selection(0, 1);
                Handled::Yes
            }
            k if k == VK_PRIOR.0 => {
                self.step_page(false);
                Handled::Yes
            }
            k if k == VK_NEXT.0 => {
                self.step_page(true);
                Handled::Yes
            }
            k if k == VK_F2.0 => {
                if self.open_folder.is_some() {
                    let _ = self.start_rename(gfx);
                }
                Handled::Yes
            }
            k if k == VK_HOME.0 => {
                self.selected = Some(0);
                self.hovered = None;
                let _ = self.selection_hit();
                Handled::Yes
            }
            k if k == VK_END.0 => {
                let per_page = self.columns * self.rows;
                let page_start = self.page * per_page;
                let last = self.filtered.len().min(page_start + per_page);
                self.selected = Some(last.saturating_sub(page_start + 1));
                self.hovered = None;
                let _ = self.selection_hit();
                Handled::Yes
            }
            // Printable/typing keys must fall through to TranslateMessage so
            // WM_CHAR is generated. Returning Handled::Yes here skips the
            // TranslateMessage call in the pump, so Latin input never reached
            // the query (IME composition did, via WM_IME_COMPOSITION).
            _ => Handled::No,
        }
    }

    fn search_contains(&self, x: f32, y: f32) -> bool {
        let (_, width, left, top) = self.search_box();
        x >= left && x < left + width && y >= top && y < top + self.px(SEARCH_H)
    }

    fn grid_origin(&self) -> (f32, f32, f32) {
        let (w, h) = self.size();
        let pitch_x = self.px(TILE_W);
        let pitch_y = self.px(TILE_H);
        let columns = ((w - self.px(80.0)) / pitch_x).floor().clamp(4.0, 7.0) as usize;
        let top = self.px(GRID_TOP);
        let bottom = self.px(154.0);
        let rows = (((h - top - bottom) / pitch_y).floor()).clamp(3.0, 5.0) as usize;
        let grid_w = columns as f32 * pitch_x;
        let grid_h = rows as f32 * pitch_y;
        let x0 = ((w - grid_w) / 2.0).round();
        let y0 = (top + ((h - top - bottom - grid_h) / 2.0).max(0.0)).round();
        (x0, y0, pitch_x)
    }

    fn item_at(&self, x: f32, y: f32) -> Option<GridItem> {
        let page = self.visible_page();
        let per_page = self.columns * self.rows;
        let page_start = page * per_page;
        let page_end = self.filtered.len().min(page_start + per_page);
        if page_start >= page_end {
            return None;
        }
        let (x0, y0, pitch_x) = self.grid_origin();
        let page_x = x0 + page as f32 * self.size().0;
        let pitch_y = self.px(TILE_H);
        let local = x - self.grid_shift();
        for (slot, &item) in self.filtered[page_start..page_end].iter().enumerate() {
            let left = page_x + (slot % self.columns) as f32 * pitch_x;
            let top = y0 + (slot / self.columns) as f32 * pitch_y;
            if local >= left
                && local < left + self.px(TILE_W)
                && y >= top
                && y < top + self.px(TILE_H)
            {
                return Some(item);
            }
        }
        None
    }

    /// Keeps a dragged tile under the pointer.
    fn follow_pointer(&self, drag: &Drag) -> Result<()> {
        let (x, y) = self.pointer;
        let root = match drag.item {
            GridItem::App(index) => &self.tiles[index].root,
            GridItem::Folder(index) => &self.folder_tiles[index].root,
        };
        root.SetOffset(Vector3::new(
            drag.root_offset.X + (x - drag.start_x),
            drag.root_offset.Y + (y - drag.start_y),
            0.0,
        ))?;
        Ok(())
    }

    /// The index in `filtered` a tile dropped at `(x, y)` would take.
    ///
    /// Clamped to the page under the pointer: a drop can only land on a page
    /// the user is looking at, and the edge-paging timer is what carries a tile
    /// to another one.
    fn arrange_slot(&self, x: f32, y: f32) -> Option<usize> {
        let per_page = self.columns * self.rows;
        // The page being turned *to*, not the one still sliding out: right
        // after an edge turn the ring has to point at the new page, and the
        // spring has not moved yet when the turn is decided.
        let page = self.page;
        let page_start = page * per_page;
        let page_end = self.filtered.len().min(page_start + per_page);
        if page_start >= page_end {
            return None;
        }
        let (x0, y0, pitch_x) = self.grid_origin();
        let pitch_y = self.px(TILE_H);
        // Half a tile of slack on every side, so aiming at an edge slot does
        // not need pixel accuracy. Beyond that the drop is a miss, and a miss
        // leaves the grid alone instead of dumping the tile in the first row.
        let slack = self.px(TILE_H) / 2.0;
        if y < y0 - slack || y > y0 + self.rows as f32 * pitch_y + slack {
            return None;
        }
        // Measured against the page being turned *to*: right after an edge
        // turn the spring has not moved yet, and reading the half-slid value
        // would measure the pointer against the page it is leaving.
        let (w, _) = self.size();
        let local = x + self.slide.target * w - page as f32 * w;
        if local < x0 - self.px(TILE_W) / 2.0
            || local > x0 + self.columns as f32 * pitch_x + self.px(TILE_W) / 2.0
        {
            return None;
        }
        let column = ((local - x0) / pitch_x)
            .floor()
            .clamp(0.0, (self.columns - 1) as f32);
        let row = ((y - y0) / pitch_y)
            .floor()
            .clamp(0.0, (self.rows - 1) as f32);
        let slot = row as usize * self.columns + column as usize;
        Some((page_start + slot).min(page_end))
    }

    /// Shows where the drop would land, or hides the ring when the pointer is
    /// off the grid.
    /// Highlights the slot a drop would fill and smoothly dodges surrounding
    /// tiles out of the way (macOS Launchpad arrange feel).
    fn mark_drop(&mut self, dragged: GridItem, x: f32, y: f32) -> Result<()> {
        match self.arrange_slot(x, y) {
            Some(index) => {
                self.place_ring(index)?;
                self.preview_dodge(dragged, Some(index))
            }
            None => {
                self.selection.SetIsVisible(false)?;
                self.selection_edge.SetIsVisible(false)?;
                self.preview_dodge(dragged, None)
            }
        }
    }

    /// The same ring + live dodge for a tile that came out of a folder.
    fn mark_free_drop(&mut self, dragged: GridItem, x: f32, y: f32) -> Result<()> {
        let slot = self.main_slot_at(x, y).min(self.filtered.len().saturating_sub(1));
        self.place_ring(slot)?;
        self.preview_dodge(dragged, Some(slot))
    }

    /// Smoothly slides non-dragged tiles aside via GPU-composited DComp
    /// `Vector3KeyFrameAnimation` whenever the hovered drop slot settles.
    fn preview_dodge(&mut self, dragged: GridItem, target: Option<usize>) -> Result<()> {
        if self.dodge_slot == target {
            self.dodge_pending = None;
            return Ok(());
        }
        // Debounce rapid sweeps across intermediate tiles so surrounding icons
        // don't twitch back and forth when dragging quickly across the grid.
        let now = Instant::now();
        match self.dodge_pending {
            Some((pending_target, since)) if pending_target == target => {
                if now.saturating_duration_since(since) < DODGE_DEBOUNCE {
                    return Ok(());
                }
            }
            _ => {
                self.dodge_pending = Some((target, now));
                return Ok(());
            }
        }
        self.dodge_pending = None;
        self.dodge_slot = target;

        let (w, _) = self.size();
        let (x0, y0, pitch_x) = self.grid_origin();
        let pitch_y = self.px(TILE_H);
        let per_page = (self.columns * self.rows).max(1);
        let reduce = muelle_shell::system::reduce_motion();

        let mut preview = self.filtered.clone();
        if let Some(slot) = target
            && let Some(from) = preview.iter().position(|it| *it == dragged)
        {
            preview.remove(from);
            let insert = slot.min(preview.len());
            preview.insert(insert, dragged);
        }

        let ease = if !reduce {
            self.compositor
                .CreateCubicBezierEasingFunction(
                    Vector2::new(0.22, 1.0),
                    Vector2::new(0.36, 1.0),
                )
                .ok()
        } else {
            None
        };

        for (index, &item) in preview.iter().enumerate() {
            if item == dragged {
                continue;
            }
            let page = index / per_page;
            let slot = index % per_page;
            let column = slot % self.columns;
            let row = slot / self.columns;
            let dest = Vector3::new(
                x0 + page as f32 * w + column as f32 * pitch_x,
                y0 + row as f32 * pitch_y,
                0.0,
            );
            let root = match item {
                GridItem::App(idx) => &self.tiles[idx].root,
                GridItem::Folder(idx) => &self.folder_tiles[idx].root,
            };
            let current = root.Offset().unwrap_or(dest);
            if (current.X - dest.X).abs() < 0.5 && (current.Y - dest.Y).abs() < 0.5 {
                continue;
            }
            if reduce {
                let _ = root.StopAnimation(windows::core::h!("Offset"));
                let _ = root.SetOffset(dest);
            } else if let Ok(anim) = self.compositor.CreateVector3KeyFrameAnimation() {
                // 180 ms in 100-nanosecond ticks.
                let _ = anim.SetDuration(windows::Foundation::TimeSpan {
                    Duration: 1_800_000,
                });
                let _ = anim.InsertKeyFrame(0.0, current);
                if let Some(ref e) = ease {
                    let _ = anim.InsertKeyFrameWithEasingFunction(1.0, dest, e);
                } else {
                    let _ = anim.InsertKeyFrame(1.0, dest);
                }
                let _ = root.StartAnimation(windows::core::h!("Offset"), &anim);
            } else {
                let _ = root.SetOffset(dest);
            }
        }
        Ok(())
    }

    /// Parks the hover ring on the slot a drop would fill. Same ring as the
    /// keyboard selection, so nothing new has to be drawn.
    fn place_ring(&mut self, index: usize) -> Result<()> {
        let per_page = self.columns * self.rows;
        let page = self.page;
        let slot = index
            .saturating_sub(page * per_page)
            .min(per_page.saturating_sub(1));
        let (x0, y0, pitch_x) = self.grid_origin();
        let icon = self.px(ICON_LOGICAL);
        let halo = self.px(ICON_LOGICAL + SELECTION_HALO);
        // Page coordinates: the ring lives in the page layer, which is what
        // moves between pages. Adding the page's screen offset here put the
        // ring on the next page over.
        let x =
            (x0 + (slot % self.columns) as f32 * pitch_x + (self.px(TILE_W) - halo) / 2.0).round();
        let y = (y0 + (slot / self.columns) as f32 * self.px(TILE_H) + self.px(6.0)
            - (halo - icon) / 2.0)
            .round();
        self.selection.SetOffset(Vector3::new(x, y, 0.0))?;
        self.selection_edge
            .SetOffset(Vector3::new(x - 1.0, y - 1.0, 0.0))?;
        self.selection.SetIsVisible(true)?;
        self.selection_edge.SetIsVisible(self.rim)?;
        Ok(())
    }

    /// Where the hide badge sits inside a tile, in tile-local pixels.
    fn badge_left(&self) -> f32 {
        self.px((TILE_W + ICON_LOGICAL) / 2.0 - BADGE_SIDE + 9.0)
    }

    fn badge_visual(&self, gfx: &Gfx) -> Result<ContainerVisual> {
        let side = self.px(BADGE_SIDE);
        let root = gfx.compositor.CreateContainerVisual()?;
        root.SetSize(Vector2::new(side, side))?;
        let disc = rounded_in(
            &self.compositor,
            side,
            side,
            side / 2.0,
            rgba(28, 28, 30, 232),
            Some(rgba(255, 255, 255, 55)),
        )?;
        root.Children()?.InsertAtTop(&disc)?;
        let cross = gfx.text_brush_sized("×", self.scale, CAPTION, true, Ink::Light)?;
        let glyph = gfx.compositor.CreateSpriteVisual()?;
        glyph.SetSize(Vector2::new(cross.width, cross.height))?;
        glyph.SetOffset(Vector3::new(
            ((side - cross.width) / 2.0).round(),
            ((side - cross.height) / 2.0).round(),
            0.0,
        ))?;
        glyph.SetBrush(&cross.brush)?;
        root.Children()?.InsertAtTop(&glyph)?;
        Ok(root)
    }

    /// Builds the badges on first use, then just shows and hides them.
    fn sync_badges(&mut self, gfx: &Gfx) -> Result<()> {
        if self.arranging && !self.badges_ready {
            let mut badges = Vec::with_capacity(self.tiles.len());
            for _ in 0..self.tiles.len() {
                badges.push(self.badge_visual(gfx)?);
            }
            let left = self.badge_left();
            for (tile, badge) in self.tiles.iter_mut().zip(badges) {
                badge.SetOffset(Vector3::new(left, 0.0, 0.0))?;
                badge.SetIsVisible(false)?;
                tile.root.Children()?.InsertAtTop(&badge)?;
                tile.badge = Some(badge);
            }
            self.badges_ready = true;
        }
        for tile in &self.tiles {
            if let Some(badge) = &tile.badge {
                badge.SetIsVisible(self.arranging)?;
            }
        }
        Ok(())
    }

    /// The app whose hide badge is under the pointer.
    fn badge_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.arranging {
            return None;
        }
        let page = self.visible_page();
        let per_page = self.columns * self.rows;
        let page_start = page * per_page;
        let page_end = self.filtered.len().min(page_start + per_page);
        if page_start >= page_end {
            return None;
        }
        let (x0, y0, pitch_x) = self.grid_origin();
        let pitch_y = self.px(TILE_H);
        let local = x - self.grid_shift();
        let side = self.px(BADGE_SIDE);
        let left = self.badge_left();
        for (slot, &item) in self.filtered[page_start..page_end].iter().enumerate() {
            let GridItem::App(index) = item else {
                continue;
            };
            let bx =
                x0 + page as f32 * self.size().0 + (slot % self.columns) as f32 * pitch_x + left;
            let by = y0 + (slot / self.columns) as f32 * pitch_y;
            if local >= bx - 4.0
                && local <= bx + side + 4.0
                && y >= by - 6.0
                && y <= by + side + 4.0
            {
                return Some(index);
            }
        }
        None
    }

    /// One edge-paging step for a carried tile.
    ///
    /// The band is sticky: entered at `ARRANGE_EDGE`, left only past
    /// `ARRANGE_EDGE + EDGE_RELEASE`, so a pointer resting on the line does not
    /// flap between "page me" and "put me down". The first page turns after
    /// `EDGE_DWELL`, which is what keeps a diagonal drag towards a corner from
    /// flipping the grid on the way there.
    fn edge_page(&mut self) -> Result<()> {
        let now = Instant::now();
        let Some(forward) = self.edge_dir() else {
            if self.edge_band.take().is_some() {
                self.edge_turned = None;
                self.hide_edge_cues()?;
            }
            return Ok(());
        };
        let entered = match self.edge_band {
            Some((side, at)) if side == forward => at,
            _ => {
                self.edge_band = Some((forward, now));
                self.edge_turned = None;
                self.show_edge_cue(forward)?;
                now
            }
        };
        let due = match self.edge_turned {
            Some(turned) => now.saturating_duration_since(turned) >= EDGE_REPEAT,
            None => now.saturating_duration_since(entered) >= EDGE_DWELL,
        };
        if !due {
            return Ok(());
        }
        // Nothing to page to: the tile stays put, and the cue goes away rather
        // than promise a page that is not there.
        if !self.step_page(forward) {
            self.hide_edge_cues()?;
            return Ok(());
        }
        self.edge_turned = Some(now);
        let Some(drag) = self.drag else {
            return Ok(());
        };
        let (w, _) = self.size();
        // The page layer just moved by a screen width; carrying the tile with
        // it is what keeps it under the pointer instead of leaving it behind
        // on the page it came from. The grab point stays where it was: it is
        // what turns the pointer's whole travel into the tile's, so the tile
        // stays in the hand it was picked up with.
        let mut drag = drag;
        drag.root_offset.X += if forward { w } else { -w };
        self.drag = Some(drag);
        self.follow_pointer(&drag)?;
        self.mark_drop(drag.item, self.pointer.0, self.pointer.1)
    }

    /// Which side the pointer is in, if any. Widened once the band is entered:
    /// that widening is the hysteresis described above.
    fn edge_dir(&self) -> Option<bool> {
        let (px, _) = self.pointer;
        let (w, _) = self.size();
        // Generous edge zone (up to 210 logical px or 16% of screen width) so
        // dragging a tile toward the left/right side turns pages effortlessly.
        let edge = self
            .px(ARRANGE_EDGE)
            .min((w * 0.16).max(self.px(140.0)));
        let reach = if self.edge_band.is_some() {
            edge + self.px(EDGE_RELEASE)
        } else {
            edge
        };
        if px <= reach {
            Some(false)
        } else if px >= w - reach {
            Some(true)
        } else {
            None
        }
    }

    /// Puts the chevron on the side the grid will page to, halfway down the
    /// grid so it reads as "one more page this way", not as part of a row.
    fn show_edge_cue(&mut self, forward: bool) -> Result<()> {
        let (w, _) = self.size();
        let side = self.px(EDGE_CUE_SIDE);
        let (_, y0, _) = self.grid_origin();
        let y = (y0 + self.rows as f32 * self.px(TILE_H) / 2.0 - side / 2.0).round();
        let x = if forward {
            (w - side - self.px(10.0)).round()
        } else {
            self.px(10.0).round()
        };
        let (shown, hidden) = if forward { (1, 0) } else { (0, 1) };
        self.edge_cues[hidden].SetIsVisible(false)?;
        self.edge_cues[shown].SetOffset(Vector3::new(x, y, 0.0))?;
        self.edge_cues[shown].SetIsVisible(true)?;
        Ok(())
    }

    fn hide_edge_cues(&mut self) -> Result<()> {
        for cue in &self.edge_cues {
            cue.SetIsVisible(false)?;
        }
        Ok(())
    }

    /// Holding a tile turns the pad into a hand-arrangeable board. Everything
    /// else keeps working; the only change is that a drop no longer has to be
    /// on another icon, and a click no longer launches.
    fn enter_arrange(&mut self, gfx: &Gfx) -> Result<()> {
        if self.arranging {
            return Ok(());
        }
        self.arranging = true;
        self.edge_band = None;
        self.edge_turned = None;
        self.hide_menu();
        self.hovered = None;
        let label = gfx.text_brush_sized(
            strings::text().launchpad_arrange,
            self.scale,
            LABEL,
            false,
            Ink::Light,
        )?;
        self.hint_chip
            .SetSize(Vector2::new(label.width, label.height))?;
        self.hint_chip.SetBrush(&label.brush)?;
        let (w, _) = self.size();
        let y = (self.dots_y() + self.px(26.0)).round();
        self.hint_chip
            .SetOffset(Vector3::new(((w - label.width) / 2.0).round(), y, 0.0))?;
        self.hint_chip.SetIsVisible(true)?;
        self.sync_badges(gfx)?;
        Ok(())
    }

    fn leave_arrange(&mut self) {
        self.arranging = false;
        self.edge_band = None;
        self.edge_turned = None;
        let _ = self.hint_chip.SetIsVisible(false);
        for cue in &self.edge_cues {
            let _ = cue.SetIsVisible(false);
        }
        // No `gfx` here: this also runs from `close`, where the pad is going
        // away and the next open lays the chip out again from `set_query`.
        for tile in &self.tiles {
            if let Some(badge) = &tile.badge {
                let _ = badge.SetIsVisible(false);
            }
        }
    }

    /// Writes the drop into the grid, and into the file. `free` is a tile that
    /// came out of a folder: it lands on the slot nearest the pointer even
    /// when the pointer is past the grid, because it has nowhere else to go.
    fn commit_arrange(&mut self, dragged: GridItem, x: f32, y: f32, free: bool) -> Result<()> {
        self.dodge_slot = None;
        let target = if free {
            self.main_slot_at(x, y)
        } else {
            match self.arrange_slot(x, y) {
                Some(target) => target,
                // A miss: the tile goes back where it came from.
                None => return self.layout_grid(),
            }
        };
        let Some(from) = self.filtered.iter().position(|item| *item == dragged) else {
            return self.layout_grid();
        };
        let mut next = self.filtered.clone();
        next.remove(from);
        // `target` was measured before the tile left the list, so it is already
        // the index the tile should occupy in the shortened one.
        let insert = target.min(next.len());
        next.insert(insert, dragged);
        if next != self.filtered {
            self.filtered = next;
            if let Some(folder_index) = self.open_folder {
                // Inside a folder the only thing to reorder is the member list.
                let apps: Vec<usize> = self
                    .filtered
                    .iter()
                    .filter_map(|item| match item {
                        GridItem::App(index) => Some(*index),
                        GridItem::Folder(_) => None,
                    })
                    .collect();
                if let Some(folder) = self.folders.get_mut(folder_index) {
                    folder.apps = apps;
                }
            } else {
                let order: Vec<OrderSlot> = self
                    .filtered
                    .iter()
                    .filter_map(|item| self.slot_of(*item))
                    .collect();
                self.order = order;
            }
            self.save_folders();
        }
        // Even a drop that changed nothing has to put the tile back where it
        // came from.
        self.layout_grid()
    }

    /// Where the open folder's contents grow from, in page-layer pixels.
    fn folder_center(&self, index: usize) -> Vector3 {
        let offset = self
            .folder_tiles
            .get(index)
            .and_then(|tile| tile.root.Offset().ok())
            .unwrap_or_default();
        let icon = self.px(ICON_LOGICAL);
        Vector3::new(
            offset.X + self.px(TILE_W) / 2.0,
            offset.Y + self.px(6.0) + icon / 2.0,
            0.0,
        )
    }

    /// Starts the zoom that carries the grid into (or out of) a folder.
    fn zoom_from(&mut self, center: Vector3, from: f32) {
        self.zoom_center = center;
        self.zoom.value = from;
        self.zoom.velocity = 0.0;
        self.zoom.target = 1.0;
    }
}

enum Handled {
    No,
    Yes,
    Close,
}

unsafe extern "system" fn pad_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        // The modal loop closes the pad; a stray WM_CLOSE is ignored.
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        // A click is a request to type: take activation rather than being
        // passed over, so the keyboard follows the pointer.
        return LRESULT(MA_ACTIVATE as isize);
    }
    if OPEN.load(Ordering::Relaxed) {
        match msg {
            WM_IME_STARTCOMPOSITION => {
                position_ime_window(hwnd, PAD_CARET.with(Cell::get));
                push_pad_ime_event(hwnd, ImeEvent::Start);
                return LRESULT(0);
            }
            WM_IME_COMPOSITION => {
                let flags = l.0 as u32;
                let mut result = None;
                let mut comp = None;
                // SAFETY: The IME context belongs to this window and is live for
                // the duration of this synchronous `WM_IME_COMPOSITION` message.
                unsafe {
                    let context = ImmGetContext(hwnd);
                    if !context.is_invalid() {
                        if flags & GCS_RESULTSTR.0 != 0 {
                            result = Some(composition_string(context, GCS_RESULTSTR));
                        } else if flags & GCS_COMPSTR.0 != 0 {
                            comp = Some(composition_string(context, GCS_COMPSTR));
                        } else if flags == 0 {
                            comp = Some(String::new());
                        }
                        let _ = ImmReleaseContext(hwnd, context);
                    }
                }
                push_pad_ime_event(hwnd, ImeEvent::Composition { result, comp });
                return LRESULT(0);
            }
            WM_IME_ENDCOMPOSITION => {
                push_pad_ime_event(hwnd, ImeEvent::End);
                return LRESULT(0);
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w.0 as u32 & 0xFFFF) {
                    push_pad_ime_event(hwnd, ImeEvent::Char(ch));
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// One composition string out of the IME: the pinyin still being typed, or
/// the candidate that was just committed.
unsafe fn composition_string(context: HIMC, kind: IME_COMPOSITION_STRING) -> String {
    // SAFETY: `context` is a live IME context. The IME reports the byte length
    // first, then writes at most that many bytes into the buffer.
    unsafe {
        let bytes = ImmGetCompositionStringW(context, kind, None, 0);
        if bytes <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; bytes as usize / 2 + 1];
        let read = ImmGetCompositionStringW(
            context,
            kind,
            Some(buffer.as_mut_ptr().cast()),
            bytes as u32,
        );
        if read <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..read as usize / 2])
    }
}

/// Toggles `WS_EX_NOACTIVATE` on the Launchpad HWND so it can take keyboard
/// focus while open, yet never gets auto-activated by Windows when the user
/// minimizes the last normal app window on the desktop.
unsafe fn set_activatable(hwnd: HWND, activatable: bool) {
    // SAFETY: Our own live window on this UI thread.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let noact = WS_EX_NOACTIVATE.0 as isize;
        let next = if activatable {
            style & !noact
        } else {
            style | noact
        };
        if next != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
    }
}

/// Windows only lets a process take the foreground while it owns the input
/// focus or was started by the user. The dock is a background process, so it
/// joins the foreground thread's input queue for the one call, as menus do.
unsafe fn force_foreground(hwnd: HWND) {
    // SAFETY: Window handles are queried and the input queues are attached for
    // the duration of the call, then detached in every case.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == hwnd {
            return;
        }
        // The keyboard hook that asked for this window runs in our process,
        // which is enough for Windows to let us take the foreground outright.
        // Attaching to another thread's input queue waits for that thread, and
        // a busy application can hold the launcher back for hundreds of ms.
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            let _ = SetFocus(Some(hwnd));
            return;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let this_thread = GetCurrentThreadId();
        let attached = foreground_thread != this_thread
            && AttachThreadInput(this_thread, foreground_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(this_thread, foreground_thread, false);
        }
    }
}

/// Finds the Start Menu `.lnk` shortcut for a Launchpad tile so the user can
/// jump straight to the Start Menu Programs folder and remove bloated entries.
fn find_start_menu_location(name: &str, app_id: &str) -> PathBuf {
    let direct = PathBuf::from(app_id);
    let lower_id = app_id.to_ascii_lowercase();
    if lower_id.contains("start menu") && direct.exists() {
        return direct;
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs");
        if p.is_dir() {
            roots.push(p);
        }
    }
    if let Some(progdata) = std::env::var_os("ProgramData") {
        let p = PathBuf::from(progdata).join(r"Microsoft\Windows\Start Menu\Programs");
        if p.is_dir() {
            roots.push(p);
        }
    }

    let want = name.trim().to_lowercase();
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().cloned().map(|r| (r, 0)).collect();
    let mut fallback_match: Option<PathBuf> = None;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"))
            {
                continue;
            }
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().trim().to_lowercase())
                .unwrap_or_default();
            if stem == want {
                return path;
            }
            if fallback_match.is_none()
                && !want.is_empty()
                && (stem.contains(&want) || want.contains(&stem))
            {
                fallback_match = Some(path);
            }
        }
    }
    if let Some(found) = fallback_match {
        return found;
    }
    roots
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs"))
}

fn folder_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("launchpad.json"),
    )
}

fn load_folders(tiles: &[Tile]) -> Vec<Folder> {
    let Some(path) = folder_path() else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let Ok(file) = serde_json::from_slice::<FolderFile>(&bytes) else {
        return Vec::new();
    };
    let by_id: std::collections::HashMap<&str, usize> = tiles
        .iter()
        .enumerate()
        .map(|(index, tile)| (tile.app.id.as_str(), index))
        .collect();
    // Folders saved before the app list moved to `shell:AppsFolder` store
    // shortcut paths, which no longer identify anything. The shortcut's file
    // name is the label the user dragged into the folder, so it still does.
    let by_name: std::collections::HashMap<String, usize> = tiles
        .iter()
        .enumerate()
        .map(|(index, tile)| (tile.app.name.to_lowercase(), index))
        .collect();
    let find = |id: &str| {
        by_id.get(id).copied().or_else(|| {
            let path = Path::new(id);
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
                .then(|| {
                    path.file_stem()
                        .and_then(|stem| stem.to_str())
                        .map(|stem| stem.trim().to_lowercase())
                })
                .flatten()
                .and_then(|stem| by_name.get(&stem).copied())
        })
    };
    let mut claimed = HashSet::new();
    file.folders
        .into_iter()
        .filter_map(|folder| {
            let apps: Vec<usize> = folder
                .apps
                .iter()
                .filter_map(|id| find(id))
                .filter(|index| claimed.insert(*index))
                .collect();
            (!apps.is_empty()).then_some(Folder {
                name: folder.name,
                apps,
            })
        })
        .collect()
}

/// The arrangement as saved. Kept separate from `load_folders` because that
/// one consumes the file and this is a handful of bytes: one read each at
/// rebuild time costs less than threading a tuple through both callers.
fn load_order() -> Vec<OrderSlot> {
    let Some(path) = folder_path() else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<FolderFile>(&bytes)
        .map(|file| file.order)
        .unwrap_or_default()
}

/// Returns `true` when `launchpad.json` still references any app ID that is no
/// longer present in `tiles` (for example, an uninstalled program), so the
/// caller can persist a pruned file right away.
fn prune_stale_launchpad_file(tiles: &[Tile]) -> bool {
    let Some(path) = folder_path() else {
        return false;
    };
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Ok(file) = serde_json::from_slice::<FolderFile>(&bytes) else {
        return false;
    };
    let live_ids: HashSet<&str> = tiles.iter().map(|t| t.app.id.as_str()).collect();
    let live_names: HashSet<String> = tiles.iter().map(|t| t.app.name.to_lowercase()).collect();
    let is_live = |id: &str| {
        if live_ids.contains(id) {
            return true;
        }
        let p = Path::new(id);
        p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| live_names.contains(&stem.trim().to_lowercase()))
    };
    let stale_in_folders = file
        .folders
        .iter()
        .any(|f| f.apps.iter().any(|id| !is_live(id)));
    let stale_in_order = file.order.iter().any(|slot| match slot {
        OrderSlot::App { id } => !is_live(id),
        OrderSlot::Folder { .. } => false,
    });
    stale_in_folders || stale_in_order
}

fn sprite(gfx: &Gfx, label: &LabelBrush) -> Result<SpriteVisual> {
    let visual = gfx.compositor.CreateSpriteVisual()?;
    visual.SetSize(Vector2::new(label.width, label.height))?;
    visual.SetBrush(&label.brush)?;
    Ok(visual)
}

/// A page-turn chevron: a dark disc with one light glyph, built once and then
/// only shown, moved and hidden.
fn edge_cue(
    gfx: &Gfx,
    c: &Compositor,
    glyph: char,
    scale: f32,
) -> Result<(ContainerVisual, LabelBrush)> {
    let side = (EDGE_CUE_SIDE * scale).round();
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(side, side))?;
    let disc = rounded_in(c, side, side, side / 2.0, rgba(0, 0, 0, 70), None)?;
    root.Children()?.InsertAtTop(&disc)?;
    let mut text = String::new();
    text.push(glyph);
    let label = gfx.text_brush_sized(&text, scale, HERO_CUE, false, Ink::Light)?;
    let mark = sprite(gfx, &label)?;
    mark.SetOffset(Vector3::new(
        ((side - label.width) / 2.0).round(),
        ((side - label.height) / 2.0).round(),
        0.0,
    ))?;
    root.Children()?.InsertAtTop(&mark)?;
    root.SetIsVisible(false)?;
    Ok((root, label))
}

fn rounded(
    gfx: &Gfx,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<ShapeVisual> {
    rounded_in(&gfx.compositor, width, height, radius, fill, stroke)
}

fn rounded_stroked(
    gfx: &Gfx,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
    thickness: f32,
) -> Result<ShapeVisual> {
    let c = &gfx.compositor;
    let geometry = c.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2::new(width, height))?;
    geometry.SetCornerRadius(Vector2::new(radius, radius))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(color) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(color)?)?;
        shape.SetStrokeThickness(thickness)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.Shapes()?.Append(&shape)?;
    visual.SetSize(Vector2::new(width, height))?;
    Ok(visual)
}

fn rounded_in(
    c: &Compositor,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<ShapeVisual> {
    let geometry = c.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2::new(width, height))?;
    geometry.SetCornerRadius(Vector2::new(radius, radius))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(color) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(color)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.Shapes()?.Append(&shape)?;
    visual.SetSize(Vector2::new(width, height))?;
    Ok(visual)
}

fn inside_box([left, top, width, height]: [f32; 4], x: f32, y: f32) -> bool {
    width > 0.0 && height > 0.0 && x >= left && x < left + width && y >= top && y < top + height
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let cut: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

/// The page to stay on after the grid's contents changed.
///
/// The same page, unless the new set is short enough that it no longer exists —
/// hiding the only tile on the last page — in which case the last page that
/// does exist.
fn kept_page(page: usize, items: usize, per_page: usize) -> usize {
    let pages = items.div_ceil(per_page.max(1)).max(1);
    page.min(pages - 1)
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_a_tile_keeps_the_page() {
        // Five pages of thirty-five, one app hidden: still on page four.
        assert_eq!(kept_page(3, 174, 35), 3);
        // The last page held one tile and that was the one hidden: go back to
        // the page that still exists, not to the first one.
        assert_eq!(kept_page(4, 140, 35), 3);
        // Everything hidden.
        assert_eq!(kept_page(2, 0, 35), 0);
    }

    #[test]
    fn ime_normal_chinese_commit() {
        let mut ime = ImeState::default();
        assert_eq!(ime.apply(ImeEvent::Start), ImeAction::None);
        assert!(ime.is_composing());
        assert_eq!(
            ime.apply(ImeEvent::Composition {
                result: None,
                comp: Some("n".into()),
            }),
            ImeAction::ComposingChanged
        );
        assert_eq!(
            ime.apply(ImeEvent::Composition {
                result: None,
                comp: Some("ni'hao".into()),
            }),
            ImeAction::ComposingChanged
        );
        assert_eq!(
            ime.apply(ImeEvent::Composition {
                result: Some("你好".into()),
                comp: None,
            }),
            ImeAction::Commit("你好".into())
        );
        assert_eq!(ime.composing, "");
        assert_eq!(ime.apply(ImeEvent::End), ImeAction::None);
        assert!(!ime.active);
        assert!(!ime.is_composing());
    }

    #[test]
    fn ime_leading_letter_and_result_echo_suppressed() {
        let mut ime = ImeState::default();
        let mut out = String::new();
        let events = [
            ImeEvent::Start,
            ImeEvent::Char('n'),
            ImeEvent::Composition {
                result: None,
                comp: Some("n".into()),
            },
            ImeEvent::Composition {
                result: Some("你好".into()),
                comp: None,
            },
            ImeEvent::Char('你'),
            ImeEvent::Char('好'),
            ImeEvent::End,
        ];
        for ev in events {
            match ime.apply(ev) {
                ImeAction::Commit(s) => out.push_str(&s),
                ImeAction::TypedChar(c) => out.push(c),
                _ => {}
            }
        }
        assert_eq!(out, "你好");
        assert!(!ime.is_composing());
    }

    #[test]
    fn ime_tsf_direct_char_commit_without_resultstr() {
        let mut ime = ImeState::default();
        let mut out = String::new();
        assert_eq!(ime.apply(ImeEvent::Start), ImeAction::None);
        assert_eq!(
            ime.apply(ImeEvent::Composition {
                result: None,
                comp: Some("ni'hao".into()),
            }),
            ImeAction::ComposingChanged
        );
        for ch in ['你', '好'] {
            if let ImeAction::TypedChar(c) = ime.apply(ImeEvent::Char(ch)) {
                out.push(c);
            }
        }
        assert_eq!(out, "你好");
        assert_eq!(ime.composing, "");
        assert_eq!(ime.apply(ImeEvent::End), ImeAction::None);
        assert!(!ime.active);
    }

    #[test]
    fn ime_cancel_via_empty_composition() {
        let mut ime = ImeState::default();
        ime.apply(ImeEvent::Start);
        ime.apply(ImeEvent::Composition {
            result: None,
            comp: Some("ni".into()),
        });
        assert_eq!(
            ime.apply(ImeEvent::Composition {
                result: None,
                comp: Some(String::new()),
            }),
            ImeAction::ComposingChanged
        );
        assert_eq!(ime.composing, "");
        assert_eq!(ime.apply(ImeEvent::End), ImeAction::None);
        assert!(!ime.is_composing());
    }

    #[test]
    fn ime_multi_clause_commit() {
        let mut ime = ImeState::default();
        let mut out = String::new();
        let events = [
            ImeEvent::Start,
            ImeEvent::Composition {
                result: None,
                comp: Some("nihaoshijie".into()),
            },
            ImeEvent::Composition {
                result: Some("你好".into()),
                comp: None,
            },
            ImeEvent::Composition {
                result: None,
                comp: Some("shijie".into()),
            },
            ImeEvent::Composition {
                result: Some("世界".into()),
                comp: None,
            },
            ImeEvent::End,
        ];
        for ev in events {
            match ime.apply(ev) {
                ImeAction::Commit(s) => out.push_str(&s),
                ImeAction::TypedChar(c) => out.push(c),
                _ => {}
            }
        }
        assert_eq!(out, "你好世界");
        assert!(!ime.is_composing());
    }

    #[test]
    fn ime_direct_latin_typing() {
        let mut ime = ImeState::default();
        assert_eq!(ime.apply(ImeEvent::Char('c')), ImeAction::TypedChar('c'));
        assert_eq!(ime.apply(ImeEvent::Char('h')), ImeAction::TypedChar('h'));
        assert!(!ime.is_composing());
    }

    /// Simulates the down->up state machine when clicking empty space inside
    /// an open folder: `WM_LBUTTONDOWN` closes the folder and marks
    /// `press_spent = true`, so `WM_LBUTTONUP` consumes `press_spent` and does
    /// not close the Launchpad itself.
    #[test]
    fn folder_blank_click_closes_only_folder_not_launchpad() {
        let mut open_folder = Some(0usize);
        let mut press_spent = false;

        // WM_LBUTTONDOWN on blank space with open folder
        let down_closes_pad = if open_folder.is_some() {
            press_spent = true;
            open_folder = None;
            false
        } else {
            true
        };
        assert!(!down_closes_pad);
        assert!(open_folder.is_none());
        assert!(press_spent);

        // WM_LBUTTONUP immediately following
        let up_closes_pad = if std::mem::take(&mut press_spent) {
            false
        } else if open_folder.is_some() {
            open_folder = None;
            false
        } else {
            true
        };
        assert!(!up_closes_pad);
        assert!(!press_spent);

        // A second click on blank space (now that folder is closed) closes pad
        let second_down_closes_pad = open_folder.is_none();
        assert!(second_down_closes_pad);
    }
}
