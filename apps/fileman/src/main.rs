// A window is the whole program: built as a console binary, launching it from
// the shell flashed a black terminal over the desktop before the window drew.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The file manager's window: one HWND, one DirectComposition visual, one
//! surface that is redrawn when something changes.
//!
//! The layout, the rows and the painting live in `layout`, `model` and `view`;
//! this file owns the window, the input and the operations those views stand
//! for. Frames are driven by need — a message that changes something sets
//! `dirty`, and a scroll glide asks for another frame until it settles — so
//! nothing runs while the window is idle.

mod archive;
mod com_host;
mod frost;
mod layout;
mod memory;
mod model;
mod quicklook;
mod smart_organize;
mod view;
mod watch;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_canvas::{Canvas, Device, Rect};
use muelle_ui::{
    Action, FileKind, Menu, MenuLayout, Metrics, Modifiers, Row, Scroll, Selection, Theme,
};
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::System::WinRT::{
        Composition::ICompositorDesktopInterop, CreateDispatcherQueueController, DQTAT_COM_NONE,
        DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, POINTL, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_HOSTBACKDROPBRUSH,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMSBT_TRANSIENTWINDOW,
                DwmFlush, DwmSetWindowAttribute,
            },
            Gdi::{
                GetMonitorInfoW, HBRUSH, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
                ScreenToClient,
            },
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DVASPECT_CONTENT,
                FORMATETC, IDataObject, TYMED_HGLOBAL,
            },
            LibraryLoader::GetModuleHandleW,
            Threading::{AttachThreadInput, GetCurrentThreadId},
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, IDropTarget,
                IDropTarget_Impl, OleInitialize, OleUninitialize, RegisterDragDrop,
                ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::{MK_CONTROL, MODIFIERKEYS_FLAGS},
        },
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::Ime::{
                CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR, HIMC,
                IME_COMPOSITION_STRING, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
                ImmSetCompositionWindow,
            },
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_CONTROL, VK_MENU, VK_SHIFT,
            },            Shell::{
                DragQueryFileW, FO_COPY, FO_DELETE, FO_MOVE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
                FOF_NOERRORUI, FOF_SILENT, HDROP, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteW,
            },
            WindowsAndMessaging::{
                CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                FindWindowW, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, GetWindowRect,
                BringWindowToTop, SwitchToThisWindow, GetForegroundWindow,
                GetWindowThreadProcessId, GetCursorPos, SetCursor, LoadCursorW, LoadIconW,
                IDC_ARROW, IDC_HAND, IDC_IBEAM, WM_SETCURSOR,
                HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
                HTTOPLEFT, HTTOPRIGHT, IsIconic, KillTimer, MINMAXINFO, MSG, NCCALCSIZE_PARAMS,
                PM_NOREMOVE,
                PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SC_MAXIMIZE,
                SC_MINIMIZE, SC_RESTORE, SIZE_MINIMIZED, SW_RESTORE,
                SW_SHOW, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
                SetWindowPos, ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE,
                WM_CAPTURECHANGED, WM_CHAR,
                WM_CLOSE, WM_COPY, WM_COPYDATA, WM_CUT, WM_DESTROY, WM_DPICHANGED,
                WM_GETMINMAXINFO, WM_PASTE,
                WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
                WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
                WM_NCCALCSIZE, WM_NCHITTEST, WM_QUIT, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SIZE,
                WM_SYSCOMMAND, WM_SYSKEYDOWN,
                WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX,
                WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME, WaitMessage,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR, Ref, implement, w},
};
use windows_numerics::Vector2;

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc::{Receiver, Sender, channel},
};
use std::thread;

use muelle_shell::{
    file_actions,
    file_actions::Extension,
    icons::IconImage,
    recycle_bin::{self, BinItem},
};

use crate::layout::{CELL, CELLS, CONTENT_X, Layout, ROW, TITLE, View};
use crate::memory::{Memory, Place};
use crate::model::{
    ColumnView, Crumb, Entry, SidebarRow, SortKey, crumbs, format_size, read_folder, sidebar, sort,
};
use crate::view::{
    AskButton as AskButtonScene, AskScene, AskTone, Hover, Inspector, MenuScene, Rename, Scene,
};

/// The size the window opens at, in logical pixels: the design was drawn at
/// this size, so a first run shows exactly what was approved.
const WIDTH: f32 = 1400.0;
const HEIGHT: f32 = 860.0;
/// How close to an edge a press has to be to resize instead of click.
const GRIP: f32 = 6.0;
/// Whether to record slow frames, for diagnosing a window that feels heavy.
static FRAME_PROBE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("WINOVA_FRAME_PROBE").is_some());

/// The watcher's throttle: one refresh per burst of changes.
const WATCH_TIMER: usize = 0x51;
const WATCH_DELAY_MS: u32 = 320;
/// One shot, a moment after the window is up: the foreground is checked again.
/// See [`reclaim_foreground`] for why the first attempt is not enough.
const FOREGROUND_TIMER: usize = 0x52;
/// One shot timer to clear the "已复制 ✓" badge in the Inspector panel.
const COPY_FEEDBACK_TIMER: usize = 0x53;
const COPY_FEEDBACK_MS: u32 = 1600;
/// Longer than the panel's close animation (it settles in about 150 ms) and
/// shorter than the pause before a user wonders why nothing happened.
const FOREGROUND_DELAY_MS: u32 = 300;
/// How far the pointer has to travel before a press on a row turns into a
/// drag out. Explorer uses the same `SM_CXDRAG` value; 4 logical pixels is
/// what it works out to at 100% and keeps a click from starting a drag.
const DRAG_START: f32 = 4.0;
/// How far a tab has to be pulled before letting go means "a window of its
/// own" instead of "this tab". Larger than [`DRAG_START`]: the tab strip is a
/// column of buttons, and a click that shakes by a few pixels is still a click.
const TAB_DETACH: f32 = 24.0;
/// `WM_MOUSELEAVE`: the message `TrackMouseEvent` posts when the pointer goes
/// out of the window. The bindings only name the non-client variant.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// The thumbnail worker posts this when results are on the channel; the UI
/// thread then drains it. Only the wake-up crosses the thread boundary.
const WM_APP_THUMB: u32 = 0x8001;
/// Menu commands that carry a path or an index rather than a fixed meaning.
const SEND_TO_BASE: u32 = 20;
const SEND_TO_MAX: u32 = SEND_TO_BASE + 7;
const EXTENSION_BASE: u32 = 200;
/// "Run as administrator", the one row whose id sits between the fixed verbs
/// and the send-to range.
const RUN_AS_ADMIN: u32 = 18;
/// Finder-parity context menu verbs (copy path, pin/unpin sidebar, hidden files).
const COPY_PATH_ID: u32 = 30;
const PIN_SIDEBAR_ID: u32 = 31;
const SIDEBAR_OPEN_TAB_ID: u32 = 32;
const SIDEBAR_MOVE_UP_ID: u32 = 33;
const SIDEBAR_MOVE_DOWN_ID: u32 = 34;
const SIDEBAR_UNPIN_ID: u32 = 35;
const TOGGLE_HIDDEN_ID: u32 = 36;
const UNDO_ID: u32 = 37;
const CREATE_SHORTCUT_ID: u32 = 38;
/// 「发送到手机」右键项（需开启手机轻互通且选中单个真实文件）。
const SHARE_PHONE_ID: u32 = 39;
/// 「智能整理与重命名」右键项（空白处与多选菜单均可用）。
const ORGANIZE_ID: u32 = 40;
const ZIP_COMPRESS_ID: u32 = 41;
const ZIP_EXTRACT_HERE_ID: u32 = 42;
const ZIP_EXTRACT_FOLDER_ID: u32 = 43;
/// 后台按需子进程（winova-ai / winova-drop HTTP）结果到达唤醒消息。
const WM_APP_SIDEWORK: u32 = 0x8004;
/// Maximum number of undoable filesystem actions kept per window.
const UNDO_LIMIT: usize = 50;
/// The row that holds every third-party verb, one hover away.
const EXTENSIONS_LABEL: &str = "扩展";
/// The extensions worker posts this once it has read a file's third-party
/// verbs, so the menu can grow its last group without ever waiting on the
/// shell while it opens.
const WM_APP_EXTENSIONS: u32 = 0x8002;
/// The search worker posts this when the index has answered. Searching "this
/// folder and everything under it" is a disk-wide question, so the answer is
/// never collected in the middle of a keystroke.
const WM_APP_SEARCH: u32 = 0x8003;

// ---------------------------------------------------------------------------
// Frosted frame
// ---------------------------------------------------------------------------

/// Turns the window's background into frosted glass.
///
/// The acrylic accent policy is what this window used to ask for, and on
/// Windows 11 it answers "yes" while drawing nothing: the frame came back a
/// flat wash with the wallpaper nowhere in it. DWM's own backdrop attribute is
/// the supported route, and the dock's glass and the control centre already
/// ride on the same mechanism.
///
/// Returns false when the system has no backdrop, and the caller then paints
/// the frame opaque instead of leaving a hole in it.
fn apply_glass(hwnd: HWND) -> bool {
    // DWM's system backdrop (`DWMWA_SYSTEMBACKDROP_TYPE`) never reaches a
    // window whose content is a composition target: the acrylic is painted on
    // the window's own background, which the visual tree covers, and the
    // transparent pixels showed the frame colour instead of the wallpaper. The
    // host backdrop brush is the route that works with DirectComposition — the
    // dock, the menu bar and the control centre all use it — and it has to be
    // switched on before the target exists or DWM answers with black.
    let enable = BOOL::from(true);
    // SAFETY: an attribute of our own window; the value outlives the call.
    let brushed = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enable).cast(),
            std::mem::size_of_val(&enable) as u32,
        )
    }
    .is_ok();
    // The brush is only filled once the window also declares a system
    // backdrop: without one DWM answers with a black brush, and a black sprite
    // behind the frame is worse than no glass at all. Transient window
    // (acrylic) is the material that samples the desktop rather than a window's
    // own colours, which is what the path bar sits over.
    let backdrop = DWMSBT_TRANSIENTWINDOW.0;
    // SAFETY: same window, value outlives the call.
    let material = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            std::mem::size_of_val(&backdrop) as u32,
        )
    }
    .is_ok();
    brushed && material
}

/// The window's rounded corners, which match the card's 12 px radius closely
/// enough that the two never disagree at the edge.
fn round_corners(hwnd: HWND) {
    let corner = DWMWCP_ROUND;
    // SAFETY: the window is live and the value is the size DWM documents.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The strings a frame needs, rebuilt only when something changes them.
#[derive(Default)]
struct Texts {
    left: String,
    right: String,
    notice_title: String,
    notice_detail: String,
}

/// A tab being dragged off the strip. `out` turns true once the pointer has
/// carried it far enough that letting go must mean "a window of its own",
/// rather than the click it started as.
struct TabDrag {
    index: usize,
    start: (f32, f32),
    out: bool,
}

/// One tab's state: where it is, how it is sorted, what is picked, and how far
/// it is scrolled. The window keeps the active tab's copies live (so every
/// other method reads the same fields it always did) and swaps them in and out
/// when the tab changes.
struct Tab {
    title: String,
    history: Vec<PathBuf>,
    position: usize,
    scroll: Scroll,
    selection: Selection,
    sort: SortKey,
    ascending: bool,
    view: View,
    query: String,
}

impl Tab {
    fn new(directory: &Path, title: String) -> Self {
        Self {
            title,
            history: vec![directory.to_path_buf()],
            position: 0,
            scroll: Scroll::new(),
            selection: Selection::new(),
            sort: SortKey::Name,
            ascending: true,
            view: View::Column,
            query: String::new(),
        }
    }
}

/// The inspector's contents, gathered once per change for the same reason.
struct Inspect {
    path: PathBuf,
    name: String,
    detail: String,
    date: String,
    type_text: String,
    size: String,
    place: String,
    kind: Option<FileKind>,
}

/// A context menu that is open: its rows, the size they need, and the corner of
/// the panel. The layout is measured once, when the menu opens, because both
/// the paint and the hit test read it.
struct MenuState {
    menu: Menu,
    /// The measurements the layout was built with. A menu taller than the
    /// window is squeezed, and the paint has to use the same numbers.
    metrics: Metrics,
    layout: MenuLayout,
    at: (f32, f32),
    hovered: Option<usize>,
    /// The panel hanging off the row under the pointer, if one is open.
    submenu: Option<SubmenuPanel>,
}

/// A menu out to the side of the menu it belongs to.
///
/// Third-party verbs live here rather than in the main panel: their number is
/// unknown when the menu opens, so a main panel that waits for them changes
/// height under the pointer — and a click aimed a second earlier lands on the
/// wrong row. A submenu can grow without moving anything the pointer is on.
struct SubmenuPanel {
    /// The parent row this panel belongs to.
    row: usize,
    menu: Menu,
    layout: MenuLayout,
    at: (f32, f32),
    hovered: Option<usize>,
}

impl SubmenuPanel {
    fn rect(&self) -> Rect {
        Rect::new(self.at.0, self.at.1, self.layout.width, self.layout.height)
    }

    /// The row under `point`, in panel coordinates.
    fn row_at(&self, point: (f32, f32)) -> Option<usize> {
        let (x, y) = (point.0 - self.at.0, point.1 - self.at.1);
        if x < 0.0 || x > self.layout.width || y < 0.0 || y > self.layout.height {
            return None;
        }
        self.layout
            .rows
            .iter()
            .position(|row| (row.y..row.y + row.height).contains(&y))
    }
}

impl MenuState {
    fn rect(&self) -> Rect {
        Rect::new(self.at.0, self.at.1, self.layout.width, self.layout.height)
    }

    /// The row under `point`, in panel coordinates.
    fn row_at(&self, point: (f32, f32)) -> Option<usize> {
        let (x, y) = (point.0 - self.at.0, point.1 - self.at.1);
        if x < 0.0 || x > self.layout.width || y < 0.0 || y > self.layout.height {
            return None;
        }
        self.layout
            .rows
            .iter()
            .position(|row| (row.y..row.y + row.height).contains(&y))
    }

    /// Whether the pointer is on the open child panel.
    fn in_submenu(&self, point: (f32, f32)) -> bool {
        self.submenu
            .as_ref()
            .is_some_and(|panel| panel.rect().contains(point))
    }
}

/// What a press on an open menu means. Resolved before anything is mutated, so
/// the click does not have to hold the menu borrowed while it runs an action.
enum MenuPress {
    /// No menu was open; the press belongs to the list behind it.
    Closed,
    /// A row was chosen.
    Action(u32),
    /// A submenu row was pressed: open its panel.
    Submenu(usize),
    /// Inside a panel, on nothing that acts.
    Nothing,
    /// Outside every panel: the menu closes.
    Outside,
}

/// Set while files are dragging over this window: which folder they would land
/// in, and whether that would be a copy or a move.
///
/// Explorer says this with a "移动到 …" tooltip; without it the gesture is a
/// guess, because the same drag moves or copies depending on volume and on
/// which modifier happens to be down.
struct DropHint {
    folder: PathBuf,
    /// The folder's own name, which is what the chip shows.
    name: String,
    copy: bool,
    /// Where the pointer was, in window coordinates.
    at: (f32, f32),
}

/// A question the window is waiting on before it acts.
///
/// The delete and the overwrite prompts are the same dialog with different
/// words: one panel, a title, one line of body, and a row of answers. Keeping
/// them one type is what stops the second prompt from growing its own hit
/// testing, its own Escape handling and its own idea of the default button.
struct Ask {
    title: &'static str,
    body: String,
    /// Left to right. The last one is the default: Enter presses it.
    buttons: Vec<AskButton>,
}

struct AskButton {
    label: &'static str,
    answer: Answer,
    tone: AskTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Nothing happens.
    Cancel,
    /// Recycle the selection — or, inside the bin, purge it.
    Delete,
    /// Copy or move, replacing whatever already has the name.
    Replace,
    /// Copy or move, leaving the items whose names are taken alone.
    Skip,
    /// Copy or move, giving the items whose names are taken a fresh name:
    /// "报告.docx" lands beside the old one as "报告 (2).docx".
    KeepBoth,
}

/// What happens to the items whose names are already taken in the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClashPolicy {
    Replace,
    Skip,
    KeepBoth,
}

/// A transfer the dialog is standing in front of.
///
/// Held apart from the clipboard because the clipboard can change while the
/// dialog is up (Ctrl+C on another window) and the question was about these
/// files, not about whatever is copied by the time it is answered.
struct Pending {
    paths: Vec<PathBuf>,
    cut: bool,
    folder: PathBuf,
}

/// A rename or path-bar edit in progress.
struct Renaming {
    index: usize,
    text: String,
    /// Original filename captured when rename started so `Ctrl+Z` inside the
    /// rename box restores it cleanly instead of triggering file Undo.
    original: String,
    /// True when editing a folder item name (so `Ctrl+Z` stem restore matches
    /// the folder rule of `split_stem_ext`).
    is_dir: bool,
    /// Extension hidden from the rename box (`.lnk` for shortcuts), reattached
    /// on commit unless the user typed it explicitly.
    hidden_ext: Option<String>,
    /// Caret position, counted in characters from the start.
    caret: usize,
    /// A run selected in characters, `(start, end)` with `end >= start`.
    ///
    /// A caret alone cannot express "replace all of this", and replacing all of
    /// it is what a path field or rename stem selection is for.
    selection: Option<(usize, usize)>,
    /// Fixed selection anchor used while dragging or extending with Shift.
    anchor: Option<usize>,
    /// What the IME is composing; committed on `GCS_RESULTSTR`.
    composition: String,
    /// True from `WM_IME_STARTCOMPOSITION` to `WM_IME_ENDCOMPOSITION`, during
    /// which printable `WM_CHAR`s are the composition's echo and must not be
    /// inserted (otherwise the pinyin letters land in the name).
    composing: bool,
}

/// One reversible filesystem operation performed inside this Fileman window.
#[derive(Clone, Debug)]
enum UndoOp {
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Move {
        /// `(original_src, actual_dst)` pairs.
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    Copy {
        created: Vec<PathBuf>,
    },
    Create {
        path: PathBuf,
        is_dir: bool,
    },
    Delete {
        items: Vec<BinItem>,
    },
    /// 批量重命名/归类：`moved` 为实际执行成功的 `(old_path, new_path)` 对，
    /// `created_dirs` 为本批次新建的空子目录候选（撤回时逆序还原后仅删除空目录）。
    BatchRename {
        moved: Vec<(PathBuf, PathBuf)>,
        created_dirs: Vec<PathBuf>,
    },
}

/// 一次后台侧边任务完成事件（发送到手机 / 智能整理分析）。
enum SideJobEvent {
    Organize {
        dir: PathBuf,
        result: std::result::Result<Vec<smart_organize::OrganizeRow>, String>,
    },
    SharePhone {
        result: std::result::Result<String, String>,
    },
    Archive {
        message: String,
    },
}

/// 「改前 → 改后」对比确认浮层的界面状态。
struct OrganizePreview {
    items: Vec<smart_organize::OrganizeRow>,
    scroll: usize,
}

impl UndoOp {
    fn menu_label(&self) -> String {
        match self {
            Self::Rename { to, .. } => {
                format!("撤回上一步：重命名 “{}”", short_undo_label(to))
            }
            Self::Move { pairs } => {
                if pairs.len() == 1 {
                    format!("撤回上一步：移动 “{}”", short_undo_label(&pairs[0].1))
                } else {
                    format!("撤回上一步：移动 {} 个项目", pairs.len())
                }
            }
            Self::Copy { created } => {
                if created.len() == 1 {
                    format!("撤回上一步：复制 “{}”", short_undo_label(&created[0]))
                } else {
                    format!("撤回上一步：复制 {} 个项目", created.len())
                }
            }
            Self::Create { path, is_dir } => {
                let kind = if *is_dir { "文件夹" } else { "文件" };
                format!("撤回上一步：新建{kind} “{}”", short_undo_label(path))
            }
            Self::Delete { items } => {
                if items.len() == 1 {
                    format!(
                        "撤回上一步：删除 “{}”",
                        short_undo_label(Path::new(&items[0].origin))
                    )
                } else {
                    format!("撤回上一步：删除 {} 个项目", items.len())
                }
            }
            Self::BatchRename { moved, .. } => {
                if moved.len() == 1 {
                    format!("撤回上一步：重命名 “{}”", short_undo_label(&moved[0].1))
                } else {
                    format!("撤回上一步：智能整理 {} 个项目", moved.len())
                }
            }
        }
    }
}

fn short_undo_label(path: &Path) -> String {
    let label = file_label(path);
    const MAX_CHARS: usize = 18;
    if label.chars().count() <= MAX_CHARS {
        label
    } else {
        let mut out: String = label.chars().take(MAX_CHARS - 1).collect();
        out.push('…');
        out
    }
}

/// Computes `(caret, selection, anchor)` for starting a rename on `name`.
/// Files select the stem before the last extension; folders and dotfiles select
/// the whole name.
fn initial_rename_selection(name: &str, is_dir: bool) -> (usize, Option<(usize, usize)>, Option<usize>) {
    let (stem, _) = muelle_files_view::split_stem_ext(name, is_dir);
    let len = stem.chars().count();
    let sel = (len > 0).then_some((0, len));
    (len, sel, Some(0))
}

/// Computes the word range `(start, end)` around character index `at` for
/// double-click selection inside a rename box.
fn word_range_at(text: &str, at: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let is_sep = |ch: char| ch.is_whitespace() || matches!(ch, '.' | '_' | '-' | '/' | '\\');
    let idx = at.min(chars.len() - 1);
    if is_sep(chars[idx]) {
        return Some((idx, idx + 1));
    }
    let mut start = idx;
    while start > 0 && !is_sep(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && !is_sep(chars[end]) {
        end += 1;
    }
    Some((start, end))
}

struct App {
    hwnd: HWND,
    device: Device,
    canvas: Canvas,
    theme: Theme,
    visual: Option<SpriteVisual>,
    /// The blurred backdrop under the frame. Kept so it can be resized with
    /// the window.
    ///
    /// It used to be sized once and forgotten, at a moment when the client was
    /// still the pre-`WM_NCCALCSIZE` rectangle — sixteen pixels narrower than
    /// the surface it sits under. Everything else (`visual`, `root`, the canvas)
    /// is resized by `sync_size`, so the wash reached the window's right edge
    /// while the frost stopped sixteen pixels short: the last strip of the title
    /// bar was the wash over the bare wallpaper, which is a hard-edged seam
    /// down the top-right corner.
    frost: Option<SpriteVisual>,
    /// The window's visual tree: the frost underneath, the frame on top.
    root: Option<ContainerVisual>,
    /// Logical size and the surface scale that maps it to pixels.
    width: f32,
    height: f32,
    scale: f32,
    /// True when the compositor accepted the accent policy.
    glass: bool,

    /// Every open tab, and the one whose state is live in the fields below.
    tabs: Vec<Tab>,
    active: usize,

    home: PathBuf,
    directory: PathBuf,
    entries: Vec<Entry>,
    sidebar: Vec<SidebarRow>,
    /// User-pinned favorite folders persisted in `fileman-pins.json`.
    sidebar_pins: Vec<PathBuf>,
    /// Pinned sidebar folder targeted by a right-click context menu.
    sidebar_menu_pin: Option<PathBuf>,
    /// Timestamp of the last "copy path" click/shortcut for Inspector feedback.
    path_copied_at: Option<Instant>,
    /// Whether hidden files (`FILE_ATTRIBUTE_HIDDEN`) are shown in normal folders.
    show_hidden: bool,
    inbox_filter: model::InboxFilter,
    crumbs: Vec<Crumb>,
    history: Vec<PathBuf>,
    position: usize,

    scroll: Scroll,
    selection: Selection,
    /// The parent levels the column view is drawing right now: the tail of the
    /// live folder's ancestor chain that still fits, oldest first. Derived from
    /// `directory` instead of accumulated, so it can never describe a folder
    /// that is not above the one on screen.
    columns: Vec<ColumnView>,
    /// What the last derivation was for: folder and width. Either changing
    /// means different levels (or a different number of them) must be read.
    levels_for: Option<(PathBuf, f32)>,
    /// How each folder was left: view, sort, scroll.
    places: Memory,
    /// The live folder's change watcher, replaced on every navigation.
    watcher: Option<watch::Watch>,
    /// The recycle bin's change subscription, live instead of `watcher` while
    /// the bin is on screen.
    bin_watch: Option<recycle_bin::BinWatch>,
    /// The bin's records, in the same order as `all`.
    bin: Vec<BinItem>,
    view: View,
    sort: SortKey,
    ascending: bool,
    inspector: bool,

    menu: Option<MenuState>,
    ask: Option<Ask>,
    hover: Hover,
    pointer: (f32, f32),
    /// Set the first time this window is activated. A window that has held the
    /// keyboard and then lost it lost it to something the user picked; one that
    /// never held it was never really opened, and gets one more attempt.
    activated: bool,
    renaming: Option<Renaming>,
    /// Anchor character index while dragging a text selection inside `renaming`.
    rename_drag: Option<usize>,
    /// Stack of reversible filesystem operations in this window (oldest first).
    undo_stack: Vec<UndoOp>,
    /// 智能整理与重命名预览浮层；打开期间独占键盘与鼠标，背后列表不响应。
    organize_preview: Option<OrganizePreview>,
    organize_busy: bool,
    sidejob_tx: Sender<SideJobEvent>,
    sidejob_rx: Receiver<SideJobEvent>,
    /// The path bar, while it is being typed into. It borrows `Renaming`'s
    /// shape — text, caret, IME composition — because it is the same editor
    /// with a different subject: the one field says which row is being renamed,
    /// and here there is no row.
    path_edit: Option<Renaming>,
    /// Anchor character index while dragging a text selection inside `path_edit`.
    path_drag: Option<usize>,
    /// Set while a dialog is asking whether to replace what is already there.
    pending: Option<Pending>,
    /// Lowercased paths currently marked "Cut" on the system clipboard.
    cut_paths: HashSet<String>,
    /// The folder-scoped search: what to ask the index, and what came back.
    search_requests: Sender<(u64, String, PathBuf)>,
    search_results: Receiver<(u64, String, Vec<Entry>)>,
    /// The newest query's number. An answer for an older one is dropped: the
    /// box may have moved on two keystrokes ago.
    search_seq: u64,
    /// Set while files are dragging over the window.
    drop_hint: Option<DropHint>,
    /// Real thumbnails, keyed by path; produced off the UI thread.
    thumbs: HashMap<PathBuf, IconImage>,
    /// Paths a worker is already extracting, so a folder never asks twice.
    thumb_pending: HashSet<PathBuf>,
    /// Monotonic folder generation shared with the thumbnail worker so stale
    /// requests from previously visited directories are skipped immediately.
    thumb_gen: Arc<AtomicU64>,
    thumb_requests: Sender<(u64, PathBuf, bool)>,
    thumb_results: Receiver<(PathBuf, Option<IconImage>)>,
    /// Third-party verbs per file, read on a worker: the shell spends 60–900 ms
    /// initialising every handler, which is why the menu never waits for them.
    extensions: HashMap<PathBuf, Vec<Extension>>,
    /// Paths a worker is already reading, so looming over the extensions row
    /// does not queue the same shell call twice.
    extension_pending: HashSet<PathBuf>,
    /// The rows the open menu was built from, so a late result can be folded in.
    menu_extensions: Vec<Extension>,
    /// A fold that arrived while the pointer was inside the child panel. It is
    /// applied once the pointer leaves, so the panel never grows under it.
    menu_fold_waiting: bool,
    /// What is behind the open menu and its child panel, blurred, plus the
    /// panel's shadow: taken once per opening, because the picture costs a
    /// whole window render. Interior mutability because the frame that takes
    /// it only holds `&self`.
    menu_picture: RefCell<Option<PanelPicture>>,
    submenu_picture: RefCell<Option<PanelPicture>>,
    content_rev: u64,
    extension_requests: Sender<PathBuf>,
    extension_results: Receiver<(PathBuf, Vec<Extension>)>,

    /// What was read from disk, before the search box narrows it.
    all: Vec<Entry>,
    /// The search box's contents; empty means "not searching".
    query: String,
    /// True while the box has the keyboard.
    searching: bool,
    /// A press on a row, held: if the pointer then moves, it is a drag out.
    drag: Option<(Vec<PathBuf>, (f32, f32))>,
    /// A drag whose start must run **outside** the message borrow: the OLE
    /// loop pumps messages through this window, and a `&mut App` held across
    /// that would alias the fresh one each pumped message takes.
    drag_request: Option<Vec<PathBuf>>,
    /// The rubber band under a press that landed on empty space: where the
    /// press was and where the pointer is now, in window space. `Some` means
    /// the pointer owns the selection for the length of the gesture.
    band: Option<((f32, f32), (f32, f32))>,
    /// What was selected when the band started. Kept so a Ctrl-drag adds to the
    /// selection instead of replacing it.
    band_base: Vec<usize>,
    /// A tab held and pulled away from the strip. Released out there it becomes
    /// a window of its own; released back inside it is just a click.
    tab_drag: Option<TabDrag>,

    /// The tab labels, cloned once per change for the frame to borrow.
    tab_titles: Vec<String>,
    /// Where the breadcrumb pills ended up last frame, for hit testing.
    crumb_spans: RefCell<Vec<(usize, Rect)>>,
    texts: Texts,
    inspect: Option<Inspect>,
    failure: Option<String>,
    dirty: bool,
}

impl App {
    fn new(hwnd: HWND, device: Device, directory: PathBuf) -> Result<Self> {
        let scale = scale_of(hwnd);
        let (width, height) = client_size(hwnd, scale);
        let mut canvas = device.canvas((width * scale) as u32, (height * scale) as u32)?;
        canvas.set_scale(scale);
        let home = home_directory();
        // The shell's thumbnail extraction can touch the disk or a network
        // share, so it never runs on this thread: workers ask the shell and
        // post the wake-up; the UI thread only drains a channel.
        let (thumb_requests, worker_requests) = channel::<(u64, PathBuf, bool)>();
        let (worker_results, thumb_results) = channel();
        let thumb_gen = Arc::new(AtomicU64::new(1));
        let worker_gen = Arc::clone(&thumb_gen);
        let wake = hwnd.0 as usize;
        thread::spawn(move || {
            // Shell icon extraction uses COM (IShellItemImageFactory); give
            // this worker its own STA and tear it down with the channel.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            while let Ok((req_gen, path, icon_only)) = worker_requests.recv() {
                if req_gen != worker_gen.load(Ordering::Acquire) {
                    continue;
                }
                let image = if icon_only {
                    muelle_shell::icons::load_icon(&path.to_string_lossy(), 128).ok()
                } else {
                    muelle_shell::icons::load_thumbnail(&path.to_string_lossy(), 192).ok()
                };
                let _ = worker_results.send((path, image));
                // SAFETY: `wake` is the window's handle, captured as a number
                // because a thread cannot borrow it.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(wake as *mut core::ffi::c_void)),
                        WM_APP_THUMB,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
        });
        // Same shape as the thumbnail worker, and for the same reason: reading
        // the shell's verbs blocks, and a menu must not.
        let (extension_requests, extension_worker) = channel::<PathBuf>();
        let (extension_sender, extension_results) = channel();
        thread::spawn(move || {
            while let Ok(path) = extension_worker.recv() {
                let rows = muelle_shell::file_actions::extensions(&path).unwrap_or_default();
                let _ = extension_sender.send((path, rows));
                // SAFETY: `wake` is the window's handle, captured as a number.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(wake as *mut core::ffi::c_void)),
                        WM_APP_EXTENSIONS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
        // The index is a pipe and a scan: asking it on the UI thread would put
        // a disk-wide query in the middle of somebody's typing. Same shape as
        // the other two workers.
        let (search_requests, search_worker) = channel::<(u64, String, PathBuf)>();
        let (search_sender, search_results) = channel();
        let (sidejob_tx, sidejob_rx) = channel::<SideJobEvent>();
        thread::spawn(move || {
            while let Ok((seq, query, folder)) = search_worker.recv() {
                let rows = search_under(&query, &folder);
                let _ = search_sender.send((seq, query, rows));
                // SAFETY: `wake` is the window's handle, captured as a number.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(wake as *mut core::ffi::c_void)),
                        WM_APP_SEARCH,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
        let mut app = Self {            hwnd,
            device,
            canvas,
            theme: Theme::window_for(
                match std::env::var("WINOVA_FILEMAN_DARK").as_deref() {
                    Ok("1") => muelle_ui::Appearance::Dark,
                    Ok("0") => muelle_ui::Appearance::Light,
                    _ if muelle_shell::darkmode::is_dark() => muelle_ui::Appearance::Dark,
                    _ => muelle_ui::Appearance::Light,
                },
                muelle_canvas::Color::from_rgba8(0x2F, 0x6F, 0xE0, 255),
            ),
            visual: None,
            frost: None,
            root: None,
            width,
            height,
            scale,
            glass: false,
            tabs: vec![Tab::new(
                &directory,
                directory
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "文件".to_string()),
            )],
            active: 0,
            home: home.clone(),
            directory: directory.clone(),
            entries: Vec::new(),
            sidebar: Vec::new(),
            sidebar_pins: model::load_sidebar_pins(),
            sidebar_menu_pin: None,
            path_copied_at: None,
            show_hidden: false,
            inbox_filter: model::InboxFilter::default(),
            crumbs: Vec::new(),
            history: vec![directory],
            position: 0,
            scroll: Scroll::new(),
            selection: Selection::new(),
            band: None,
            band_base: Vec::new(),
            tab_drag: None,
            columns: Vec::new(),
            levels_for: None,
            places: Memory::load(),
            watcher: None,
            bin_watch: None,
            bin: Vec::new(),
            view: View::Column,
            sort: SortKey::Name,
            ascending: true,
            inspector: false,
            menu: None,
            ask: None,
            hover: Hover::None,
            pointer: (0.0, 0.0),
            activated: false,
            renaming: None,
            rename_drag: None,
            undo_stack: Vec::new(),
            organize_preview: None,
            organize_busy: false,
            sidejob_tx,
            sidejob_rx,
            path_edit: None,
            path_drag: None,
            cut_paths: HashSet::new(),
            pending: None,
            search_requests,
            search_results,
            search_seq: 0,
            drop_hint: None,
            thumbs: HashMap::new(),
            thumb_pending: HashSet::new(),
            thumb_gen,
            thumb_requests,
            thumb_results,
            extensions: HashMap::new(),
            extension_pending: HashSet::new(),
            menu_extensions: Vec::new(),
            menu_fold_waiting: false,
            menu_picture: RefCell::new(None),
            submenu_picture: RefCell::new(None),
            content_rev: 0,
            extension_requests,
            extension_results,
            tab_titles: Vec::new(),
            all: Vec::new(),
            query: String::new(),
            searching: false,
            drag: None,
            drag_request: None,
            crumb_spans: RefCell::new(Vec::new()),
            texts: Texts::default(),
            inspect: None,
            failure: None,
            dirty: true,
        };
        app.load();
        app.prepare();
        // Listen for clipboard updates so files cut in Fileman, Desktop, or
        // any other shell dim immediately and restore when copied/pasted.
        // SAFETY: `hwnd` is our own live window.
        unsafe {
            let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(hwnd);
        }
        app.sync_cut_paths();
        // A way to start in a state that normally needs a click, so the grid,
        // the inspector and the menus can be inspected without driving the
        // pointer. `WINOVA_FILEMAN_STATE=grid,inspector,menu,rename`.
        if let Some(state) = std::env::var_os("WINOVA_FILEMAN_STATE") {
            let state = state.to_string_lossy().to_lowercase();
            if state.contains("grid") {
                app.view = View::Grid;
            }
            if state.contains("inspector") {
                app.inspector = true;
            }
            if state.contains("menu") {
                let button = app.layout().more_button();
                app.open_menu((button.x, button.bottom() + 6.0));
            }
            if state.contains("hoverdots") {
                app.hover = Hover::Caption(0);
            }
            app.sync_scroll();
            app.prepare();
            if state.contains("rename") {
                app.begin_rename();
            }
            if state.contains("select") && !app.entries.is_empty() {
                app.selection.single(0);
                app.prepare();
            }
            if state.contains("confirm") {
                app.ask_delete();
            }
            if state.contains("ctx") {
                app.open_menu((520.0, 210.0));
            }
            if state.contains("sub")
                && let Some(row) = app
                    .menu
                    .as_ref()
                    .and_then(|state| {
                        state
                            .menu
                            .rows
                            .iter()
                            .position(|row| matches!(row, Row::Submenu(_)))
                    })
            {
                app.request_extensions();
                app.open_submenu(row);
            }
            if state.contains("tabs") {
                app.new_tab();
                app.up();
                app.new_tab();
                app.up();
            }
            if state.contains("search") {
                app.query = "co".into();
                app.searching = true;
                app.refilter();
            }
            // `query=<text>`: the search box filled without typing, so the
            // scope of a search can be read off a log instead of driven by a
            // keyboard this process is not allowed to fake.
            if let Some(at) = state.find("query=") {
                let rest = &state[at + "query=".len()..];
                let text = rest.split(',').next().unwrap_or("").to_string();
                app.query = text;
                app.searching = true;
                app.refilter();
            }
            // The drag chip only exists while a real OLE drag is over the
            // window, which cannot be driven without a mouse. This shows what
            // it looks like in both of its meanings.
            if state.contains("drophint") {
                let copy = state.contains("copy");
                let name = app
                    .entries
                    .iter()
                    .find(|entry| entry.folder)
                    .map_or_else(|| "文件夹".to_owned(), |entry| entry.name.clone());
                app.drop_hint = Some(DropHint {
                    folder: app.directory.clone(),
                    name,
                    copy,
                    at: (520.0, 300.0),
                });
            }
            if state.contains("confirm") {
                app.ask_delete();
            }
        }
        Ok(app)
    }

    fn layout(&self) -> Layout {
        // The bin and Recents have no folder hierarchy to stack — one flat
        // list of records — so they are drawn as a list even in column view.
        // Inbox is a flat aggregate too, but supports both List and Grid.
        let view = if self.is_bin()
            || self.is_recents()
            || (self.is_inbox() && self.view == View::Column)
        {
            View::List
        } else {
            self.view
        };
        let (visible, _) = if view == View::Column {
            self.layout_columns(self.columns.len() + 1)
        } else {
            (1, 0.0)
        };
        Layout {
            width: self.width,
            height: self.height,
            inspector: self.inspector,
            view,
            tabs: self.tabs.len(),
            columns: visible,
            inbox: self.is_inbox(),
            inbox_filter: self.inbox_filter.index(),
        }
    }

    /// How many columns fit for `levels` levels in the current window.
    fn layout_columns(&self, levels: usize) -> (usize, f32) {
        let width = if self.inspector {
            (self.width - crate::layout::CONTENT_X - crate::layout::INSPECTOR).max(0.0)
        } else {
            (self.width - crate::layout::CONTENT_X).max(0.0)
        };
        let fits = ((width - crate::layout::COLUMN_MIN) / crate::layout::COLUMN_W)
            .floor()
            .max(0.0) as usize
            + 1;
        (levels.clamp(1, fits.max(1)), 0.0)
    }

    // -----------------------------------------------------------------------
    // Loading
    // -----------------------------------------------------------------------

    /// Copies the live fields back into the active tab before another one is
    /// loaded, so switching away keeps its place, its sort and its selection.
    fn stash(&mut self) {
        let Tab {
            history,
            position,
            scroll,
            selection,
            sort,
            ascending,
            view,
            query,
            ..
        } = &mut self.tabs[self.active];
        *history = self.history.clone();
        *position = self.position;
        *scroll = self.scroll;
        *selection = self.selection.clone();
        *sort = self.sort;
        *ascending = self.ascending;
        *view = self.view;
        *query = self.query.clone();
    }

    /// Makes the active tab's state live and re-reads its folder.
    fn restore(&mut self) {
        let tab = &self.tabs[self.active];
        self.history = tab.history.clone();
        self.position = tab.position;
        self.scroll = tab.scroll;
        self.selection = tab.selection.clone();
        self.sort = tab.sort;
        self.ascending = tab.ascending;
        self.view = tab.view;
        self.query = tab.query.clone();
        self.searching = false;
        self.renaming = None;
        self.menu = None;
        self.pending = None;
        self.ask = None;
        self.organize_preview = None;
        self.directory = self.history[self.position].clone();
        self.reload();
    }

    fn switch_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.stash();
        self.active = index;
        self.restore();
    }

    /// Opens another tab on the folder being shown right now.
    fn new_tab(&mut self) {
        let dir = self.directory.clone();
        self.open_in_new_tab(dir);
    }

    /// Opens a new tab pointed directly at `directory`.
    fn open_in_new_tab(&mut self, directory: PathBuf) {
        self.stash();
        let title = folder_title(&directory);
        self.tabs.push(Tab::new(&directory, title));
        self.active = self.tabs.len() - 1;
        self.restore();
    }

    /// Turns a tab dragged out of the strip into a window of its own.
    ///
    /// One window per process is the browser's shape, so "a new window" is the
    /// same start the dock tile makes: this executable with the folder, told to
    /// open where the tab was dropped. The tab then leaves this window (the
    /// last one takes the window with it, so nothing is left showing nothing).
    fn detach_tab(&mut self, index: usize, point: (f32, f32)) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let Some(directory) = tab.history.get(tab.position).cloned() else {
            return;
        };
        // Screen space: the new window belongs where it was let go, whatever
        // this window's own origin is.
        let mut screen = POINT {
            x: (point.0 * self.scale) as i32,
            y: (point.1 * self.scale) as i32,
        };
        // SAFETY: a valid in-out point on a live window.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut screen);
        }
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe)
                .arg(&directory)
                .arg("--at")
                .arg(format!("{},{}", screen.x, screen.y))
                .spawn();
        }
        self.close_tab(index);
    }

    /// Closes a tab and shows its neighbour; the last one closes the window.
    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            // SAFETY: destroying this window ends the loop.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            };
            return;
        }
        let was_active = index == self.active;
        self.tabs.remove(index);
        if index < self.active || (was_active && self.active > 0) {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.restore();
    }

    fn load(&mut self) {
        // The folder being left keeps its look for next time.
        self.remember_place();
        self.directory = self.history[self.position].clone();
        // A tab is named after the folder it shows; the first one keeps the
        // name the design gave it until it is navigated somewhere else.
        self.tabs[self.active].title = folder_title(&self.directory);
        // A different folder is a different question: the search box starts
        // empty, and a folder opens with nothing chosen, the way Explorer does
        // (a stray selection would also make Delete target an unpicked file).
        self.query.clear();
        self.searching = false;
        self.renaming = None;
        self.selection.clear();
        self.inbox_filter = model::InboxFilter::default();
        self.thumbs.clear();
        self.thumb_pending.clear();
        self.scroll.jump_to(0.0);
        // A folder that has been open before comes back the way it was left.
        let place = self.places.get(&self.directory);
        if let Some(place) = place {
            self.view = place.view;
            self.sort = place.sort;
            self.ascending = place.ascending;
        }
        self.reload();
        // A different folder is a different watch.
        self.rewatch();
        if let Some(place) = place {
            self.scroll.jump_to(place.offset);
        }
    }

    /// Records the live folder's view, sort and scroll in the memory.
    fn remember_place(&mut self) {
        if self.directory.as_os_str().is_empty() {
            return;
        }
        let place = Place {
            view: self.view,
            sort: self.sort,
            ascending: self.ascending,
            offset: self.scroll.offset(),
        };
        self.places.remember(&self.directory, place);
    }

    /// Re-reads the folder without touching the history: the caller is an
    /// operation on the current place, not a navigation.
    fn reload(&mut self) {
        self.thumb_gen.fetch_add(1, Ordering::Release);
        self.thumb_pending.clear();
        let keep = self.selection.focus();
        // The levels behind the live folder change on disk too — a delete, a
        // rename, a watcher event — so a reload re-reads them instead of
        // trusting what was there when the folder was entered.
        self.levels_for = None;
        let bin = self.is_bin();
        let recents = self.is_recents();
        let inbox = self.is_inbox();
        // An archive is a folder this window reads itself (see `archive`), not
        // one `read_dir` can answer for.
        let inside = archive::archive_of(&self.directory);
        let readable =
            bin || recents || inbox || inside.is_some() || std::fs::read_dir(&self.directory).is_ok();
        self.all = if !readable {
            Vec::new()
        } else if bin {
            // The bin is not a folder: its items live on every volume at once,
            // and its records are the only place their names and origins are.
            self.bin = recycle_bin::items();
            self.bin.iter().map(bin_entry).collect()
        } else if recents {
            self.bin.clear();
            model::read_recents()
        } else if inbox {
            self.bin.clear();
            model::read_inbox(self.inbox_filter)
        } else if let Some((archive, inner)) = &inside {
            self.bin.clear();
            archive::read_archive(archive, inner)
        } else {
            self.bin.clear();
            read_folder(&self.directory)
        };
        // The bin and Recents arrive newest-first; sorting them by name would
        // hide the one thing their order is for. Inbox also arrives in its
        // filter's natural order (size/mtime desc); header clicks sort `all`.
        if !bin && !recents && !inbox {
            sort(&mut self.all, self.sort, self.ascending);
        }
        self.entries = self.narrowed();
        self.failure = if readable {
            None
        } else {
            Some(format!("没有权限读取 {}", self.directory.display()))
        };
        self.selection.clear();
        // Indices mean something else once a search narrows the list, so the
        // focus is only restored when nothing is being filtered.
        if self.query.is_empty()
            && let Some(index) = keep.filter(|index| *index < self.entries.len())
        {
            self.selection.single(index);
        }
        self.sync_scroll();
        self.refresh_sidebar();
        self.prepare();
        self.request_thumbs();
        self.dirty = true;
    }

    /// Points the change watcher at the live folder. Cheap: the old handle is
    /// closed first, which also stops its thread.
    fn rewatch(&mut self) {
        if self.is_bin() {
            // The bin spans every volume, so there is no one folder to watch;
            // the shell's own change notification covers all of them, and it is
            // what the dock registers for the same reason.
            self.watcher = None;
            self.bin_watch = recycle_bin::BinWatch::register(self.hwnd, watch::CHANGED);
            return;
        }
        self.bin_watch = None;
        // Recents and archives are virtual/read-only views with no single
        // directory handle to watch.
        if self.is_recents() || self.is_inbox() || archive::archive_of(&self.directory).is_some() {
            self.watcher = None;
            return;
        }
        self.watcher = watch::Watch::start(self.hwnd, &self.directory);
    }

    /// Whether the place on screen cannot be written to, and the reason shown.
    ///
    /// An archive is read here, not written: its entries are records inside one
    /// file, and the file operations this window uses (`fs::create_dir`,
    /// `fs::rename`, the shell's own copy and delete) all take a real path.
    /// They are refused with a word rather than attempted on a path no file
    /// system has ever seen.
    fn read_only_place(&mut self) -> bool {
        if self.is_recents() {
            self.texts.right = "最近使用是虚拟视图，不可直接写入".into();
            self.dirty = true;
            return true;
        }
        if self.is_inbox() {
            self.texts.right = "暂存与大文件是聚合视图；可直接删除/移动/重命名文件，新建与粘贴请到实际文件夹".into();
            self.dirty = true;
            return true;
        }
        if archive::archive_of(&self.directory).is_none() {
            return false;
        }
        self.texts.right = "压缩包是只读的".into();
        self.dirty = true;
        true
    }

    /// The live place, written the way a person reads it: inside an archive
    /// the archive's name first, then the path inside it.
    fn place_text(&self) -> String {
        if self.is_recents() {
            return "最近使用的项目".into();
        }
        if self.is_inbox() {
            return "暂存与大文件（桌面 + 下载聚合）".into();
        }
        match archive::archive_of(&self.directory) {
            Some((archive, inner)) if !inner.is_empty() => {
                format!("{}  ›  {}", archive.display(), inner.replace('/', " › "))
            }
            _ => self.directory.display().to_string(),
        }
    }

    /// Whether the window is showing the recycle bin rather than a folder.
    fn is_bin(&self) -> bool {
        recycle_bin::is_bin(&self.directory.to_string_lossy())
    }

    /// Whether the window is showing the virtual "最近使用" (Recents) view.
    fn is_recents(&self) -> bool {
        model::is_recents(&self.directory)
    }

    /// Whether the window is showing the virtual "暂存与大文件" (Inbox) view.
    fn is_inbox(&self) -> bool {
        model::is_inbox(&self.directory)
    }

    fn set_inbox_filter(&mut self, filter: model::InboxFilter) {
        self.inbox_filter = filter;
        self.scroll.jump_to(0.0);
        self.reload();
        self.dirty = true;
    }

    /// Selects `name` in the listing that is already loaded.
    ///
    /// Used by `explorer.exe /select,<path>` and by folder associations that
    /// hand over a file: the window opens in the parent folder with the file
    /// already picked, which is what the shell does.
    fn select_entry(&mut self, name: &str) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.name.eq_ignore_ascii_case(name))
        {
            self.selection.single(index);
            self.sync_scroll();
            // The picked file has to be on screen: `/select,` exists to show
            // it, and a selection below the fold looks like nothing happened.
            self.reveal_row(index);
            self.prepare();
            self.dirty = true;
        }
    }

    /// Shows a folder another process asked for, picking `select` if it named
    /// one. This is the hand-off a running window receives when the shell — or
    /// any program — says "show this file in the browser".
    fn open_external(&mut self, directory: &Path, select: Option<&str>) {
        if directory != self.directory {
            self.navigate(directory.to_path_buf());
        }
        if let Some(name) = select {
            self.select_entry(name);
        }
        // "Show this in the browser" means this window is what the user is
        // looking at now: the caller may well be a background process with no
        // foreground to give away.
        take_foreground(self.hwnd);
        // And again once whoever asked has finished leaving the screen. SAFETY:
        // our own window and timer.
        unsafe {
            SetTimer(Some(self.hwnd), FOREGROUND_TIMER, FOREGROUND_DELAY_MS, None);
        }
        self.dirty = true;
    }

    /// The entries the list shows: everything (respecting `show_hidden`), or
    /// what the search box matches.
    fn narrowed(&self) -> Vec<Entry> {
        let filter_hidden = !self.show_hidden && !self.is_bin() && !self.is_recents();
        if self.query.is_empty() {
            if !filter_hidden {
                return self.all.clone();
            }
            return self
                .all
                .iter()
                .filter(|entry| !entry.hidden)
                .cloned()
                .collect();
        }
        let needle = self.query.to_lowercase();
        self.all
            .iter()
            .filter(|entry| {
                (!filter_hidden || !entry.hidden) && entry.name.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect()
    }

    /// Asks the worker for thumbnails the view actually shows: the picture and
    /// video entries near the top of the list, plus whatever is inspected.
    ///
    /// The bin is skipped: its payloads live under `$Recycle.Bin`, and asking
    /// for a hundred of them is a lot of reading for a list nobody browses by
    /// picture.
    const THUMB_LEAD: usize = 96;

    fn request_thumbs(&mut self) {
        if self.is_bin() {
            return;
        }
        let gen_id = self.thumb_gen.load(Ordering::Acquire);
        // Viewport range (plus margin on both sides) so scrolling past the
        // first 96 items still loads icons/thumbnails on demand.
        let (vis_start, vis_end) = self.visible_index_range();
        let start = vis_start.saturating_sub(32);
        let end = (vis_end + 32).min(self.entries.len());
        let mut wanted: Vec<&Entry> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if index < Self::THUMB_LEAD || (index >= start && index < end) {
                wanted.push(entry);
            }
        }
        for entry in wanted {
            let is_media = matches!(entry.kind, FileKind::Image | FileKind::Video);
            let is_app_icon = entry.uses_shell_icon();
            if !(is_media || is_app_icon) {
                continue;
            }
            if self.thumbs.contains_key(&entry.path) || self.thumb_pending.contains(&entry.path) {
                continue;
            }
            self.thumb_pending.insert(entry.path.clone());
            let _ =
                self.thumb_requests
                    .send((gen_id, entry.path.clone(), is_app_icon));
        }
        // Parent levels in the column view also render `.exe` / `.lnk` rows.
        for column in &self.columns {
            for entry in column.entries.iter().take(64) {
                if entry.uses_shell_icon()
                    && !self.thumbs.contains_key(&entry.path)
                    && !self.thumb_pending.contains(&entry.path)
                {
                    self.thumb_pending.insert(entry.path.clone());
                    let _ =
                        self.thumb_requests
                            .send((gen_id, entry.path.clone(), true));
                }
            }
        }
        if let Some(inspect) = &self.inspect {
            let is_media = matches!(inspect.kind, Some(FileKind::Image | FileKind::Video));
            let is_app_icon = crate::model::path_uses_shell_icon(&inspect.path);
            if (is_media || is_app_icon)
                && !self.thumbs.contains_key(&inspect.path)
                && !self.thumb_pending.contains(&inspect.path)
            {
                self.thumb_pending.insert(inspect.path.clone());
                let _ =
                    self.thumb_requests
                        .send((gen_id, inspect.path.clone(), is_app_icon));
            }
        }
    }

    /// The `[start, end)` item indices currently inside the scroll viewport.
    fn visible_index_range(&self) -> (usize, usize) {
        let offset = self.scroll.offset();
        let viewport = self.scroll.viewport_height().max(1.0);
        let (row_h, per_row) = match self.view {
            View::Grid => (CELL, CELLS.max(1)),
            _ => (ROW, 1),
        };
        let first_row = (offset / row_h).floor().max(0.0) as usize;
        let last_row = ((offset + viewport) / row_h).ceil().max(1.0) as usize;
        (first_row * per_row, (last_row * per_row).min(self.entries.len()))
    }

    /// Re-filters after a keystroke.
    ///
    /// The scope is the folder on screen and everything under it — so the drive
    /// root is the whole drive and a subfolder is just that subtree. Names this
    /// folder lists are filtered here, immediately; the deeper ones come from
    /// the index on a worker and are merged in when they land. Nothing outside
    /// this subtree is ever offered: searching the whole machine is 超级搜索's job.
    fn refilter(&mut self) {
        self.entries = self.narrowed();
        self.selection.clear();
        self.scroll.jump_to(0.0);
        self.sync_scroll();
        self.prepare();
        if !self.query.is_empty() {
            self.search_seq = self.search_seq.wrapping_add(1);
            let _ = self.search_requests.send((
                self.search_seq,
                self.query.clone(),
                self.directory.clone(),
            ));
        }
        self.dump_search();
        self.dirty = true;
    }

    /// `WINOVA_SEARCH_DUMP=1`: what the list holds, and which folder it was
    /// scoped to. A search is only correct if both are visible at once.
    fn dump_search(&mut self) {
        if std::env::var_os("WINOVA_SEARCH_DUMP").is_none() {
            return;
        }
        let rows: Vec<String> = self
            .entries
            .iter()
            .take(40)
            .map(|entry| entry.path.display().to_string())
            .collect();
        note(
            "WINOVA_SEARCH_DUMP",
            "search.log",
            &format!(
                "q={} scope={} n={} [{}]",
                self.query,
                self.directory.display(),
                self.entries.len(),
                rows.join(" | ")
            ),
        );
    }

    /// Merges the index's deeper matches into the list.
    ///
    /// This folder's own rows win: they carry a real size and date, which a
    /// catalogue record does not.
    fn merge_search_results(&mut self, rows: Vec<Entry>) {
        let mut seen: HashSet<PathBuf> = self
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let mut merged = std::mem::take(&mut self.entries);
        for row in rows {
            if seen.insert(row.path.clone()) {
                merged.push(row);
            }
        }
        sort(&mut merged, self.sort, self.ascending);
        self.entries = merged;
        self.sync_scroll();
        self.prepare();
        self.dump_search();
        self.dirty = true;
    }

    fn sync_scroll(&mut self) {
        let list = self.layout().list_rect();
        self.scroll.set_viewport(list.height);
        match self.view {
            View::List | View::Column => self.scroll.set_rows(self.entries.len(), ROW),
            View::Grid => self
                .scroll
                .set_rows(self.entries.len().div_ceil(CELLS), CELL),
        }
        self.request_thumbs();
    }

    fn refresh_sidebar(&mut self) {
        self.sidebar = sidebar(
            &self.home,
            &self.directory,
            (self.height - crate::layout::BODY - crate::layout::STATUS_H).max(0.0),
            &self.sidebar_pins,
        );
    }

    /// Everything a frame reads, derived from the state above.
    fn prepare(&mut self) {
        self.content_rev = self.content_rev.wrapping_add(1);
        let picked: Vec<usize> = self.selection.iter().collect();
        let total = self.entries.len();
        let bytes: u64 = self
            .entries
            .iter()
            .filter(|entry| !entry.folder)
            .map(|entry| entry.size)
            .sum();
        let picked_bytes: u64 = picked
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .map(|entry| if entry.folder { 0 } else { entry.size })
            .sum();
        self.texts.left = if picked.is_empty() {
            format!("{total} 个项目，共 {}", format_size(bytes))
        } else {
            format!(
                "{total} 个项目 · {} 已选，共 {}",
                picked.len(),
                format_size(picked_bytes)
            )
        };
        self.texts.right = if self.is_recents() {
            "按最近打开排序".into()
        } else if self.is_inbox() {
            format!("桌面 + 下载 · 筛选：{}", model::InboxFilter::LABELS[self.inbox_filter.index()])
        } else {
            self.directory
                .ancestors()
                .last()
                .and_then(|root| model::free_space(root).map(|(free, _)| (root, free)))
                .map(|(root, free)| {
                    let letter = root.display().to_string();
                    let letter = letter.trim_end_matches('\\').to_string();
                    format!("{letter} 剩余 {}", format_size(free))
                })
                .unwrap_or_default()
        };
        // The strip paints from a cache so a frame allocates nothing.
        self.tab_titles.clear();
        self.tab_titles
            .extend(self.tabs.iter().map(|tab| tab.title.clone()));

        self.crumbs = crumbs(&self.directory);

        self.inspect = self
            .selection
            .focus()
            .and_then(|index| self.entries.get(index))
            .map(|entry| {
                let place = if self.is_recents() || self.is_inbox() {
                    entry
                        .path
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| self.place_text())
                } else {
                    self.place_text()
                };
                Inspect {
                    path: entry.path.clone(),
                    name: entry.display_name().to_string(),
                    detail: format!("{} · {}", entry.type_text(), entry.size_text()),
                    date: entry.date_text(),
                    type_text: entry.type_text(),
                    size: entry.size_text(),
                    place,
                    kind: Some(entry.kind),
                }
            });

        match self.failure.as_deref() {
            Some(message) => {
                self.texts.notice_title = "无法打开此文件夹".into();
                self.texts.notice_detail = message.to_string();
            }
            None if self.entries.is_empty() && !self.query.is_empty() => {
                self.texts.notice_title = "没有匹配的项目".into();
                self.texts.notice_detail = format!("「{}」在这个文件夹里没有找到", self.query);
            }
            None if self.entries.is_empty() && self.is_recents() => {
                self.texts.notice_title = "暂无最近使用的项目".into();
                self.texts.notice_detail = "打开过的文件和文档会按时间列在这里".into();
            }
            None if self.entries.is_empty() && self.is_inbox() => {
                self.texts.notice_title = "没有符合条件的文件".into();
                self.texts.notice_detail = "桌面与下载两层以内的散落文件会按筛选条件聚合在这里".into();
            }
            None if self.entries.is_empty() => {
                self.texts.notice_title = "此文件夹为空".into();
                self.texts.notice_detail = "按工具栏的「…」新建文件夹".into();
            }
            None => {
                self.texts.notice_title.clear();
                self.texts.notice_detail.clear();
            }
        }
        // The levels cost a read of every one of them, so they are derived only
        // when the answer could have changed: another folder, another width, or
        // a reload. A click or a hover is not a reason to touch the disk.
        let stale = self
            .levels_for
            .as_ref()
            .is_none_or(|(folder, width)| *folder != self.directory || *width != self.width);
        if stale {
            self.rebuild_levels();
        }
    }

    /// Re-derives the visible parent levels from the live folder.
    ///
    /// The chain is whatever `parent()` walks, which makes it an ancestor chain
    /// by construction: a jump to an unrelated place, a tab switch or a
    /// truncated history has nothing to leave behind, because nothing was ever
    /// carried across. Only the levels that fit are read — the ones off the
    /// left edge would be read and never painted.
    fn rebuild_levels(&mut self) {
        self.levels_for = Some((self.directory.clone(), self.width));
        // The bin is flat and the list/grid views show one folder: neither has
        // levels, and keeping stale ones around is how they leak into the view
        // later.
        if self.view != View::Column || self.is_bin() || self.is_recents() || self.is_inbox() {
            self.columns.clear();
            return;
        }
        let mut chain: Vec<PathBuf> = Vec::new();
        let mut cursor = self.directory.parent();
        // Climbing out of an archive goes root, then the folder holding it:
        // `Path::parent` reads the `!` as part of a name and would never reach
        // either.
        if let Some((archive, inner)) = archive::archive_of(&self.directory) {
            let mut inside = inner.as_str();
            while let Some(cut) = inside.rfind('/') {
                inside = &inside[..cut];
                chain.push(archive::join(&archive, inside));
            }
            chain.push(archive.clone());
            let mut outer = archive.parent().map(|parent| parent.to_path_buf());
            while let Some(path) = outer {
                chain.push(path.clone());
                outer = path.parent().map(|parent| parent.to_path_buf());
            }
        } else {
            while let Some(path) = cursor {
                chain.push(path.to_path_buf());
                cursor = path.parent();
            }
        }
        chain.reverse();
        let (visible, _) = self.layout_columns(chain.len() + 1);
        let parents = visible.saturating_sub(1);
        // The oldest levels fall off the left edge; the newest ones are the ones
        // the eye reads, so they are the ones worth reading from disk.
        let skip = chain.len().saturating_sub(parents);
        let mut columns = Vec::with_capacity(parents);
        for (index, path) in chain.into_iter().skip(skip).enumerate() {
            let entries = if let Some((archive, inner)) = archive::archive_of(&path) {
                archive::read_archive(&archive, &inner)
            } else {
                read_folder(&path)
            };
            // Only the column that holds the live folder gets a trail: that row
            // is the one the user came through. The columns further left are
            // pointed at by their own right-hand neighbour, not by a name match —
            // the same name can exist at several levels (a `Downloads` under
            // `C:\` and one under the profile), and lighting both would be a lie
            // about where the user is.
            let focus = if index + 1 == parents {
                let live = if archive::archive_of(&self.directory).is_some() {
                    Some(std::ffi::OsString::from(archive::file_name(&self.directory)))
                } else {
                    self.directory.file_name().map(|name| name.to_os_string())
                };
                live.and_then(|name| {
                    let name = name.to_string_lossy();
                    entries
                        .iter()
                        .position(|entry| entry.name.eq_ignore_ascii_case(&name))
                })
            } else {
                None
            };
            columns.push(ColumnView { entries, focus });
        }
        self.columns = columns;
    }

    // -----------------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------------

    fn navigate(&mut self, path: PathBuf) {
        if path == self.directory {
            return;
        }
        // Levels belong to folders; the bin is a single flat list and has none.
        // The column stack is not maintained here: `load` re-derives it from the
        // new folder, so a jump to an unrelated place cannot leave a column of
        // the folder just left sitting to its left.
        self.history.truncate(self.position + 1);
        self.history.push(path);
        self.position = self.history.len() - 1;
        self.organize_preview = None;
        self.load();
    }

    fn go(&mut self, delta: isize) {
        let target = self.position as isize + delta;
        if target < 0 || target as usize >= self.history.len() {
            return;
        }
        // Back and forward move through time, not through levels: whatever ends
        // up on screen, its own ancestors are derived on load.
        self.position = target as usize;
        self.organize_preview = None;
        self.load();
    }

    fn up(&mut self) {
        // The bin and Recents are virtual lists: there is no parent folder to
        // climb to, so Up returns to the home folder.
        if self.is_bin() || self.is_recents() || self.is_inbox() {
            self.navigate(self.home.clone());
            return;
        }
        // Inside an archive the parent is a path inside it, and the archive's
        // own root climbs out to the folder holding the file — `Path::parent`
        // knows nothing about either.
        if let Some((archive, inner)) = archive::archive_of(&self.directory) {
            let from = archive::file_name(&self.directory);
            match inner.rfind('/') {
                Some(cut) => self.navigate(archive::join(&archive, &inner[..cut])),
                None => self.navigate(archive),
            }
            self.select_entry(&from);
            return;
        }
        // In the column view this is the same move as anywhere else: the parent
        // becomes the live folder, and its own parent takes the column it left.
        let from = self.directory.clone();
        let parent = self.directory.parent().map(|parent| parent.to_path_buf());
        if let Some(parent) = parent {
            self.navigate(parent.clone());
            // Climbing out of a folder leaves that folder picked in its parent,
            // the way it was before it was entered. Without this the move looks
            // like a jump to a folder that happened to be above.
            if self.directory == parent
                && let Some(name) = from.file_name()
            {
                self.select_entry(&name.to_string_lossy());
            }
        }
    }

    /// Opens a folder from one of the parent columns. The click is a navigation
    /// like any other — the levels left of it are its ancestors, which is
    /// exactly what the derivation produces.
    fn enter_column(&mut self, column: usize, row: usize) {
        let Some(level) = self.columns.get(column) else {
            return;
        };
        let Some(entry) = level.entries.get(row).cloned() else {
            return;
        };
        if entry.folder {
            self.navigate(entry.path);
        } else {
            // A file in a parent column is only shown, not opened: the click is
            // about the folder it lives in.
            self.dirty = true;
        }
    }

    /// Opens a row: a folder is entered, a file is handed to the shell.
    fn activate(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        if entry.folder {
            let path = entry.path.clone();
            self.navigate(path);
            return;
        }
        // A `.zip` has no application behind it on a stock machine: its verb is
        // Explorer's compressed-folder handler (`/idlist,%I,%L`), which this
        // shell does not have. Handing it out that way produced a double-click
        // that did nothing at all. The file manager is the program that draws
        // folders, so it opens its own window on the archive.
        if is_container(&entry.path) {
            let path = entry.path.clone();
            self.navigate(path);
            return;
        }
        // Opening resolves the association and starts the handler, which can
        // take seconds (a cold player, a network path, a package activation).
        // On the UI thread it stops the frame loop and the window shows bare
        // glass with nothing painted, so the launch gets a worker — the same
        // rule the thumbnail and verb lookups already follow.
        let path = entry.path.clone();
        spawn_shell(move || {
            if let Err(error) = muelle_shell::open::open(&path) {
                eprintln!("fileman: no se pudo abrir {}: {error:#}", path.display());
            }
        });
    }

    fn reveal(&mut self) {
        let Some(index) = self.selection.focus() else {
            return;
        };
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let path = entry.path.clone();
        // "Show in folder" is this program's own `/select,`: asking Explorer
        // would make the command disappear with Explorer, and a second window
        // on the folder is exactly what the verb means here.
        spawn_shell(move || {
            let Ok(exe) = std::env::current_exe() else {
                eprintln!("fileman: no se pudo resolver el propio ejecutable");
                return;
            };
            if let Err(error) = std::process::Command::new(exe)
                .arg(format!("/select,{}", path.display()))
                .spawn()
            {
                eprintln!(
                    "fileman: no se pudo abrir la carpeta de {}: {error}",
                    path.display()
                );
            }
        });
    }

    /// Space: show the selection in the Quick Look panel, switch to the newly
    /// selected file if a different one is focused, or put it away.
    fn toggle_preview(&mut self) {
        let selected = self
            .selection
            .focus()
            .and_then(|index| self.entries.get(index).cloned().map(|entry| (index, entry)));
        if quicklook::is_open() {
            if let Some((index, entry)) = selected {
                if quicklook::current_path().as_deref() != Some(entry.path.as_path()) {
                    let anchor = self.preview_anchor(index);
                    if let Err(error) = quicklook::show(
                        &self.device,
                        self.theme,
                        self.hwnd,
                        &entry.path,
                        anchor,
                    ) {
                        eprintln!("fileman: vista rápida: {error:#}");
                    }
                    self.dirty = true;
                    return;
                }
            }
            quicklook::close();
            self.dirty = true;
            return;
        }
        let Some((index, entry)) = selected else {
            return;
        };
        let anchor = self.preview_anchor(index);
        if let Err(error) =
            quicklook::show(&self.device, self.theme, self.hwnd, &entry.path, anchor)
        {
            eprintln!("fileman: vista rápida: {error:#}");
        }
    }

    /// The middle of the selected row, in screen coordinates: the point the
    /// preview grows out of and shrinks back to.
    fn preview_anchor(&self, index: usize) -> (i32, i32) {
        let layout = self.layout();
        let row = match self.view {
            View::Grid => layout.cell_rect(index, self.scroll.offset()),
            View::List | View::Column => layout.row_rect(index, self.scroll.offset()),
        };
        // SAFETY: read-only query on our own window.
        let mut window = RECT::default();
        let Ok(()) = (unsafe { GetWindowRect(self.hwnd, &mut window) }) else {
            return (200, 200);
        };
        (
            window.left + (row.x + row.width / 2.0) as i32,
            window.top + (row.y + row.height / 2.0) as i32,
        )
    }

    fn set_view(&mut self, view: View) {
        if self.view == view {
            return;
        }
        // The stack belongs to the column view, and it is derived rather than
        // kept: switching view only means the derivation has to run again.
        self.levels_for = None;
        self.view = view;
        self.scroll.jump_to(0.0);
        self.sync_scroll();
        if let Some(index) = self.selection.focus() {
            self.reveal_row(index);
        }
        // Entering the column view has to produce the levels right away: the
        // layout reads how many of them there are, so a deferred read would draw
        // one empty strip on the first frame.
        self.rebuild_levels();
        self.dirty = true;
    }

    fn set_sort(&mut self, key: SortKey) {
        if self.sort == key {
            self.ascending = !self.ascending;
        } else {
            self.sort = key;
            self.ascending = key != SortKey::Date;
        }
        sort(&mut self.all, self.sort, self.ascending);
        self.entries = self.narrowed();
        self.prepare();
        self.dirty = true;
    }

    fn reveal_row(&mut self, index: usize) {
        match self.view {
            View::List | View::Column => self.scroll.reveal(index, ROW),
            View::Grid => self.scroll.reveal(index / CELLS, CELL),
        }
    }

    // -----------------------------------------------------------------------
    // Operations
    // -----------------------------------------------------------------------

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.selection
            .iter()
            .filter_map(|index| self.entries.get(index))
            .map(|entry| entry.path.clone())
            .collect()
    }

    fn sync_cut_paths(&mut self) {
        let (paths, cut) = file_actions::clipboard_files_with_effect();
        let next: HashSet<String> = if cut {
            paths
                .into_iter()
                .map(|p| p.to_string_lossy().to_lowercase())
                .collect()
        } else {
            HashSet::new()
        };
        if next != self.cut_paths {
            self.cut_paths = next;
            self.dirty = true;
        }
    }

    fn copy(&mut self, cut: bool) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        // Onto the system clipboard, not into a field: Ctrl+C has to survive
        // this window, and the next paste may well happen in another one.
        if !file_actions::clipboard_put_files(&paths, cut) {
            self.texts.right = "无法写入剪贴板".into();
            self.dirty = true;
            return;
        }
        self.cut_paths = if cut {
            paths
                .iter()
                .map(|p| p.to_string_lossy().to_lowercase())
                .collect()
        } else {
            HashSet::new()
        };
        self.texts.right = if cut {
            format!("已剪切 {}", paths.len())
        } else {
            format!("已复制 {}", paths.len())
        };
        self.dirty = true;
    }

    fn paste(&mut self) {
        let (paths, cut) = file_actions::clipboard_files_with_effect();
        if paths.is_empty() {
            self.texts.right = "剪贴板里没有文件".into();
            self.dirty = true;
            return;
        }
        // "Cut" is the shell's own Preferred DropEffect, so a Ctrl+X here, an
        // Explorer cut, or a cut from any other program all read the same way.
        self.begin_transfer(paths, cut);
        self.sync_cut_paths();
    }

    /// Copies or moves `paths` into the folder being shown, asking first when a
    /// name is already taken.
    ///
    /// The shell's own transfer is run with `FOF_NOCONFIRMATION`, so without
    /// this a paste over an existing file replaced it silently — no prompt, no
    /// "跳过", nothing to undo but the recycle bin.
    fn begin_transfer(&mut self, paths: Vec<PathBuf>, cut: bool) {
        let folder = self.directory.clone();
        self.begin_transfer_to(paths, cut, folder);
    }

    /// The same, into `folder`: a drag can aim at a folder row rather than at
    /// the one on screen, and that row is where the files have to land.
    fn begin_transfer_to(&mut self, paths: Vec<PathBuf>, cut: bool, folder: PathBuf) {
        let src_ok = !self.is_inbox() || folder.is_dir();
        if paths.is_empty() || !src_ok || (self.read_only_place() && !self.is_inbox()) {
            return;
        }
        // Dropping a folder onto itself is not a question anyone asked; the
        // copy would be a no-op and the prompt would be nonsense.
        let mut paths = paths;
        paths.retain(|path| {
            !path
                .parent()
                .is_some_and(|from| muelle_files_view::same_folder(from, &folder))
        });
        if paths.is_empty() {
            if cut {
                let _ = file_actions::clipboard_clear_if_cut();
                self.cut_paths.clear();
                self.dirty = true;
            }
            return;
        }
        let clashes: Vec<PathBuf> = paths
            .iter()
            .filter(|path| taken_at(&folder, path))
            .cloned()
            .collect();
        if clashes.is_empty() {
            self.run_transfer(&paths, cut, ClashPolicy::Replace, &folder);
            return;
        }
        self.pending = Some(Pending {
            paths,
            cut,
            folder,
        });
        let body =
            muelle_files_view::clash_prompt_body(clashes.len(), &file_label(&clashes[0]));
        self.ask = Some(Ask {
            title: "替换文件",
            body,
            buttons: vec![
                AskButton {
                    label: "取消",
                    answer: Answer::Cancel,
                    tone: AskTone::Plain,
                },
                AskButton {
                    label: "跳过",
                    answer: Answer::Skip,
                    tone: AskTone::Plain,
                },
                AskButton {
                    label: "保留两者",
                    answer: Answer::KeepBoth,
                    tone: AskTone::Plain,
                },
                AskButton {
                    label: "替换",
                    answer: Answer::Replace,
                    tone: AskTone::Accent,
                },
            ],
        });
        self.dirty = true;
    }

    /// Runs the transfer the dialog was standing in front of.
    ///
    /// `policy` decides only what happens to the clashing items: the rest are
    /// copied or moved either way.
    fn run_transfer(&mut self, paths: &[PathBuf], cut: bool, policy: ClashPolicy, folder: &Path) {
        let op = if cut { FO_MOVE } else { FO_COPY };
        let mut direct: Vec<PathBuf> = Vec::new();
        let mut direct_non_clashing: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut recorded_moves: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut recorded_copies: Vec<PathBuf> = Vec::new();
        let mut failed: Option<String> = None;
        for path in paths {
            if !taken_at(folder, path) {
                if let Some(name) = path.file_name() {
                    direct_non_clashing.push((path.clone(), folder.join(name)));
                }
                direct.push(path.clone());
                continue;
            }
            match policy {
                ClashPolicy::Replace => direct.push(path.clone()),
                ClashPolicy::Skip => {}
                ClashPolicy::KeepBoth => {
                    let target = unique_transfer_path(folder, path);
                    // One at a time: a single source may name its destination
                    // outright, which is how the fresh name gets applied. A
                    // second source would turn `to` back into a bare folder.
                    match transfer(self.hwnd, op, std::slice::from_ref(path), &target) {
                        Ok(()) => {
                            if target.exists() {
                                if cut {
                                    recorded_moves.push((path.clone(), target));
                                } else {
                                    recorded_copies.push(target);
                                }
                            }
                        }
                        Err(error) => {
                            failed = Some(error);
                        }
                    }
                }
            }
        }
        if !direct.is_empty() {
            match transfer(self.hwnd, op, &direct, folder) {
                Ok(()) => {
                    for (src, dst) in direct_non_clashing {
                        if dst.exists() {
                            if cut {
                                if !src.exists() {
                                    recorded_moves.push((src, dst));
                                }
                            } else {
                                recorded_copies.push(dst);
                            }
                        }
                    }
                }
                Err(error) => {
                    failed = Some(error);
                }
            }
        }
        if cut && (!recorded_moves.is_empty() || failed.is_none()) {
            let _ = file_actions::clipboard_clear_if_cut();
            self.cut_paths.clear();
        }
        if cut && !recorded_moves.is_empty() {
            self.push_undo(UndoOp::Move {
                pairs: recorded_moves,
            });
        } else if !cut && !recorded_copies.is_empty() {
            self.push_undo(UndoOp::Copy {
                created: recorded_copies,
            });
        }
        if let Some(error) = failed {
            self.failure = Some(error);
        }
        self.reload();
    }

    /// Asks before the selection goes away, and says what will happen to it.
    fn ask_delete(&mut self) {
        // Inside the bin there is no recycle step to take: the record and the
        // payload go for good, and saying "移到回收站" there was a lie.
        let permanent = self.is_bin();
        let count = self.selection.len();
        self.ask = Some(Ask {
            title: "删除",
            body: match (permanent, count) {
                (true, 0 | 1) => "将永久删除所选项目？".to_owned(),
                (true, count) => format!("将永久删除所选的 {count} 个项目？"),
                (false, 0 | 1) => "将所选项目移到回收站？".to_owned(),
                (false, count) => format!("将所选的 {count} 个项目移到回收站？"),
            },
            buttons: vec![
                AskButton {
                    label: "取消",
                    answer: Answer::Cancel,
                    tone: AskTone::Plain,
                },
                AskButton {
                    label: if permanent {
                        "永久删除"
                    } else {
                        "移到回收站"
                    },
                    answer: Answer::Delete,
                    tone: AskTone::Danger,
                },
            ],
        });
        self.dirty = true;
    }

    /// Presses the dialog's `slot`-th button.
    fn answer(&mut self, slot: usize) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        match ask.buttons.get(slot) {
            Some(button) => self.act(button.answer),
            None => self.dirty = true,
        }
    }

    /// What an answer means: the click, the Enter key and the default button
    /// all end up here, so they cannot drift apart.
    fn act(&mut self, answer: Answer) {
        match answer {
            Answer::Cancel => {
                self.pending = None;
                self.dirty = true;
            }
            Answer::Delete => self.delete(),
            Answer::Replace => {
                if let Some(pending) = self.pending.take() {
                    self.run_transfer(&pending.paths, pending.cut, ClashPolicy::Replace, &pending.folder);
                }
            }
            Answer::Skip => {
                if let Some(pending) = self.pending.take() {
                    self.run_transfer(&pending.paths, pending.cut, ClashPolicy::Skip, &pending.folder);
                }
            }
            Answer::KeepBoth => {
                if let Some(pending) = self.pending.take() {
                    self.run_transfer(&pending.paths, pending.cut, ClashPolicy::KeepBoth, &pending.folder);
                }
            }
        }
    }

    fn delete(&mut self) {
        // In Inbox, Delete moves the selected real files (which live on
        // Desktop/Downloads) to the Recycle Bin, with undo. Only writing
        // *into* the virtual pseudo-folder itself is refused.
        if !self.is_inbox() && self.read_only_place() {
            return;
        }
        if self.is_bin() {
            // Inside the bin, "delete" is emptying it one item at a time: the
            // payload and its record both go, and no undo is offered.
            for item in self.picked_bin_items() {
                if let Err(error) = recycle_bin::purge(&item) {
                    self.failure = Some(format!("{error:#}"));
                }
            }
            self.reload();
            return;
        }
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        let before: HashSet<PathBuf> = recycle_bin::items()
            .into_iter()
            .map(|item| item.payload)
            .collect();
        match transfer(self.hwnd, FO_DELETE, &paths, &self.directory) {
            Ok(()) => {
                let created: Vec<BinItem> = recycle_bin::items()
                    .into_iter()
                    .filter(|item| {
                        !before.contains(&item.payload)
                            && paths.iter().any(|p| {
                                p.to_string_lossy()
                                    .eq_ignore_ascii_case(&item.origin)
                            })
                    })
                    .collect();
                if !created.is_empty() {
                    self.push_undo(UndoOp::Delete { items: created });
                }
            }
            Err(error) => {
                self.failure = Some(error);
            }
        }
        self.reload();
    }

    /// The bin records behind the current selection, in list order.
    fn picked_bin_items(&self) -> Vec<BinItem> {
        let paths = self.selected_paths();
        self.bin
            .iter()
            .filter(|item| paths.contains(&item.payload))
            .cloned()
            .collect()
    }

    /// Puts the selected items back where they came from.
    fn restore_selection(&mut self) {
        let picked = self.picked_bin_items();
        if picked.is_empty() {
            return;
        }
        let mut failed = 0usize;
        for item in &picked {
            if let Err(error) = recycle_bin::restore(item) {
                failed += 1;
                self.failure = Some(format!("{error:#}"));
            }
        }
        if failed == 0 {
            self.failure = None;
        }
        self.reload();
    }

    fn new_folder(&mut self) {
        if self.read_only_place() {
            return;
        }
        let target = unique_path(&self.directory, "新建文件夹", "");
        if let Err(error) = std::fs::create_dir(&target) {
            self.failure = Some(format!("无法创建文件夹：{error}"));
            self.entries.clear();
            self.prepare();
            self.dirty = true;
            return;
        }
        self.push_undo(UndoOp::Create {
            path: target.clone(),
            is_dir: true,
        });
        self.reload();
        self.select_path(&target);
    }

    fn new_file(&mut self) {
        if self.read_only_place() {
            return;
        }
        let target = unique_path(&self.directory, "新建文本文档", ".txt");
        if let Err(error) = std::fs::File::create(&target) {
            self.failure = Some(format!("无法创建文件：{error}"));
            self.dirty = true;
            return;
        }
        self.push_undo(UndoOp::Create {
            path: target.clone(),
            is_dir: false,
        });
        self.reload();
        self.select_path(&target);
    }

    /// Selects the row for a path, so a newly created item is the one the user
    /// sees highlighted — and the one a rename would apply to.
    fn select_path(&mut self, path: &Path) {
        if let Some(index) = self.entries.iter().position(|entry| entry.path == path) {
            self.selection.single(index);
            self.reveal_row(index);
            self.prepare();
            self.dirty = true;
        }
    }

    fn push_undo(&mut self, op: UndoOp) {
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(op);
    }

    /// Reverses the most recent undoable filesystem action recorded by this
    /// window without clobbering existing files.
    fn undo_last(&mut self) {
        let Some(op) = self.undo_stack.pop() else {
            self.texts.right = "没有可撤回的操作".into();
            self.dirty = true;
            return;
        };
        let mut focus_after: Option<PathBuf> = None;
        let mut error_msg: Option<String> = None;
        let status = match op {
            UndoOp::Rename { from, to } => {
                if !to.exists() {
                    error_msg = Some("撤回失败：文件已不存在".into());
                } else if from.exists() {
                    error_msg = Some("撤回失败：原名称已被占用".into());
                } else if let Err(error) = std::fs::rename(model::long_path(&to), model::long_path(&from)) {
                    error_msg = Some(format!("撤回重命名失败：{error}"));
                } else {
                    focus_after = Some(from);
                }
                "已撤回重命名"
            }
            UndoOp::Move { pairs } => {
                let mut undone = 0usize;
                for (src, dst) in pairs.into_iter().rev() {
                    if !dst.exists() || src.exists() {
                        error_msg = Some("撤回移动失败：目标冲突或文件已移动".into());
                        continue;
                    }
                    let Some(parent) = src.parent() else {
                        continue;
                    };
                    if !parent.exists() {
                        error_msg = Some("撤回移动失败：原文件夹已不存在".into());
                        continue;
                    }
                    let moved = if std::fs::rename(model::long_path(&dst), model::long_path(&src)).is_ok() {
                        Ok(())
                    } else if dst.file_name() == src.file_name() {
                        transfer(self.hwnd, FO_MOVE, std::slice::from_ref(&dst), parent)
                    } else {
                        transfer(self.hwnd, FO_MOVE, std::slice::from_ref(&dst), &src)
                    };
                    match moved {
                        Ok(()) => {
                            undone += 1;
                            if focus_after.is_none() {
                                focus_after = Some(src);
                            }
                        }
                        Err(error) => error_msg = Some(format!("撤回移动失败：{error}")),
                    }
                }
                if undone == 0 && error_msg.is_none() {
                    error_msg = Some("没有可撤回的移动项目".into());
                }
                "已撤回移动"
            }
            UndoOp::Copy { created } => {
                let existing: Vec<PathBuf> =
                    created.into_iter().filter(|path| path.exists()).collect();
                if existing.is_empty() {
                    error_msg = Some("撤回复制失败：副本已不存在".into());
                } else if let Err(error) =
                    transfer(self.hwnd, FO_DELETE, &existing, &self.directory)
                {
                    error_msg = Some(format!("撤回复制失败：{error}"));
                }
                "已撤回复制"
            }
            UndoOp::Create { path, is_dir } => {
                if !path.exists() {
                    error_msg = Some("撤回新建失败：项目已不存在".into());
                } else if is_dir && std::fs::remove_dir(&path).is_ok() {
                    // Empty folder removed cleanly.
                } else if let Err(error) =
                    transfer(self.hwnd, FO_DELETE, std::slice::from_ref(&path), &self.directory)
                {
                    error_msg = Some(format!("撤回新建失败：{error}"));
                }
                "已撤回新建"
            }
            UndoOp::Delete { items } => {
                for item in &items {
                    if let Err(error) = recycle_bin::restore(item) {
                        error_msg = Some(format!("撤回删除失败：{error:#}"));
                    } else if focus_after.is_none() {
                        focus_after = Some(PathBuf::from(&item.origin));
                    }
                }
                "已撤回删除"
            }
            UndoOp::BatchRename { moved, created_dirs } => {
                let (restored, errs) =
                    smart_organize::undo_batch_rename(&moved, &created_dirs);
                if !errs.is_empty() {
                    error_msg = Some(format!("部分撤回失败（{restored}/{} 项）：{}", moved.len(), errs[0]));
                }
                if let Some((old, _)) = moved.first() {
                    focus_after = Some(old.clone());
                }
                "已撤回批量重命名"
            }
        };
        self.reload();
        if let Some(target) = focus_after
            && target
                .parent()
                .is_some_and(|p| muelle_files_view::same_folder(p, &self.directory))
        {
            self.select_path(&target);
        }
        self.texts.right = error_msg.unwrap_or_else(|| status.into());
        self.dirty = true;
    }

    fn share_selected_to_phone(&mut self) {
        let sel = self.selected_paths();
        let Some(path) = sel
            .into_iter()
            .find(|p| p.is_file())
            .or_else(|| self.menu_target().filter(|p| p.is_file()))
        else {
            self.texts.right = "请选择一个文件后再发送到手机".into();
            self.dirty = true;
            return;
        };
        self.texts.right = "正在准备手机分享…".into();
        self.dirty = true;
        let tx = self.sidejob_tx.clone();
        let wake = self.hwnd.0 as usize;
        thread::spawn(move || {
            let result = smart_organize::send_file_to_phone(&path);
            let _ = tx.send(SideJobEvent::SharePhone { result });
            // SAFETY: posting a plain wake-up message to our own live window.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(wake as *mut core::ffi::c_void)),
                    WM_APP_SIDEWORK,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn start_smart_organize(&mut self) {
        if self.organize_busy {
            self.texts.right = "正在分析文件，请稍候…".into();
            self.dirty = true;
            return;
        }
        if !self.directory.is_dir()
            || self.is_recents()
            || self.is_bin()
            || archive::archive_of(&self.directory).is_some()
        {
            self.texts.right = "智能整理需在真实文件夹中使用".into();
            self.dirty = true;
            return;
        }
        let Some(exe) = smart_organize::find_ai_exe() else {
            self.texts.right = "未找到 winova-ai.exe（请与 winova-fileman.exe 放在同一目录）".into();
            self.dirty = true;
            return;
        };
        let dir = self.directory.clone();
        let selected_files: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .filter(|p| p.is_file())
            .collect();
        self.organize_busy = true;
        self.texts.right = if selected_files.is_empty() {
            "正在本地分析乱码文件名与电子发票…".into()
        } else {
            format!("正在分析已选 {} 个文件…", selected_files.len())
        };
        self.dirty = true;
        let tx = self.sidejob_tx.clone();
        let wake = self.hwnd.0 as usize;
        thread::spawn(move || {
            let result = smart_organize::run_ai_organize(
                &exe,
                &dir,
                &selected_files,
                Duration::from_secs(30),
            );
            let _ = tx.send(SideJobEvent::Organize {
                dir: dir.clone(),
                result,
            });
            // SAFETY: posting a plain wake-up message to our own live window.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(wake as *mut core::ffi::c_void)),
                    WM_APP_SIDEWORK,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn on_sidework(&mut self) {
        while let Ok(ev) = self.sidejob_rx.try_recv() {
            match ev {
                SideJobEvent::SharePhone { result } => {
                    self.texts.right = match result {
                        Ok(_) => "已生成手机下载链接并打开扫码页（灵动岛已同步提示）".into(),
                        Err(e) => e,
                    };
                    self.dirty = true;
                }
                SideJobEvent::Organize { dir, result } => {
                    self.organize_busy = false;
                    if !muelle_files_view::same_folder(&dir, &self.directory) {
                        self.texts.right = "已切换文件夹，本次整理预览已忽略".into();
                    } else {
                        match result {
                            Ok(rows) if rows.is_empty() => {
                                self.texts.right =
                                    "当前文件夹没有需要整理的乱码或发票文件".into();
                            }
                            Ok(rows) => {
                                self.searching = false;
                                self.menu = None;
                                self.organize_preview = Some(OrganizePreview {
                                    items: rows,
                                    scroll: 0,
                                });
                            }
                            Err(e) => {
                                self.texts.right = format!("智能整理分析失败：{e}");
                            }
                        }
                    }
                    self.dirty = true;
                }
                SideJobEvent::Archive { message } => {
                    self.reload();
                    self.texts.right = message;
                    self.dirty = true;
                }
            }
        }
    }

    /// Runs ZIP extract or compress entirely on a worker thread and posts a
    /// `WM_APP_SIDEWORK` wake-up so the UI thread never blocks on disk I/O.
    fn run_zip_task(&mut self, kind: u32) {
        let sel = self.selected_paths();
        let dest_dir = self.directory.clone();
        self.texts.right = match kind {
            ZIP_EXTRACT_HERE_ID | ZIP_EXTRACT_FOLDER_ID => "正在解压 ZIP…".into(),
            _ => "正在压缩为 ZIP…".into(),
        };
        self.dirty = true;
        let tx = self.sidejob_tx.clone();
        let wake = self.hwnd.0 as usize;
        thread::spawn(move || {
            let result: std::result::Result<String, String> = match kind {
                ZIP_EXTRACT_HERE_ID | ZIP_EXTRACT_FOLDER_ID => {
                    if let Some(zip_path) = sel.first().cloned() {
                        let target = if kind == ZIP_EXTRACT_FOLDER_ID {
                            let stem = zip_path
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "extracted".to_owned());
                            dest_dir.join(stem)
                        } else {
                            dest_dir.clone()
                        };
                        match archive::extract_zip(&zip_path, &target) {
                            Ok(n) => Ok(format!("已解压 {n} 个文件到 {}", target.display())),
                            Err(e) => Err(format!("解压失败：{e}")),
                        }
                    } else {
                        Err("请先选择一个 .zip 文件".to_owned())
                    }
                }
                _ => {
                    let out_dir = if dest_dir.is_dir() {
                        dest_dir.clone()
                    } else {
                        sel.first()
                            .and_then(|p| p.parent().map(Path::to_path_buf))
                            .unwrap_or(dest_dir.clone())
                    };
                    let base = sel
                        .first()
                        .and_then(|p| p.file_stem())
                        .map(|s| s.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "归档".to_owned());
                    match archive::compress_to_zip_with_path(&sel, &out_dir.join(format!("{base}.zip"))) {
                        Ok((path, n)) => Ok(format!(
                            "已压缩 {n} 个文件到 {}",
                            path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()
                        )),
                        Err(e) => Err(format!("压缩失败：{e}")),
                    }
                }
            };
            let msg = result.unwrap_or_else(|e| e);
            let _ = tx.send(SideJobEvent::Archive { message: msg });
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(wake as *mut core::ffi::c_void)),
                    WM_APP_SIDEWORK,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn scroll_preview(&mut self, delta: isize) {
        if let Some(p) = self.organize_preview.as_mut() {
            let visible = view::organize_visible_rows(self.height);
            let max_scroll = p.items.len().saturating_sub(visible);
            let next = (p.scroll as isize + delta).max(0) as usize;
            p.scroll = next.min(max_scroll);
            self.dirty = true;
        }
    }

    fn apply_organize_preview(&mut self) {
        let Some(preview) = self.organize_preview.take() else {
            return;
        };
        let pairs: Vec<(PathBuf, PathBuf)> = preview
            .items
            .iter()
            .filter(|r| r.checked && r.old_path != r.new_path)
            .map(|r| (r.old_path.clone(), r.new_path.clone()))
            .collect();
        if pairs.is_empty() {
            self.texts.right = "未勾选任何项目，未做更改".into();
            self.dirty = true;
            return;
        }
        let (moved, created_dirs, errors) = smart_organize::execute_batch_rename(&pairs);
        if !moved.is_empty() {
            self.push_undo(UndoOp::BatchRename {
                moved: moved.clone(),
                created_dirs,
            });
        }
        self.reload();
        self.texts.right = if errors.is_empty() {
            format!("已重命名 {} 项，按 Ctrl+Z 可全部撤回", moved.len())
        } else {
            format!(
                "已重命名 {} 项，{} 项跳过或失败",
                moved.len(),
                errors.len()
            )
        };
        self.dirty = true;
    }

    fn create_shortcut(&mut self) {
        if self.read_only_place() {
            return;
        }
        let mut paths = self.selected_paths();
        if paths.is_empty()
            && let Some(target) = self.menu_target()
        {
            paths.push(target);
        }
        let mut created: Option<PathBuf> = None;
        for path in paths {
            match file_actions::create_shortcut(&path, &self.directory) {
                Ok(p) => created = Some(p),
                Err(error) => self.texts.right = format!("创建快捷方式失败：{error}"),
            }
        }
        if let Some(p) = created {
            self.reload();
            self.select_path(&p);
            self.texts.right = "已创建快捷方式".into();
        }
        self.dirty = true;
    }

    fn begin_rename(&mut self) {
        let Some(index) = self.selection.focus() else {
            return;
        };
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let is_shortcut = entry.is_shortcut();
        let shown = entry.display_name().to_string();
        let (caret, selection, anchor) =
            initial_rename_selection(&shown, entry.folder || is_shortcut);
        self.renaming = Some(Renaming {
            index,
            text: shown.clone(),
            original: shown,
            is_dir: entry.folder,
            hidden_ext: is_shortcut.then(|| ".lnk".to_string()),
            caret,
            selection,
            anchor,
            composition: String::new(),
            composing: false,
        });
        self.rename_drag = None;
        self.dirty = true;
        self.move_composition();
    }

    fn commit_rename(&mut self) {
        self.rename_drag = None;
        if !self.is_inbox() && self.read_only_place() {
            self.renaming = None;
            self.dirty = true;
            return;
        }
        let Some(state) = self.renaming.take() else {
            return;
        };
        let Some(entry) = self.entries.get(state.index) else {
            return;
        };
        let trimmed = state.text.trim();
        if trimmed.is_empty() {
            self.dirty = true;
            return;
        }
        let name = match &state.hidden_ext {
            Some(ext)
                if !trimmed
                    .to_ascii_lowercase()
                    .ends_with(&ext.to_ascii_lowercase()) =>
            {
                format!("{trimmed}{ext}")
            }
            _ => trimmed.to_string(),
        };
        if name.eq_ignore_ascii_case(&entry.name) {
            self.dirty = true;
            return;
        }
        // Windows' own rules, shared with the desktop's icon rename: without
        // this the name went to `fs::rename` and the status bar showed whatever
        // the system said about a path it had just been handed ("参数不正确",
        // or worse for a name with a slash in it).
        if !muelle_files_view::valid_rename(&name) {
            self.texts.right = "名称不合法".into();
            self.dirty = true;
            return;
        }
        let from = entry.path.clone();
        let target = from.with_file_name(&name);
        if target.exists() {
            self.texts.right = "同名项目已存在".into();
            self.dirty = true;
            return;
        }
        match std::fs::rename(model::long_path(&from), model::long_path(&target)) {
            Ok(()) => {
                self.push_undo(UndoOp::Rename {
                    from,
                    to: target.clone(),
                });
                self.reload();
                self.select_path(&target);
            }
            Err(error) => {
                self.texts.right = format!("重命名失败：{error}");
                self.dirty = true;
            }
        }
    }

    fn cancel_rename(&mut self) {
        self.renaming = None;
        self.rename_drag = None;
        self.dirty = true;
    }

    /// Feeds one printable character to the rename box.
    fn type_in_search(&mut self, ch: char) {
        self.query.push(ch);
        self.refilter();
    }

    /// The run the field has selected, clamped to what the text holds.
    fn selected(state: &Renaming) -> Option<(usize, usize)> {
        let count = state.text.chars().count();
        let (start, end) = state.selection?;
        let (start, end) = (start.min(count), end.min(count));
        (end > start).then_some((start, end))
    }

    /// The text as characters: every edit here works on this, because a byte
    /// index into a UTF-8 string is not something the caret can be asked for.
    fn chars_of(state: &Renaming) -> Vec<char> {
        state.text.chars().collect()
    }

    /// What a run of characters starting at `at` says, for the clipboard.
    fn slice_text(state: &Renaming, start: usize, end: usize) -> String {
        state.text.chars().skip(start).take(end.saturating_sub(start)).collect()
    }

    /// Puts `text` where the selection is, and leaves the caret after it.
    fn replace_selection(state: &mut Renaming, text: &str) {
        let mut chars: Vec<char> = state.text.chars().collect();
        let (start, end) = Self::selected(state).unwrap_or((state.caret, state.caret));
        let start = start.min(chars.len());
        let end = end.min(chars.len()).max(start);
        chars.splice(start..end, text.chars());
        state.caret = start + text.chars().count();
        state.selection = None;
        state.anchor = None;
        state.text = chars.into_iter().collect();
    }

    /// Removes the selection, if there is one. `true` when it did.
    fn delete_selection(state: &mut Renaming) -> bool {
        let Some((start, end)) = Self::selected(state) else {
            return false;
        };
        let mut chars: Vec<char> = state.text.chars().collect();
        let (start, end) = (start.min(chars.len()), end.min(chars.len()));
        chars.drain(start..end);
        state.caret = start;
        state.selection = None;
        state.text = chars.into_iter().collect();
        true
    }

    /// Inserts one character at the caret, in whichever editor is open.
    fn insert_at_caret(state: &mut Renaming, ch: char) {
        if Self::delete_selection(state) {
            // The character replaces what was selected, as in any field.
        }
        let mut chars: Vec<char> = state.text.chars().collect();
        let at = state.caret.min(chars.len());
        chars.insert(at, ch);
        state.caret = at + 1;
        state.anchor = None;
        state.text = chars.into_iter().collect();
    }

    /// One key press inside a text field: backspace, delete, the arrows, Home
    /// and End. With `shift`, navigation extends or shrinks the selection from
    /// its fixed anchor. Enter and Escape are handled by the caller.
    fn edit_key(state: &mut Renaming, key: u32, shift: bool) -> bool {
        let count = state.text.chars().count();
        let move_caret = |state: &mut Renaming, next: usize, extend: bool| {
            let next = next.min(count);
            if extend {
                let anchor = state.anchor.unwrap_or(state.caret).min(count);
                state.anchor = Some(anchor);
                state.caret = next;
                state.selection = (anchor != next).then_some((anchor.min(next), anchor.max(next)));
            } else {
                state.caret = next;
                state.selection = None;
                state.anchor = None;
            }
        };
        match key {
            0x08 => {
                if Self::delete_selection(state) {
                    state.anchor = None;
                    return true;
                }
                if state.caret > 0 && state.caret <= count {
                    let mut chars: Vec<char> = state.text.chars().collect();
                    chars.remove(state.caret - 1);
                    state.caret -= 1;
                    state.text = chars.into_iter().collect();
                }
                true
            }
            0x2E => {
                if Self::delete_selection(state) {
                    state.anchor = None;
                    return true;
                }
                if state.caret < count {
                    let mut chars: Vec<char> = state.text.chars().collect();
                    chars.remove(state.caret);
                    state.text = chars.into_iter().collect();
                }
                true
            }
            0x25 => {
                if !shift && let Some((start, _)) = Self::selected(state) {
                    move_caret(state, start, false);
                } else {
                    let next = state.caret.saturating_sub(1);
                    move_caret(state, next, shift);
                }
                true
            }
            0x27 => {
                if !shift && let Some((_, end)) = Self::selected(state) {
                    move_caret(state, end, false);
                } else {
                    let next = (state.caret + 1).min(count);
                    move_caret(state, next, shift);
                }
                true
            }
            0x24 => {
                move_caret(state, 0, shift);
                true
            }
            0x23 => {
                move_caret(state, count, shift);
                true
            }
            0x1C => false,
            _ => false,
        }
    }

    /// Ctrl chords inside either the path field or the inline rename box:
    /// select all, copy, cut, paste, Ctrl+Backspace, and (for rename) Ctrl+Z
    /// restoring the original filename text.
    fn text_chord(&mut self, key: u32, for_rename: bool) -> bool {
        let Some(state) = (if for_rename {
            self.renaming.as_mut()
        } else {
            self.path_edit.as_mut()
        }) else {
            return false;
        };
        let count = state.text.chars().count();
        match key {
            0x41 => {
                state.selection = (count > 0).then_some((0, count));
                state.anchor = Some(0);
                state.caret = count;
            }
            0x43 => {
                if let Some((start, end)) = Self::selected(state) {
                    let run = Self::slice_text(state, start, end);
                    let put = file_actions::clipboard_put_text(&run);
                    if put {
                        self.failure = None;
                    }
                }
            }
            0x58 => {
                if let Some((start, end)) = Self::selected(state) {
                    let run = Self::slice_text(state, start, end);
                    let put = file_actions::clipboard_put_text(&run);
                    if put {
                        Self::delete_selection(state);
                        state.anchor = None;
                    }
                }
            }
            0x56 => {
                if let Some(mut text) = file_actions::clipboard_text() {
                    if for_rename {
                        text.retain(|ch| ch != '\r' && ch != '\n');
                    }
                    Self::replace_selection(state, &text);
                    state.anchor = None;
                }
            }
            0x5A if for_rename => {
                let (caret, selection, anchor) =
                    initial_rename_selection(&state.original, state.is_dir);
                state.text = state.original.clone();
                state.caret = caret;
                state.selection = selection;
                state.anchor = anchor;
            }
            0x08 => {
                // Ctrl+Backspace: remove the previous segment/word.
                let mut chars = Self::chars_of(state);
                let (start, end) = Self::selected(state).unwrap_or((state.caret, state.caret));
                let end = end.min(chars.len()).max(start);
                let mut at = start.min(end);
                while at > 0 && matches!(chars[at - 1], '/' | '\\' | ' ' | '_' | '-' | '.') {
                    at -= 1;
                }
                while at > 0 && !matches!(chars[at - 1], '/' | '\\' | ' ' | '_' | '-' | '.') {
                    at -= 1;
                }
                chars.drain(at..end);
                state.caret = at;
                state.selection = None;
                state.anchor = None;
                state.text = chars.into_iter().collect();
            }
            _ => return false,
        }
        self.dirty = true;
        self.move_composition();
        true
    }

    /// Opens the path bar for typing, with the live path in it and the caret at
    /// the end — the arrangement every file manager has on Ctrl+L, and the
    /// reason a path pasted from somewhere else does not have to be walked to
    /// by hand.
    fn begin_path_edit(&mut self) {
        let text = self.directory.display().to_string();
        let caret = text.chars().count();
        self.path_edit = Some(Renaming {
            index: 0,
            original: text.clone(),
            is_dir: false,
            hidden_ext: None,
            text,
            caret,
            // All of it: typing replaces the old path instead of appending to
            // it, which is the whole point of opening the field.
            selection: Some((0, caret)),
            anchor: Some(0),
            composition: String::new(),
            composing: false,
        });
        self.dirty = true;
    }

    fn cancel_path_edit(&mut self) {
        self.path_edit = None;
        self.path_drag = None;
        self.dirty = true;
    }

    /// Goes where the typed path points, or says why it cannot.
    fn commit_path(&mut self) {
        self.path_drag = None;
        let Some(state) = self.path_edit.take() else {
            return;
        };
        self.dirty = true;
        let typed = state.text.trim().trim_matches('"').to_string();
        if typed.is_empty() {
            return;
        }
        let expanded = expand_variables(&typed);
        let path = PathBuf::from(&expanded);
        if path.is_dir() {
            self.navigate(path);
        } else if path.is_file() {
            // A file is a place its folder leads to, with the file picked: that
            // is what a pasted `C:\dir\file.txt` means when someone types it.
            let parent = path.parent().map(Path::to_path_buf);
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            if let Some(parent) = parent {
                self.navigate(parent);
                if let Some(name) = name {
                    self.select_entry(&name);
                }
            }
        } else if self.run_path_command(&expanded) {
            self.texts.right = format!("已运行：{expanded}");
        } else {
            self.failure = Some(format!("找不到这个位置或命令：{expanded}"));
        }
    }

    /// Runs a shell command typed into the address bar (like Windows Explorer:
    /// `powershell`, `pwsh`, `cmd`, `wt`, `code .`, `notepad`, etc.) with
    /// working directory set to `self.directory`.
    fn run_path_command(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        // Reject obvious broken absolute filesystem paths like `Z:\nope\dir`
        // so typos still report "not found" instead of invoking ShellExecute.
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
            return false;
        }
        let work_dir = if self.directory.is_dir() {
            self.directory.clone()
        } else {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("C:\\"))
        };
        let (prog, rest) = Self::split_command_line(trimmed);
        let lower = prog.to_ascii_lowercase();
        let (exec_prog, exec_args): (String, String) = match lower.as_str() {
            "wt" | "wt.exe" => {
                let dir_arg = format!("-d \"{}\"", work_dir.display());
                let args = if rest.is_empty() {
                    dir_arg
                } else {
                    format!("{dir_arg} {rest}")
                };
                ("wt.exe".to_string(), args)
            }
            "powershell" | "powershell.exe" => {
                let args = if rest.is_empty() {
                    "-NoExit".to_string()
                } else {
                    rest.to_string()
                };
                ("powershell.exe".to_string(), args)
            }
            "pwsh" | "pwsh.exe" => {
                let args = if rest.is_empty() {
                    "-NoExit".to_string()
                } else {
                    rest.to_string()
                };
                ("pwsh.exe".to_string(), args)
            }
            "cmd" | "cmd.exe" => {
                let args = if rest.is_empty() {
                    String::new()
                } else {
                    format!("/k {rest}")
                };
                ("cmd.exe".to_string(), args)
            }
            _ => (prog.to_string(), rest.to_string()),
        };

        use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = exec_prog.encode_utf16().chain([0]).collect();
        let params: Vec<u16> = exec_args.encode_utf16().chain([0]).collect();
        let dir: Vec<u16> = work_dir
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: if exec_args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info).is_ok() }
    }

    fn split_command_line(input: &str) -> (&str, &str) {
        let s = input.trim();
        if let Some(rest) = s.strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                return (&rest[..end], rest[end + 1..].trim());
            }
        }
        match s.find(char::is_whitespace) {
            Some(idx) => (&s[..idx], s[idx..].trim()),
            None => (s, ""),
        }
    }

    fn type_in_rename(&mut self, ch: char) {
        if let Some(state) = self.path_edit.as_mut() {
            Self::insert_at_caret(state, ch);
            state.anchor = None;
            self.dirty = true;
            self.move_composition();
            return;
        }
        let Some(state) = self.renaming.as_mut() else {
            return;
        };
        Self::insert_at_caret(state, ch);
        state.anchor = None;
        self.dirty = true;
        self.move_composition();
    }

    fn rename_key(&mut self, key: u32, control: bool) -> bool {
        let shift = shift_down();
        if self.path_edit.is_some() {
            if control {
                return self.text_chord(key, false);
            }
            let Some(state) = self.path_edit.as_mut() else {
                return false;
            };
            let handled = Self::edit_key(state, key, shift);
            if handled {
                self.dirty = true;
                self.move_composition();
            }
            return handled;
        }
        if self.renaming.is_none() {
            return false;
        }
        if control {
            return self.text_chord(key, true);
        }
        let Some(state) = self.renaming.as_mut() else {
            return false;
        };
        let handled = Self::edit_key(state, key, shift);
        if handled {
            self.dirty = true;
            self.move_composition();
        }
        handled
    }

    /// Maps a client x-coordinate inside the active rename box to the nearest
    /// character index, using the exact origin and scroll shift as painting.
    fn rename_caret_at(&self, x: f32) -> Option<usize> {
        let state = self.renaming.as_ref()?;
        let (editor, size) =
            view::rename_editor(self.layout(), state.index, self.scroll.offset())?;
        let (text_x, inner_width) = view::rename_text_origin(editor);
        let before: String = state.text.chars().take(state.caret).collect();
        let caret_base = self.measure_width(&before, size);
        let comp_width = self.measure_width(&state.composition, size);
        let shift = (caret_base + comp_width + 10.0 - inner_width).max(0.0);
        let target = (x - text_x + shift).max(0.0);
        let chars: Vec<char> = state.text.chars().collect();
        if chars.is_empty() {
            return Some(0);
        }
        let mut best = 0;
        let mut best_dist = target;
        let mut prefix = String::new();
        for (i, ch) in chars.iter().enumerate() {
            prefix.push(*ch);
            let w = self.measure_width(&prefix, size);
            let dist = (target - w).abs();
            if dist <= best_dist {
                best_dist = dist;
                best = i + 1;
            }
            if w > target + 24.0 {
                break;
            }
        }
        Some(best)
    }

    /// How wide a run is at an arbitrary size, for caret and IME placement.
    fn measure_width(&self, label: &str, size: f32) -> f32 {
        if label.is_empty() {
            return 0.0;
        }
        let style = muelle_canvas::TextStyle::new(self.theme.type_scale.family, size);
        self.device
            .measure(label, Rect::new(0.0, 0.0, 4096.0, 64.0), &style)
            .map_or_else(|_| muelle_ui::estimate(label), |measured| measured.width)
    }

    /// How wide a run is, for measuring a menu before it is drawn.
    fn width_of(&self, label: &str) -> f32 {
        // Measured through the device's text cache: this used to allocate a
        // 1x1 surface per label, so opening a menu built one surface per row
        // before it could even be laid out.
        let style = muelle_canvas::TextStyle::new(
            self.theme.type_scale.family,
            muelle_ui::menu_label_size(&self.theme),
        );
        self.device
            .measure(label, Rect::new(0.0, 0.0, 4096.0, 64.0), &style)
            .map_or_else(|_| muelle_ui::estimate(label), |measured| measured.width)
    }

    /// The file this menu acts on: the focused row, if any.
    fn menu_target(&self) -> Option<PathBuf> {
        self.selection
            .focus()
            .and_then(|index| self.entries.get(index))
            .map(|entry| entry.path.clone())
    }

    /// Whether `path` is currently pinned in the sidebar Favorites.
    fn is_pinned(&self, path: &Path) -> bool {
        let target = path.to_string_lossy();
        self.sidebar_pins
            .iter()
            .any(|p| p.to_string_lossy().eq_ignore_ascii_case(&target))
    }

    /// The folder candidate for "固定到边栏 / 从边栏取消固定": selected folder,
    /// or the current real directory when right-clicking empty space.
    fn pin_candidate(&self) -> Option<PathBuf> {
        if let Some(index) = self.selection.focus()
            && let Some(entry) = self.entries.get(index)
        {
            return (entry.folder && entry.path.is_dir()).then(|| entry.path.clone());
        }
        if !self.is_bin()
            && !self.is_recents()
            && !self.is_inbox()
            && archive::archive_of(&self.directory).is_none()
            && self.directory.is_dir()
        {
            return Some(self.directory.clone());
        }
        None
    }

    fn toggle_pin(&mut self, path: PathBuf) {
        let target = path.to_string_lossy().to_string();
        if let Some(pos) = self
            .sidebar_pins
            .iter()
            .position(|p| p.to_string_lossy().eq_ignore_ascii_case(&target))
        {
            self.sidebar_pins.remove(pos);
            self.texts.right = "已从边栏取消固定".into();
        } else if path.is_dir() {
            self.sidebar_pins.push(path);
            self.texts.right = "已固定到边栏".into();
        } else {
            return;
        }
        model::save_sidebar_pins(&self.sidebar_pins);
        self.refresh_sidebar();
        self.dirty = true;
    }

    fn move_pin(&mut self, path: &Path, delta: isize) {
        let target = path.to_string_lossy();
        let Some(pos) = self
            .sidebar_pins
            .iter()
            .position(|p| p.to_string_lossy().eq_ignore_ascii_case(&target))
        else {
            return;
        };
        let next = pos as isize + delta;
        if next < 0 || next as usize >= self.sidebar_pins.len() {
            return;
        }
        self.sidebar_pins.swap(pos, next as usize);
        model::save_sidebar_pins(&self.sidebar_pins);
        self.refresh_sidebar();
        self.dirty = true;
    }

    fn arm_copy_feedback(&mut self, message: &str) {
        self.path_copied_at = Some(Instant::now());
        self.texts.right = message.into();
        // SAFETY: our own window and timer id.
        unsafe {
            let _ = SetTimer(Some(self.hwnd), COPY_FEEDBACK_TIMER, COPY_FEEDBACK_MS, None);
        }
        self.dirty = true;
    }

    /// Copies the selected items' full paths (or the current directory path) as
    /// plain text to the Windows clipboard — Finder's Option+Cmd+C equivalent.
    fn copy_selected_paths(&mut self) {
        let paths = self.selected_paths();
        let text = if !paths.is_empty() {
            paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\r\n")
        } else if !self.is_bin() && !self.is_recents() && !self.is_inbox() {
            self.directory.to_string_lossy().into_owned()
        } else {
            return;
        };
        if file_actions::clipboard_put_text(&text) {
            let msg = if paths.len() > 1 {
                format!("已复制 {} 条路径", paths.len())
            } else {
                "已复制路径".to_string()
            };
            self.arm_copy_feedback(&msg);
        } else {
            self.texts.right = "无法写入剪贴板".into();
            self.dirty = true;
        }
    }

    /// Copies the Inspector's focused item full path when clicking "位置".
    fn copy_inspect_path(&mut self) {
        let Some(path) = self
            .inspect
            .as_ref()
            .map(|info| info.path.to_string_lossy().into_owned())
        else {
            return;
        };
        if file_actions::clipboard_put_text(&path) {
            self.arm_copy_feedback("已复制路径");
        }
    }

    fn toggle_hidden_files(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.entries = self.narrowed();
        self.selection.clear();
        self.sync_scroll();
        self.prepare();
        self.texts.right = if self.show_hidden {
            "已显示隐藏文件".into()
        } else {
            "已隐藏系统/隐藏文件".into()
        };
        self.dirty = true;
    }

    /// The rows of the row/list context menu.
    ///
    /// No group headings: the blocks are told apart by spacing and a hairline,
    /// as the design asks. The last group is whatever third-party verbs the
    /// worker has read for this file — empty until they land, never awaited.
    fn menu_rows(&self) -> Vec<Row> {
        let selected = self.selection.focus().is_some();
        // The clipboard is the system's, so ask it: files copied by any
        // program — or by another window of ours — make 粘贴 live.
        let clipboard = file_actions::has_clipboard_files();
        let row = |id: u32, label: &str, chord: Option<&str>, enabled: bool| {
            let mut action = Action::new(id, label);
            action.enabled = enabled;
            action.shortcut = chord.map(str::to_string);
            Row::Action(action)
        };
        if let Some(pin) = &self.sidebar_menu_pin {
            let target = pin.to_string_lossy();
            let pos = self
                .sidebar_pins
                .iter()
                .position(|p| p.to_string_lossy().eq_ignore_ascii_case(&target));
            let can_up = pos.is_some_and(|i| i > 0);
            let can_down = pos.is_some_and(|i| i + 1 < self.sidebar_pins.len());
            return vec![
                row(SIDEBAR_OPEN_TAB_ID, "在新标签页打开", None, true),
                Row::separator(),
                row(SIDEBAR_MOVE_UP_ID, "上移", None, can_up),
                row(SIDEBAR_MOVE_DOWN_ID, "下移", None, can_down),
                Row::separator(),
                row(SIDEBAR_UNPIN_ID, "从边栏取消固定", None, true),
            ];
        }
        if self.is_bin() {
            // The bin's menu is short on purpose: every verb a folder offers
            // would be a lie here.
            return vec![
                row(0, "打开", None, selected),
                Row::separator(),
                row(15, "还原", None, selected),
                row(16, "删除", Some("D"), selected),
                Row::separator(),
                row(8, "属性", None, selected),
                Row::separator(),
                row(17, "清空回收站", None, !self.bin.is_empty()),
                row(14, "刷新", Some("F"), true),
            ];
        }
        let can_copy_path = selected || (!self.is_recents() && !self.is_inbox());
        // Writing into the virtual directory (paste / new folder / terminal)
        // stays disabled in Inbox; file-level Cut/Rename/Delete work on the
        // real underlying files.
        let writable = !self.is_recents()
            && !self.is_inbox()
            && archive::archive_of(&self.directory).is_none();
        let file_edit = !self.is_recents() && (writable || self.is_inbox());
        let mut rows = vec![
            row(0, "打开", None, selected),
            row(1, "打开方式…", None, selected),
            row(2, "打开位置", None, selected),
            Row::separator(),
            row(3, "复制", Some("C"), selected),
            row(COPY_PATH_ID, "复制路径", Some("⇧C"), can_copy_path),
            row(4, "剪切", Some("X"), selected && file_edit),
            row(5, "粘贴", Some("V"), clipboard && writable),
        ];
        if let Some(top) = self.undo_stack.last() {
            rows.push(row(UNDO_ID, &top.menu_label(), Some("Z"), true));
        }
            rows.extend([
            Row::separator(),
            row(6, "重命名", Some("R"), selected && file_edit),
            row(CREATE_SHORTCUT_ID, "创建快捷方式", None, selected && writable),
            row(7, "删除", Some("D"), selected),
            row(8, "属性", None, selected),
            Row::separator(),
            row(9, "新建文件夹", Some("⇧N"), writable),
            row(10, "新建文本文档", None, writable),
            row(
                ORGANIZE_ID,
                "智能整理与重命名",
                None,
                writable && !self.is_recents() && self.directory.is_dir(),
            ),
            Row::separator(),
            row(11, "在终端中打开", None, writable),
            row(12, "打印", None, selected),
            row(13, "添加到压缩包", None, selected),
        ]);
        if let Some(candidate) = self.pin_candidate() {
            let label = if self.is_pinned(&candidate) {
                "从边栏取消固定"
            } else {
                "固定到边栏"
            };
            rows.insert(3, row(PIN_SIDEBAR_ID, label, None, true));
        }
        // Elevation only means something for something that can run; a folder
        // is already opened by this window, so the row is absent rather than
        // greyed out.
        if self.menu_target_runs() {
            rows.insert(2, row(RUN_AS_ADMIN, "以管理员身份运行", None, true));
        }
        // Built-in ZIP extract / compress rows (run on background workers).
        {
            let sel = self.selected_paths();
            let real: Vec<PathBuf> = sel
                .into_iter()
                .filter(|p| !p.to_string_lossy().contains('!') && p.exists())
                .collect();
            let single_zip = real.len() == 1
                && real[0].is_file()
                && archive::is_archive(&real[0]);
            if single_zip && !self.is_bin() && archive::archive_of(&self.directory).is_none() {
                rows.push(row(ZIP_EXTRACT_HERE_ID, "解压到当前文件夹", None, true));
                rows.push(row(ZIP_EXTRACT_FOLDER_ID, "解压到同名文件夹", None, true));
            }
            if !real.is_empty() && !self.is_bin() && archive::archive_of(&self.directory).is_none() {
                rows.push(row(ZIP_COMPRESS_ID, "压缩为 ZIP", None, true));
            }
        }
        let single_real_file = {
            let sel = self.selected_paths();
            sel.len() == 1 && sel[0].is_file()
        };
        let phone_enabled = muelle_config::load(&muelle_config::default_path())
            .ok()
            .flatten()
            .map(|c| c.phone_sync.enabled)
            .unwrap_or(false);
        if phone_enabled && single_real_file {
            rows.push(row(SHARE_PHONE_ID, "发送到手机", None, true));
        }
        for (index, target) in file_actions::send_to_targets().iter().take(5).enumerate() {
            rows.push(row(
                SEND_TO_BASE + index as u32,
                &format!("发送到 {}", target.label),
                None,
                selected,
            ));
        }
        rows.push(Row::separator());
        rows.push(row(
            TOGGLE_HIDDEN_ID,
            if self.show_hidden {
                "隐藏隐藏文件"
            } else {
                "显示隐藏文件"
            },
            Some("H"),
            true,
        ));
        rows.push(row(14, "刷新", Some("F"), true));
        // Every third-party verb goes here, one hover away. The row itself is
        // always the same height, so the verbs arriving late — or not arriving
        // at all — can never move a row the pointer is already over.
        rows.push(Row::separator());
        rows.push(self.extensions_row());
        rows
    }

    /// The one row that holds the shell's third-party verbs.
    ///
    /// Its children are read when the pointer arrives, not when the menu opens:
    /// `IContextMenu` costs 60–900 ms, and paying that on every right-click to
    /// fill a submenu nobody opened is the wait the old menu had.
    fn extensions_row(&self) -> Row {
        Row::submenu(EXTENSIONS_LABEL, self.extension_rows())
    }

    /// The children of the extensions row.
    fn extension_rows(&self) -> Vec<Row> {
        if !self.menu_extensions.is_empty() {
            return self
                .menu_extensions
                .iter()
                .enumerate()
                .map(|(index, extension)| {
                    Row::action(EXTENSION_BASE + index as u32, extension.label.as_str())
                })
                .collect();
        }
        // Nothing read yet, or nothing to read: one row that says which. It is
        // not selectable, and the panel gets rebuilt the moment the worker
        // answers.
        let loaded = self
            .menu_target()
            .is_some_and(|path| self.extensions.contains_key(&path));
        let mut waiting = Action::new(0, if loaded { "（无扩展项）" } else { "（正在读取…）" });
        waiting.enabled = false;
        vec![Row::Action(waiting)]
    }

    /// Whether "run as administrator" means anything for this file.
    ///
    /// Windows raises the prompt for any file at all, and then opens the `.txt`
    /// in an elevated notepad — which nobody wants. The row is offered for
    /// things that *run*: programs, scripts, installers, shortcuts to them.
    fn menu_target_runs(&self) -> bool {
        const RUNNABLE: &[&str] = &[
            "exe", "com", "bat", "cmd", "msi", "ps1", "vbs", "vbe", "js", "jse", "wsf", "wsh",
            "hta", "jar", "lnk", "cpl", "msc",
        ];
        self.selection
            .focus()
            .and_then(|index| self.entries.get(index))
            .is_some_and(|entry| {
                !entry.folder
                    && entry
                        .path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            RUNNABLE
                                .iter()
                                .any(|known| known.eq_ignore_ascii_case(extension))
                        })
            })
    }

    fn open_menu(&mut self, at: (f32, f32)) {
        // Fold in whatever verbs the worker already has; asking for the rest
        // waits until the pointer actually reaches the extensions row.
        self.menu_extensions = self
            .menu_target()
            .map(|path| self.extensions.get(&path).cloned().unwrap_or_default())
            .unwrap_or_default();
        let menu = Menu::new(self.menu_rows());
        // The menu has its own measurements: taller rows and bigger labels
        // than the list behind it.
        let mut metrics = Metrics::menu();
        let mut layout = menu.layout(&metrics, |label| self.width_of(label));
        // The panel is drawn inside this window and clipped by it, so a menu
        // with more rows than the window is tall used to lose its last entries.
        // Squeezing the rows keeps every entry reachable; only past the floor
        // does the menu still overrun, which takes a window shorter than the
        // menu alone.
        let room = (self.height - TITLE - 16.0).max(0.0);
        if layout.height > room && layout.height > 0.0 {
            let ratio = (room / layout.height).clamp(0.62, 1.0);
            metrics.row_height = (metrics.row_height * ratio).round().max(21.0);
            metrics.separator_height = (metrics.separator_height * ratio).round().max(10.0);
            metrics.pad_y = (metrics.pad_y * ratio).round().max(3.0);
            layout = menu.layout(&metrics, |label| self.width_of(label));
        }
        // Keep the panel inside the window: a menu that opens off the edge
        // hides the rows the pointer was aiming for.
        let mut x = at.0;
        let mut y = at.1;
        if x + layout.width > self.width {
            x = (self.width - layout.width - 8.0).max(8.0);
        }
        if y + layout.height > self.height {
            y = (self.height - layout.height - 8.0).max(TITLE);
        }
        // The panel is somewhere new, so what was behind the old one is not
        // behind this one.
        self.menu_picture.replace(None);
        self.submenu_picture.replace(None);
        self.menu = Some(MenuState {
            menu,
            metrics,
            layout,
            at: (x, y),
            hovered: None,
            submenu: None,
        });
        self.note_menu();
        self.dirty = true;
    }

    /// Writes where every row of the open menu landed, for probes.
    fn note_menu(&self) {
        let Some(state) = &self.menu else {
            return;
        };
        let mut text = format!(
            "menu at=({:.0},{:.0}) w={:.0}",
            state.at.0, state.at.1, state.layout.width
        );
        for (row, rect) in state.menu.rows.iter().zip(&state.layout.rows) {
            let label = match row {
                Row::Action(action) => action.label.as_str(),
                Row::Group(label) => label.as_str(),
                Row::Submenu(item) => item.label.as_str(),
                Row::Separator => "-",
            };
            // Absolute y in window coordinates, plus the row's height, so a
            // probe can aim at its centre without knowing the metrics.
            text.push_str(&format!(
                " [{label}|{:.0}+{:.0}]",
                state.at.1 + rect.y,
                rect.height
            ));
        }
        if let Some(panel) = &state.submenu {
            text.push_str(&format!(
                " sub at=({:.0},{:.0}) w={:.0}",
                panel.at.0, panel.at.1, panel.layout.width
            ));
            for (row, rect) in panel.menu.rows.iter().zip(&panel.layout.rows) {
                let label = match row {
                    Row::Action(action) => action.label.as_str(),
                    Row::Group(label) => label.as_str(),
                    Row::Submenu(item) => item.label.as_str(),
                    Row::Separator => "-",
                };
                text.push_str(&format!(
                    " [{label}|{:.0}+{:.0}]",
                    panel.at.1 + rect.y,
                    rect.height
                ));
            }
        }
        note("WINOVA_MENU_DUMP", "menu.log", &text);
    }

    /// Asks the worker for the focused file's third-party verbs, once per file.
    ///
    /// Called when the pointer reaches the extensions row, not when the menu
    /// opens: the shell call costs 60–900 ms and only one hover needs it.
    fn request_extensions(&mut self) {
        let Some(path) = self.menu_target() else {
            return;
        };
        if self.extensions.contains_key(&path) || !self.extension_pending.insert(path.clone()) {
            return;
        }
        let _ = self.extension_requests.send(path);
    }

    /// Folds the worker's verbs into the open menu, once they land.
    ///
    /// Only the submenu changes. The main panel keeps the size it opened with,
    /// which is the whole point of moving these rows one level down: a panel
    /// that grows under the pointer is exactly the mis-aim a flat list had. If
    /// the pointer is already inside the child panel, the fold waits until it
    /// leaves for the same reason.
    fn refresh_menu_rows(&mut self) {
        let Some(path) = self.menu_target() else {
            return;
        };
        let Some(rows) = self.extensions.get(&path).cloned() else {
            return;
        };
        if rows == self.menu_extensions {
            self.menu_fold_waiting = false;
            return;
        }
        if self.menu_below_pointer() {
            self.menu_fold_waiting = true;
            return;
        }
        self.menu_fold_waiting = false;
        self.menu_extensions = rows;
        let children = self.extension_rows();
        let Some(state) = self.menu.as_mut() else {
            return;
        };
        let Some(index) = state
            .menu
            .rows
            .iter()
            .position(|row| matches!(row, Row::Submenu(_)))
        else {
            return;
        };
        state.menu.rows[index] = Row::submenu(EXTENSIONS_LABEL, children);
        // An open child panel has to be measured again; a closed one opens with
        // the new rows the next time the pointer arrives.
        let was_open = state.submenu.as_ref().is_some_and(|panel| panel.row == index);
        if was_open {
            self.open_submenu(index);
        }
        self.note_menu();
        self.dirty = true;
    }

    /// Whether the child panel is open under the pointer right now.
    fn menu_below_pointer(&self) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|state| state.in_submenu(self.pointer))
    }

    /// Opens the child panel of `row`, measured and placed beside it.
    fn open_submenu(&mut self, row: usize) {
        let Some(state) = self.menu.as_ref() else {
            return;
        };
        let Some(Row::Submenu(item)) = state.menu.rows.get(row) else {
            return;
        };
        let rows = item.rows.clone();
        let metrics = state.metrics;
        let at = state.at;
        let parent_width = state.layout.width;
        let row_top = state.layout.rows.get(row).map_or(at.1, |rect| at.1 + rect.y);
        let menu = Menu::new(rows);
        let layout = menu.layout(&metrics, |label| self.width_of(label));
        // Against the parent's right edge with a hair of overlap, the first
        // child level with the row that opened it; it flips left when the
        // window is too narrow and slides up when it would run off the bottom.
        let mut x = at.0 + parent_width - 6.0;
        if x + layout.width > self.width - 8.0 {
            x = (at.0 - layout.width + 6.0).max(8.0);
        }
        let y = (row_top - metrics.pad_y.max(0.0))
            .min((self.height - layout.height - 8.0).max(TITLE))
            .max(TITLE);
        self.submenu_picture.replace(None);
        if let Some(state) = self.menu.as_mut() {
            state.hovered = Some(row);
            state.submenu = Some(SubmenuPanel {
                row,
                menu,
                layout,
                at: (x, y),
                hovered: None,
            });
        }
        self.note_menu();
        self.dirty = true;
    }

    /// Puts the child panel away.
    fn close_submenu(&mut self) {
        if let Some(state) = self.menu.as_mut() {
            state.submenu = None;
        }
        self.submenu_picture.replace(None);
        self.note_menu();
        self.dirty = true;
    }

    /// Moves the menu's highlight, opening and putting away the child panel as
    /// the pointer crosses between the two.
    fn menu_mouse_move(&mut self, point: (f32, f32)) {
        // A probe cannot move the machine's own pointer, and every stray move
        // would put the child panel away before a screenshot could see it. The
        // hook is inert unless asked for.
        if std::env::var_os("WINOVA_MENU_PIN").is_some() {
            return;
        }
        if self.menu_fold_waiting && !self.menu_below_pointer() {
            self.refresh_menu_rows();
        }
        let Some(state) = self.menu.as_ref() else {
            return;
        };
        let open_row = state.submenu.as_ref().map(|panel| panel.row);
        let in_child = state.in_submenu(point);
        let parent_row = state.row_at(point);
        let child_row = state
            .submenu
            .as_ref()
            .and_then(|panel| panel.row_at(point));
        let opens = parent_row
            .filter(|&index| matches!(state.menu.rows.get(index), Some(Row::Submenu(_))));
        if in_child {
            if let Some(state) = self.menu.as_mut() {
                state.hovered = open_row;
                if let Some(panel) = state.submenu.as_mut() {
                    panel.hovered = child_row;
                }
            }
            self.dirty = true;
            return;
        }
        if let Some(row) = opens {
            if open_row != Some(row) {
                // The pointer is on the extensions row for the first time: this
                // is the moment the shell is asked, and not before.
                self.request_extensions();
                self.open_submenu(row);
            }
        } else {
            if open_row.is_some() {
                self.close_submenu();
            }
            if let Some(state) = self.menu.as_mut() {
                state.hovered = parent_row;
            }
            self.dirty = true;
        }
    }

    /// Runs the action a menu row carries.
    fn run_action(&mut self, id: u32) {
        let target = self.menu_target();
        match id {
            0 => {
                if let Some(index) = self.selection.focus() {
                    self.activate(index);
                }
            }
            1 => {
                if let Some(path) = &target {
                    let _ = file_actions::open_with(self.hwnd, path);
                }
            }
            2 => self.reveal(),
            RUN_AS_ADMIN => {
                if let Some(path) = &target {
                    let _ = file_actions::run_as_admin(path);
                }
            }
            3 => self.copy(false),
            4 => self.copy(true),
            5 => self.paste(),
            6 => self.begin_rename(),
            7 => self.ask_delete(),
            8 => {
                if let Some(path) = &target {
                    let _ = file_actions::properties(self.hwnd, path);
                }
            }
            9 => self.new_folder(),
            10 => self.new_file(),
            11 => {
                let _ = file_actions::open_terminal(&self.directory);
            }
            12 => {
                if let Some(path) = &target {
                    let _ = file_actions::print(self.hwnd, path);
                }
            }
            13 => {
                if let Some(path) = &target {
                    let _ = file_actions::compress(std::slice::from_ref(path));
                }
            }
            ZIP_COMPRESS_ID | ZIP_EXTRACT_HERE_ID | ZIP_EXTRACT_FOLDER_ID => self.run_zip_task(id),
            14 => self.reload(),
            15 => self.restore_selection(),
            // The dialog the row opens is the ordinary one; `delete` reads the
            // bin and takes the items out for good instead of recycling them.
            16 => self.ask_delete(),
            17 => {
                // The shell's own dialog and progress: it knows how to clear
                // every volume, and it is not Explorer that draws it.
                recycle_bin::empty(self.hwnd);
                self.reload();
            }
            COPY_PATH_ID => self.copy_selected_paths(),
            PIN_SIDEBAR_ID => {
                if let Some(candidate) = self.pin_candidate() {
                    self.toggle_pin(candidate);
                }
            }
            SIDEBAR_OPEN_TAB_ID => {
                if let Some(pin) = self.sidebar_menu_pin.take() {
                    self.open_in_new_tab(pin);
                }
            }
            SIDEBAR_MOVE_UP_ID => {
                if let Some(pin) = self.sidebar_menu_pin.take() {
                    self.move_pin(&pin, -1);
                }
            }
            SIDEBAR_MOVE_DOWN_ID => {
                if let Some(pin) = self.sidebar_menu_pin.take() {
                    self.move_pin(&pin, 1);
                }
            }
            SIDEBAR_UNPIN_ID => {
                if let Some(pin) = self.sidebar_menu_pin.take() {
                    self.toggle_pin(pin);
                }
            }
            TOGGLE_HIDDEN_ID => self.toggle_hidden_files(),
            UNDO_ID => self.undo_last(),
            CREATE_SHORTCUT_ID => self.create_shortcut(),
            SHARE_PHONE_ID => self.share_selected_to_phone(),
            ORGANIZE_ID => self.start_smart_organize(),
            SEND_TO_BASE..=SEND_TO_MAX => {
                let index = (id - SEND_TO_BASE) as usize;
                let targets = file_actions::send_to_targets();
                if let (Some(target), Some(path)) = (targets.get(index), target.as_ref()) {
                    let _ = file_actions::send_to(&target.path, std::slice::from_ref(path));
                }
            }
            EXTENSION_BASE..=u32::MAX => {
                let index = (id - EXTENSION_BASE) as usize;
                if let (Some(extension), Some(path)) = (self.menu_extensions.get(index), target) {
                    let _ = file_actions::invoke_extension(&path, &extension.verb);
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    /// Moves the menu's highlight one actionable row, skipping separators and
    /// rows that are greyed out, and wrapping at both ends.
    fn step_menu(&mut self, step: isize) {
        let Some(state) = self.menu.as_mut() else {
            return;
        };
        let count = state.menu.rows.len() as isize;
        if count == 0 {
            return;
        }
        let mut index = match state.hovered {
            Some(index) => index as isize,
            None if step > 0 => -1,
            None => count,
        };
        for _ in 0..count {
            index += step;
            if index < 0 || index >= count {
                index = if step > 0 { 0 } else { count - 1 };
            }
            let live = match &state.menu.rows[index as usize] {
                Row::Action(action) => action.enabled,
                Row::Submenu(_) => true,
                Row::Separator | Row::Group(_) => false,
            };
            if live {
                state.hovered = Some(index as usize);
                // Moving the highlight off the row leaves its panel behind,
                // pointing at a row nobody is on.
                state.submenu = None;
                break;
            }
        }
        self.dirty = true;
    }

    /// Runs whatever the menu is highlighting, as Enter would.
    fn enter_menu(&mut self) {
        let Some(state) = self.menu.as_ref() else {
            return;
        };
        let Some(index) = state.hovered else {
            return;
        };
        // Enter on a submenu row opens it instead of doing nothing; the child
        // rows are reachable from there.
        let opens = matches!(state.menu.rows.get(index), Some(Row::Submenu(_)));
        let action = match state.menu.rows.get(index) {
            Some(Row::Action(action)) if action.enabled => Some(action.id.0),
            _ => None,
        };
        if opens {
            self.request_extensions();
            self.open_submenu(index);
            return;
        }
        if let Some(action) = action {
            self.menu = None;
            self.run_action(action);
        }
    }

    /// Maps a DIP x-coordinate inside the path field to the nearest character
    /// boundary, accounting for horizontal scroll (`shift`).
    fn path_caret_at(&self, x: f32) -> usize {
        let Some(state) = &self.path_edit else {
            return 0;
        };
        let inner = self.layout().path_field_inner();
        let before: String = state.text.chars().take(state.caret).collect();
        let caret_x = self.measure_width(&before, 11.5);
        let shift = (caret_x + 10.0 - inner.width).max(0.0);
        let target = (x - (inner.x - shift)).max(0.0);
        let chars: Vec<char> = state.text.chars().collect();
        if target <= 0.0 || chars.is_empty() {
            return 0;
        }
        let mut best = 0;
        let mut best_dist = target;
        let mut prefix = String::new();
        for (i, ch) in chars.iter().enumerate() {
            prefix.push(*ch);
            let w = self.measure_width(&prefix, 11.5);
            let dist = (target - w).abs();
            if dist <= best_dist {
                best_dist = dist;
                best = i + 1;
            }
            if w > target + 24.0 {
                break;
            }
        }
        best
    }

    /// Puts the IME's composition window where the caret is, so the candidate
    /// list and the in-flight text appear next to the rename box instead of at
    /// the window's default corner.
    fn move_composition(&self) {
        let (point_dip, scale) = if let Some(state) = &self.path_edit {
            let inner = self.layout().path_field_inner();
            let prefix: String = state.text.chars().take(state.caret).collect();
            let caret_x = self.measure_width(&prefix, 11.5);
            let shift = (caret_x + 10.0 - inner.width).max(0.0);
            let x = (inner.x + caret_x - shift).min(inner.right() - 1.0);
            ((x, inner.bottom()), self.scale)
        } else if let Some(state) = &self.renaming {
            let index = state.index;
            let caret = state.caret;
            let prefix: String = state.text.chars().take(caret).collect();
            let Some((editor, size)) =
                view::rename_editor(self.layout(), index, self.scroll.offset())
            else {
                return;
            };
            let (text_x, inner_width) = view::rename_text_origin(editor);
            let run = self.measure_width(&prefix, size);
            let comp_w = self.measure_width(&state.composition, size);
            let shift = (run + comp_w + 10.0 - inner_width).max(0.0);
            let x = (text_x + run - shift).min(editor.right() - 2.0);
            ((x, editor.y + editor.height), self.scale)
        } else {
            return;
        };
        let point = POINT {
            x: (point_dip.0 * scale).round() as i32,
            y: (point_dip.1 * scale).round() as i32,
        };
        // SAFETY: the IME context belongs to our own window and is released.
        unsafe {
            let context = ImmGetContext(self.hwnd);
            if context.is_invalid() {
                return;
            }
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: point,
                rcArea: RECT::default(),
            };
            let _ = ImmSetCompositionWindow(context, &raw const form);
            let _ = ImmReleaseContext(self.hwnd, context);
        }
    }

    /// Reads what the IME composed (or committed) out of its context.
    fn ime_composition(&mut self, flags: u32) {
        let state = match self.path_edit.as_mut() {
            Some(state) => state,
            None => {
                let Some(state) = self.renaming.as_mut() else {
                    return;
                };
                state
            }
        };
        // SAFETY: the context is ours; the string is copied while it is valid.
        unsafe {
            let context = ImmGetContext(self.hwnd);
            if context.is_invalid() {
                return;
            }
            if flags & GCS_RESULTSTR.0 != 0 {
                let committed = composition_string(context, GCS_RESULTSTR);
                if !committed.is_empty() {
                    Self::delete_selection(state);
                    let mut chars: Vec<char> = state.text.chars().collect();
                    let at = state.caret.min(chars.len());
                    for (offset, ch) in committed.chars().enumerate() {
                        chars.insert(at + offset, ch);
                    }
                    state.caret = at + committed.chars().count();
                    state.text = chars.into_iter().collect();
                }
                state.composition.clear();
            }
            if flags & GCS_COMPSTR.0 != 0 {
                state.composition = composition_string(context, GCS_COMPSTR);
            }
            let _ = ImmReleaseContext(self.hwnd, context);
        }
        self.dirty = true;
        self.move_composition();
    }

    /// The folder a drop at `point` would land in.
    ///
    /// A drop on a folder row means that folder, the way Explorer reads it;
    /// anywhere else means the folder on screen. The copy/move split is the
    /// shell's own: Ctrl copies, Alt moves, and without either the files move
    /// only when they are already on the destination's volume.
    fn drop_folder(&self, point: (f32, f32)) -> PathBuf {
        match self.hover_at(point) {
            Hover::Row(index) | Hover::Cell(index) => self
                .entries
                .get(index)
                .filter(|entry| entry.folder)
                .map_or_else(|| self.directory.clone(), |entry| entry.path.clone()),
            Hover::ColumnRow(column, index) => self
                .columns
                .get(column)
                .and_then(|level| level.entries.get(index))
                .filter(|entry| entry.folder)
                .map_or_else(|| self.directory.clone(), |entry| entry.path.clone()),
            _ => self.directory.clone(),
        }
    }

    /// Keeps the drop hint current while a drag is over this window.
    fn hover_drop(&mut self, point: (f32, f32), keys: MODIFIERKEYS_FLAGS, source: Option<PathBuf>) {
        // Dragging a folder over the sidebar pins it to Favorites.
        if point.0 < CONTENT_X
            && point.1 >= crate::layout::BODY
            && point.1 < self.height - crate::layout::STATUS_H
            && source.as_ref().is_some_and(|p| p.is_dir())
        {
            self.drop_hint = Some(DropHint {
                name: "边栏（固定收藏）".into(),
                folder: self.directory.clone(),
                copy: true,
                at: point,
            });
            self.dirty = true;
            return;
        }
        let folder = self.drop_folder(point);
        // Ctrl copies, Alt moves; without a key the answer depends on whether
        // the source is already on this volume — the same rule the drop uses.
        let copy = keys & MK_CONTROL == MK_CONTROL
            || (!(keys.0 & 0x4 != 0) && source.is_none_or(|path| !same_volume(&path, &folder)));
        if self
            .drop_hint
            .as_ref()
            .is_some_and(|hint| hint.folder == folder && hint.copy == copy && hint.at == point)
        {
            return;
        }
        self.drop_hint = Some(DropHint {
            name: file_label(&folder),
            folder,
            copy,
            at: point,
        });
        self.dirty = true;
    }

    /// Drops the drop hint, on leave or on drop.
    fn clear_drop_hint(&mut self) {
        if self.drop_hint.take().is_some() {
            self.dirty = true;
        }
    }

    /// Lands files dragged in from another application.
    fn drop_in(&mut self, paths: &[PathBuf], keys: MODIFIERKEYS_FLAGS, at: (f32, f32)) {
        if paths.is_empty() {
            return;
        }
        self.drop_hint = None;
        // Dropping folder(s) onto the sidebar pins them to Favorites instead of
        // moving files around.
        if at.0 < CONTENT_X
            && at.1 >= crate::layout::BODY
            && at.1 < self.height - crate::layout::STATUS_H
        {
            let mut added = 0usize;
            for path in paths {
                if path.is_dir() && !self.is_pinned(path) {
                    self.sidebar_pins.push(path.clone());
                    added += 1;
                }
            }
            if added > 0 {
                model::save_sidebar_pins(&self.sidebar_pins);
                self.refresh_sidebar();
                self.texts.right = format!("已固定 {added} 个文件夹到边栏");
                self.dirty = true;
            }
            return;
        }
        let folder = self.drop_folder(at);
        let forced_copy = keys & MK_CONTROL == MK_CONTROL;
        let forced_move = keys.0 & 0x4 != 0;
        let cut = !forced_copy && (forced_move || same_volume(&paths[0], &folder));
        self.begin_transfer_to(paths.to_vec(), cut, folder);
    }

    /// Right click: choose the row under the pointer, then open the menu there.
    fn press_right(&mut self, point: (f32, f32)) {
        self.menu = None;
        self.sidebar_menu_pin = None;
        self.pending = None;
        self.ask = None;
        // Right-clicking a pinned sidebar row opens its compact pin menu
        // (open in new tab, reorder up/down, unpin).
        if point.0 < CONTENT_X && point.1 >= crate::layout::BODY {
            if let Hover::Sidebar(index) = self.hover_at(point)
                && let Some(row) = self.sidebar.get(index)
                && row.pinned
                && let Some(path) = row.path.clone()
            {
                self.sidebar_menu_pin = Some(path);
                self.open_menu(point);
                return;
            }
            self.dirty = true;
            return;
        }
        if point.1 < crate::layout::BODY {
            self.dirty = true;
            return;
        }
        if let Hover::Row(index) | Hover::Cell(index) = self.hover_at(point)
            && !self.selection.contains(index)
        {
            self.selection.single(index);
            self.prepare();
        }
        self.open_menu(point);
    }

    /// What the pointer itself should look like at `point`.
    ///
    /// Every pixel of this window is drawn by us, and a window with no class
    /// cursor answers `WM_SETCURSOR` with the plain arrow: the path field read
    /// as a label, the buttons read as wallpaper. The rule is the one the rest
    /// of the shell speaks — I-beam where characters go in, hand where a click
    /// does something, arrow over the listing, the way Explorer does it.
    fn cursor_at(&self, point: (f32, f32)) -> PCWSTR {
        let layout = self.layout();
        // The typing surfaces first: the I-beam is the one signal that means
        // "this takes characters" rather than "this takes a click".
        let path_field = self.path_edit.is_some() && layout.path_field_rect().contains(point);
        let search_field = self.searching && layout.search().contains(point);
        let rename = self.renaming.as_ref().is_some_and(|state| {
            view::rename_editor(layout, state.index, self.scroll.offset())
                .is_some_and(|(editor, _)| editor.contains(point))
        });
        if path_field || search_field || rename {
            return IDC_IBEAM;
        }
        match self.hover_at(point) {
            Hover::Tab(_)
            | Hover::TabClose(_)
            | Hover::Plus
            | Hover::Sort
            | Hover::More
            | Hover::Inspector
            | Hover::Caption(_)
            | Hover::Nav(_)
            | Hover::Crumb(_)
            | Hover::PathBar
            | Hover::Search
            | Hover::ViewList
            | Hover::ViewGrid
            | Hover::ViewColumn
            | Hover::Sidebar(_)
            | Hover::InspectOpen
            | Hover::InspectReveal
            | Hover::InspectPath
            | Hover::Ask(_)
            | Hover::OrganizeCancel
            | Hover::OrganizeApply => IDC_HAND,
            Hover::InboxFilter(_) => IDC_HAND,
            Hover::Header(_)
            | Hover::Row(_)
            | Hover::Cell(_)
            | Hover::ColumnRow(..)
            | Hover::OrganizeRow(_)
            | Hover::None => IDC_ARROW,
        }
    }

    // -----------------------------------------------------------------------
    // Input
    // -----------------------------------------------------------------------

    /// What the pointer is over.
    fn hover_at(&self, point: (f32, f32)) -> Hover {
        let layout = self.layout();
        if let Some(preview) = &self.organize_preview {
            return view::organize_hit(
                self.width,
                self.height,
                preview.items.len(),
                preview.scroll,
                point,
            )
            .unwrap_or(Hover::None);
        }
        if let Some(ask) = &self.ask {
            for slot in 0..ask.buttons.len() {
                if layout.ask_button(slot, ask.buttons.len()).contains(point) {
                    return Hover::Ask(slot);
                }
            }
            return Hover::None;
        }
        if self.menu.is_some() {
            // The menu tracks its own highlight; nothing behind it is live.
            return Hover::None;
        }
        for index in 0..self.tabs.len() {
            if layout.tab_close(index).contains(point) {
                return Hover::TabClose(index);
            }
            if layout.tab(index).contains(point) {
                return Hover::Tab(index);
            }
        }
        if layout.plus().contains(point) {
            return Hover::Plus;
        }
        if layout.sort_button().contains(point) {
            return Hover::Sort;
        }
        if layout.more_button().contains(point) {
            return Hover::More;
        }
        if layout.inspector_button().contains(point) {
            return Hover::Inspector;
        }
        for index in 0..3 {
            if layout.caption(index).contains(point) {
                return Hover::Caption(index);
            }
        }
        if point.1 < TITLE {
            return Hover::None;
        }
        // The sidebar only owns what is below the toolbar. Without the height
        // guard this branch also swallowed the toolbar's own left-hand controls
        // — back, forward and the first crumbs all live at an x below
        // `CONTENT_X` — and they could never be hit.
        if point.0 < CONTENT_X && point.1 >= crate::layout::BODY {
            for (index, row) in self.sidebar.iter().enumerate() {
                if layout.sidebar_row(row.y, row.h).contains(point) {
                    return Hover::Sidebar(index);
                }
            }
            return Hover::None;
        }
        for index in 0..2 {
            if layout.nav_button(index).contains(point) {
                return Hover::Nav(index);
            }
        }
        // While the path field is open, its box owns clicks across the bar —
        // including over the hidden breadcrumbs underneath.
        if self.path_edit.is_some() && layout.status_rect().contains(point) {
            return Hover::PathBar;
        }
        for (index, rect) in self.crumb_spans.borrow().iter() {
            if rect.contains(point) {
                return Hover::Crumb(*index);
            }
        }
        // Anywhere else on the bar: its empty right-hand half is dead space for
        // pills and the natural place to type into. Clicking it opens the field
        // with the live path in it, which is how a path that was copied from
        // somewhere gets used without walking to the folder by hand.
        if layout.status_rect().contains(point) {
            return Hover::PathBar;
        }
        if layout.search().contains(point) {
            return Hover::Search;
        }

        let toggle = layout.view_toggle();
        if toggle.contains(point) {
            for (index, hover) in [
                (0, Hover::ViewList),
                (1, Hover::ViewGrid),
                (2, Hover::ViewColumn),
            ] {
                if layout.view_segment(index).contains(point) {
                    return hover;
                }
            }
            return Hover::None;
        }
        if layout.inbox {
            for index in 0..4 {
                if layout.inbox_pill(index).contains(point) {
                    return Hover::InboxFilter(index);
                }
            }
        }
        if layout.view == View::List {
            for index in 0..3 {
                if layout.header_cell(index).contains(point) {
                    return Hover::Header(index);
                }
            }
        }
        if layout.inspector {
            let panel = layout.inspector_panel();
            if panel.contains(point) {
                if self.inspect.is_some() && layout.inspect_path_rect().contains(point) {
                    return Hover::InspectPath;
                }
                let width = (panel.width - 39.0) / 2.0;
                let y = panel.y + panel.height - 42.0;
                if (y..y + 30.0).contains(&point.1) {
                    if (panel.x + 13.0..panel.x + 13.0 + width).contains(&point.0) {
                        return Hover::InspectOpen;
                    }
                    if (panel.right() - 13.0 - width..panel.right() - 13.0).contains(&point.0) {
                        return Hover::InspectReveal;
                    }
                }
                return Hover::None;
            }
        }
        if self.view == View::Column
            && let Some((column, row)) = layout.column_at(point, layout.columns)
            && self
                .columns
                .get(column)
                .is_some_and(|level| row < level.entries.len())
        {
            return Hover::ColumnRow(column, row);
        }
        match self.view {
            View::List | View::Column => layout
                .row_at(point, self.scroll.offset())
                .filter(|index| *index < self.entries.len())
                .map_or(Hover::None, Hover::Row),
            View::Grid => layout
                .cell_at(point, self.scroll.offset())
                .filter(|index| *index < self.entries.len())
                .map_or(Hover::None, Hover::Cell),
        }
    }

    /// The band as it should be painted: the press and the pointer, ordered,
    /// and clamped to the content card so it cannot wash over the chrome.
    fn band_on_screen(&self) -> Option<(f32, f32, f32, f32)> {
        let (start, current) = self.band?;
        let (left, top, right, bottom) = muelle_files_view::band_rect(start, current);
        let floor = crate::layout::BODY;
        let ceiling = (self.height - crate::layout::STATUS_H).max(floor);
        Some((
            left.clamp(CONTENT_X, self.width),
            top.clamp(floor, ceiling),
            right.clamp(CONTENT_X, self.width),
            bottom.clamp(floor, ceiling),
        ))
    }

    /// Entries the band touches. Intersection, not containment: a band that
    /// clips a row's corner takes it, which is what every file manager does.
    fn band_indices(&self, band: (f32, f32, f32, f32)) -> Vec<usize> {
        let layout = self.layout();
        let offset = self.scroll.offset();
        let (left, top, right, bottom) = band;
        let mut hits = Vec::new();
        for index in 0..self.entries.len() {
            let rect = match self.view {
                View::List | View::Column => layout.row_rect(index, offset),
                View::Grid => layout.cell_rect(index, offset),
            };
            if rect.x < right && rect.right() > left && rect.y < bottom && rect.bottom() > top {
                hits.push(index);
            }
        }
        hits
    }

    fn press(&mut self, point: (f32, f32)) {
        let press = match self.menu.as_ref() {
            None => MenuPress::Closed,
            Some(state) if state.in_submenu(point) => state
                .submenu
                .as_ref()
                .and_then(|panel| {
                    let row = panel.row_at(point)?;
                    match panel.menu.rows.get(row) {
                        Some(Row::Action(action)) if action.enabled => Some(action.id.0),
                        _ => None,
                    }
                })
                .map_or(MenuPress::Nothing, MenuPress::Action),
            Some(state) if state.rect().contains(point) => {
                match state
                    .row_at(point)
                    .and_then(|row| state.menu.rows.get(row).map(|item| (row, item)))
                {
                    Some((_, Row::Action(action))) if action.enabled => {
                        MenuPress::Action(action.id.0)
                    }
                    // A press on the row is the mouse version of hovering it:
                    // the panel comes out, the menu itself stays.
                    Some((row, Row::Submenu(_))) => MenuPress::Submenu(row),
                    _ => MenuPress::Nothing,
                }
            }
            Some(_) => MenuPress::Outside,
        };
        match press {
            MenuPress::Closed => {}
            MenuPress::Action(id) => {
                self.menu = None;
                self.run_action(id);
                return;
            }
            MenuPress::Submenu(row) => {
                self.request_extensions();
                self.open_submenu(row);
                return;
            }
            MenuPress::Nothing => return,
            MenuPress::Outside => {
                self.menu = None;
                self.sidebar_menu_pin = None;
                self.dirty = true;
                return;
            }
        }
        if self.organize_preview.is_some() {
            // 智能整理预览浮层独占鼠标：行点击切换勾选，按钮取消或应用。
            match self.hover_at(point) {
                Hover::OrganizeRow(idx) => {
                    if let Some(preview) = self.organize_preview.as_mut()
                        && let Some(row) = preview.items.get_mut(idx)
                    {
                        row.checked = !row.checked;
                    }
                }
                Hover::OrganizeCancel => self.organize_preview = None,
                Hover::OrganizeApply => self.apply_organize_preview(),
                _ => {}
            }
            self.dirty = true;
            return;
        }
        if self.ask.is_some() {
            // The dialog owns the window: a click on a button answers it, a
            // click anywhere else is "not yet" — it does not fall through to
            // the list behind the dimming.
            match self.hover_at(point) {
                Hover::Ask(slot) => self.answer(slot),
                _ => self.dirty = true,
            }
            return;
        }
        let hover = self.hover_at(point);
        // Clicking outside the box takes the keyboard away from it, but keeps
        // what was typed: the filter stays until it is cleared.
        if self.searching && hover != Hover::Search {
            self.searching = false;
            self.dirty = true;
        }
        // Clicking outside the open path field closes it without leaving a
        // stray text box active.
        if self.path_edit.is_some() && !self.layout().path_field_rect().contains(point) {
            self.cancel_path_edit();
        }
        // Inside an active inline rename box: handle caret placement, Shift
        // range extension, and drag selection directly instead of falling
        // through to row selection. Outside commits the rename.
        if self.renaming.is_some() {
            let inside = self.renaming.as_ref().is_some_and(|state| {
                view::rename_editor(self.layout(), state.index, self.scroll.offset())
                    .is_some_and(|(editor, _)| editor.contains(point))
            });
            if inside {
                let at = self.rename_caret_at(point.0).unwrap_or(0);
                let shift = shift_down();
                let drag_anchor = if let Some(state) = self.renaming.as_mut() {
                    if shift {
                        let anchor = state.anchor.unwrap_or(state.caret);
                        state.anchor = Some(anchor);
                        state.caret = at;
                        state.selection = (anchor != at).then_some((anchor.min(at), anchor.max(at)));
                        anchor
                    } else {
                        state.caret = at;
                        state.selection = None;
                        state.anchor = Some(at);
                        at
                    }
                } else {
                    at
                };
                self.rename_drag = Some(drag_anchor);
                self.move_composition();
                self.dirty = true;
                // SAFETY: our own window; released on button up.
                unsafe {
                    let _ = SetCapture(self.hwnd);
                }
                return;
            }
            self.commit_rename();
        }
        match hover {
            Hover::Search => {
                self.searching = true;
                self.renaming = None;
                self.dirty = true;
            }
            Hover::Tab(index) => {
                self.switch_tab(index);
                // The press only arms it: a click switches, a pull away turns
                // the tab into a window of its own. Capture so the release and
                // the moves in between are ours even out over the desktop.
                self.tab_drag = Some(TabDrag {
                    index,
                    start: point,
                    out: false,
                });
                // SAFETY: our own window; released on button up, and the drag
                // this may become takes its own.
                unsafe {
                    let _ = SetCapture(self.hwnd);
                }
            }
            Hover::TabClose(index) => self.close_tab(index),
            Hover::More => {
                self.sidebar_menu_pin = None;
                let button = self.layout().more_button();
                self.open_menu((button.x, button.bottom() + 6.0));
            }
            Hover::None => {
                if point.1 >= crate::layout::BODY
                    && point.1 < self.height - crate::layout::STATUS_H
                    && point.0 >= CONTENT_X
                {
                    // Empty space: a click clears, a drag draws a band. The
                    // selection is cleared here so the click still reads as
                    // "clear", and the band's own set replaces it from the
                    // first move that finds anything.
                    let keep = modifiers().ctrl;
                    self.band_base = if keep {
                        self.selection.iter().collect()
                    } else {
                        Vec::new()
                    };
                    self.selection.clear();
                    self.band = Some((point, point));
                    self.prepare();
                    // SAFETY: our own window; released on button up.
                    unsafe {
                        let _ = SetCapture(self.hwnd);
                    }
                }
            }
            Hover::Plus => self.new_tab(),
            Hover::Sort => self.set_sort(self.sort),
            Hover::Inspector => {
                self.inspector = !self.inspector;
                self.sync_scroll();
            }
            Hover::Caption(index) => self.caption(index),
            Hover::Nav(index) => match index {
                0 => self.go(-1),
                1 => self.go(1),
                2 => self.up(),
                _ => self.reload(),
            },
            Hover::PathBar => {
                if self.path_edit.is_some() {
                    if self.layout().path_field_rect().contains(point) {
                        let at = self.path_caret_at(point.0);
                        if let Some(state) = self.path_edit.as_mut() {
                            state.caret = at;
                            state.selection = None;
                        }
                        self.path_drag = Some(at);
                        self.move_composition();
                        // SAFETY: our own window; released on button up.
                        unsafe {
                            let _ = SetCapture(self.hwnd);
                        }
                    }
                } else {
                    self.begin_path_edit();
                }
            }
            Hover::Crumb(index) => {
                if let Some(path) = self.crumbs.get(index).and_then(|crumb| crumb.path.clone()) {
                    self.navigate(path);
                }
            }
            Hover::ViewList => self.set_view(View::List),
            Hover::ViewGrid => self.set_view(View::Grid),
            Hover::ViewColumn => self.set_view(View::Column),
            Hover::Header(index) => {
                let key = match index {
                    0 => SortKey::Name,
                    1 => SortKey::Date,
                    _ => SortKey::Size,
                };
                self.set_sort(key);
            }
            Hover::InboxFilter(index) => {
                self.set_inbox_filter(model::InboxFilter::from_index(index));
            }
            Hover::Sidebar(index) => {
                if let Some(path) = self.sidebar.get(index).and_then(|row| row.path.clone()) {
                    self.navigate(path);
                }
            }
            Hover::ColumnRow(column, row) => {
                self.enter_column(column, row);
            }
            Hover::Row(index) | Hover::Cell(index) => {
                self.selection.click(index, modifiers());
                self.prepare();
                // A press that turns into a move drags the whole selection.
                self.drag = Some((self.selected_paths(), point));
                // Take the mouse for the whole gesture: without it the pointer
                // leaves the window and the move that should start the drag is
                // delivered to whatever is underneath instead.
                // SAFETY: our own window; released on button up or on the drag.
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            Hover::InspectOpen => {
                if let Some(index) = self.selection.focus() {
                    self.activate(index);
                }
            }
            Hover::InspectReveal => self.reveal(),
            Hover::InspectPath => self.copy_inspect_path(),
            Hover::Ask(_) | Hover::OrganizeRow(_) | Hover::OrganizeCancel | Hover::OrganizeApply => {}
        }
        self.dirty = true;
    }

    fn caption(&mut self, index: usize) {
        let maximized = is_maximized(self.hwnd);
        // The dots read red / green / blue from the left: close, maximise,
        // minimise — the macOS meanings, with blue standing in for yellow.
        //
        // Post rather than calling `ShowWindow` / `DestroyWindow` synchronously:
        // `caption` runs inside `with_app_cell`'s `RefCell<App>` borrow, so a
        // synchronous `ShowWindow(SW_MAXIMIZE)` re-enters `proc` with
        // `WM_GETMINMAXINFO` / `WM_NCCALCSIZE` / `WM_SIZE` while the borrow is
        // still held and those messages would be silently dropped.
        match index {
            0 => {
                // SAFETY: Posting WM_CLOSE to our own live window.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            1 => {
                let cmd = if maximized { SC_RESTORE } else { SC_MAXIMIZE } as usize;
                // SAFETY: Posting WM_SYSCOMMAND to our own live window.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(cmd), LPARAM(0));
                }
            }
            _ => {
                // SAFETY: Posting WM_SYSCOMMAND(SC_MINIMIZE) to our own live window.
                unsafe {
                    let _ = PostMessageW(
                        Some(self.hwnd),
                        WM_SYSCOMMAND,
                        WPARAM(SC_MINIMIZE as usize),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    fn key(&mut self, key: u32, control: bool) -> bool {
        if self.organize_preview.is_some() {
            // 模态预览浮层吞掉所有按键，防止 Delete/Ctrl+V 等作用于背后文件。
            match key {
                0x1B => {
                    self.organize_preview = None;
                    self.dirty = true;
                }
                0x0D => self.apply_organize_preview(),
                0x26 => self.scroll_preview(-1),
                0x28 => self.scroll_preview(1),
                0x21 => {
                    let page = view::organize_visible_rows(self.height) as isize;
                    self.scroll_preview(-page);
                }
                0x22 => {
                    let page = view::organize_visible_rows(self.height) as isize;
                    self.scroll_preview(page);
                }
                _ => {}
            }
            return true;
        }
        if key == 0x1B && self.menu.as_ref().is_some_and(|state| state.submenu.is_some()) {
            // One Escape closes the panel that is out, not the whole menu.
            self.close_submenu();
            return true;
        }
        if key == 0x1B && (self.menu.is_some() || self.ask.is_some()) {
            self.menu = None;
            self.ask = None;
            self.pending = None;
            self.dirty = true;
            return true;
        }
        if self.ask.is_some() {
            // The dialog owns the keyboard: Enter presses the default button —
            // the last one, which is the one that acts — and Escape backed out
            // above. Anything else is swallowed so the list does not react
            // behind the dimming.
            let last = self
                .ask
                .as_ref()
                .map_or(0, |ask| ask.buttons.len().saturating_sub(1));
            if key == 0x0D {
                self.answer(last);
            }
            return true;
        }
        if self.menu.is_some() {
            match key {
                0x26 => self.step_menu(-1),
                0x28 => self.step_menu(1),
                0x0D => self.enter_menu(),
                // Right opens the panel under the highlight, left puts it away.
                0x27 => self.enter_menu(),
                0x25 => self.close_submenu(),
                _ => {}
            }
            return true;
        }
        if self.path_edit.is_some() {
            match key {
                0x1B => {
                    self.cancel_path_edit();
                    return true;
                }
                0x0D => {
                    self.commit_path();
                    return true;
                }
                _ => return self.rename_key(key, control),
            }
        }
        // Ctrl+L: the path bar takes the keyboard, with the live path in it.
        if control && key == 0x4C {
            self.begin_path_edit();
            return true;
        }
        if self.renaming.is_some() {
            match key {
                0x1B => {
                    self.cancel_rename();
                    return true;
                }
                0x0D => {
                    self.commit_rename();
                    return true;
                }
                _ => return self.rename_key(key, control),
            }
        }
        // The bin holds records, not a folder: there is nothing there to rename
        // or to paste into. Its own verbs are restore and delete, both of which
        // are in its menu.
        if self.is_bin() && (key == 0x71 || (control && matches!(key, 0x56 | 0x58))) {
            return true;
        }
        if self.searching {
            match key {
                // Escape empties the box and drops the filter; the second
                // Escape just takes the keyboard away.
                0x1B => {
                    self.query.clear();
                    self.searching = false;
                    self.refilter();
                    return true;
                }
                0x08 => {
                    if self.query.pop().is_some() {
                        self.refilter();
                    }
                    return true;
                }
                // Enter keeps the filter and hands the keys back to the list,
                // so arrows and Delete work on what the search found.
                0x0D => {
                    self.searching = false;
                    self.dirty = true;
                    return true;
                }
                // Everything else is swallowed: the box owns the keys while it
                // has them.
                _ => return true,
            }
        }
        let count = self.entries.len();
        // Arrows step by a row, and a row in the grid is `CELLS` items wide:
        // down has to keep the icon under the one above it, not walk the
        // alphabet sideways.
        let grid = self.view == View::Grid;
        let stride = if grid { CELL } else { ROW };
        let page = (self.layout().list_rect().height / stride).floor().max(1.0) as isize;
        let across = if grid { CELLS as isize } else { 1 };
        let shift = shift_down();
        let alt = alt_down();
        if alt && !control {
            match key {
                0x25 => {
                    self.go(-1);
                    self.dirty = true;
                    return true;
                }
                0x27 => {
                    self.go(1);
                    self.dirty = true;
                    return true;
                }
                _ => {}
            }
        }
        match key {
            0x26 => self.move_selection(-across, shift),
            0x28 => self.move_selection(across, shift),
            0x21 => self.move_selection(-page * across, shift),
            0x22 => self.move_selection(page * across, shift),
            // Left and right walk the levels in column view, the way Finder
            // does; in the grid they are the row's own axis.
            0x25 if self.view == View::Column => self.up(),
            0x27 if self.view == View::Column => {
                if let Some(index) = self.selection.focus() {
                    self.activate(index);
                }
            }
            0x25 if grid => self.move_selection(-1, shift),
            0x27 if grid => self.move_selection(1, shift),
            0x24 => {
                self.selection.clear();
                if count > 0 {
                    self.selection.single(0);
                    self.reveal_row(0);
                }
                self.prepare();
            }
            0x23 => {
                self.selection.clear();
                if count > 0 {
                    self.selection.single(count - 1);
                    self.reveal_row(count - 1);
                }
                self.prepare();
            }
            0x0D => {
                if let Some(index) = self.selection.focus() {
                    self.activate(index);
                }
            }
            0x08 => self.up(),
            0x2E => self.ask_delete(),
            0x71 => self.begin_rename(),
            0x74 => self.reload(),
            0x1B => {
                if quicklook::is_open() {
                    quicklook::close();
                } else if !self.cut_paths.is_empty() {
                    let _ = file_actions::clipboard_clear_if_cut();
                    self.cut_paths.clear();
                    self.selection.clear();
                    self.dirty = true;
                } else {
                    self.selection.clear();
                    self.dirty = true;
                }
            }
            0x20 => self.toggle_preview(),
            0x41 if control => {
                self.selection.select_all(count);
                self.prepare();
            }
            // Finder's tab shortcuts: ⌘T opens one, ⌘W closes it.
            0x54 if control => self.new_tab(),
            0x57 if control => self.close_tab(self.active),
            0x46 if control => {
                self.searching = true;
                self.renaming = None;
                self.dirty = true;
            }
            0x43 if control && shift => self.copy_selected_paths(),
            0x4E if control && shift => self.new_folder(),
            0x48 if control => self.toggle_hidden_files(),
            0x43 if control => self.copy(false),
            0x58 if control => self.copy(true),
            0x56 if control => self.paste(),
            0x5A if control && !shift => self.undo_last(),
            _ => return false,
        }
        self.dirty = true;
        true
    }

    fn move_selection(&mut self, delta: isize, extend: bool) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        if let Some(index) = self.selection.move_by(delta, count, extend) {
            self.reveal_row(index);
        }
        self.prepare();
    }

    // -----------------------------------------------------------------------
    // Window plumbing
    // -----------------------------------------------------------------------

    fn sync_size(&mut self) -> Result<()> {
        if unsafe { IsIconic(self.hwnd).as_bool() } {
            return Ok(());
        }
        self.scale = scale_of(self.hwnd);
        let (width, height) = client_size(self.hwnd, self.scale);
        if width <= 0.0 || height <= 0.0 {
            return Ok(());
        }
        let px_w = (width * self.scale).round().max(1.0) as u32;
        let px_h = (height * self.scale).round().max(1.0) as u32;
        if (width, height) == (self.width, self.height)
            && self.canvas.scale() == self.scale
            && self.canvas.width() == px_w
            && self.canvas.height() == px_h
        {
            return Ok(());
        }
        self.width = width;
        self.height = height;
        self.canvas.set_scale(self.scale);
        let rebuilt = self.canvas.resize(&self.device, px_w, px_h)?;
        if rebuilt && let Some(visual) = &self.visual {
            let brush = self.canvas.brush(&self.device)?;
            visual.SetBrush(&brush)?;
        }
        let pixels = Vector2 {
            X: px_w as f32,
            Y: px_h as f32,
        };
        if let Some(visual) = &self.visual {
            visual.SetSize(pixels)?;
        }
        if let Some(root) = &self.root {
            root.SetSize(pixels)?;
        }
        if let Some(frost) = &self.frost {
            frost.SetSize(pixels)?;
        }
        self.sync_scroll();
        self.refresh_sidebar();
        self.prepare();
        self.dirty = true;
        Ok(())
    }

    fn draw(&self) -> Result<()> {
        let layout = self.layout();
        let notice = if self.texts.notice_title.is_empty() {
            None
        } else {
            Some((
                self.texts.notice_title.as_str(),
                self.texts.notice_detail.as_str(),
            ))
        };
        // The dialog's answers, as the paint side wants them: labels and a
        // tone, in the same order the hit test counts them.
        let buttons: Vec<AskButtonScene> = self
            .ask
            .as_ref()
            .map(|ask| {
                ask.buttons
                    .iter()
                    .map(|button| AskButtonScene {
                        label: button.label,
                        tone: button.tone,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut scene = Scene {
            layout,
            theme: self.theme,
            glass: self.glass,
            tabs: &self.tab_titles,
            active: self.active,
            dragging: self
                .tab_drag
                .as_ref()
                .filter(|drag| drag.out)
                .map(|drag| drag.index),
            entries: &self.entries,
            columns: &self.columns,
            bin: self.is_bin(),
            offset: self.scroll.offset(),
            selected: &self.selection,
            hover: self.hover,
            band: self.band_on_screen(),
            sidebar: &self.sidebar,
            crumbs: &self.crumbs,
            crumb_spans: &self.crumb_spans,
            sort: self.sort,
            ascending: self.ascending,
            status_left: &self.texts.left,
            path_edit: self.path_edit.as_ref().map(|state| crate::view::PathEdit {
                text: &state.text,
                caret: state.caret,
                selection: Self::selected(state),
                composition: &state.composition,
            }),
            status_right: &self.texts.right,
            thumbs: &self.thumbs,
            cut_paths: &self.cut_paths,
            query: self.query.as_str(),
            searching: self.searching,
            menu: self.menu.as_ref().map(|state| MenuScene {
                menu: &state.menu,
                metrics: state.metrics,
                layout: &state.layout,
                at: state.at,
                hovered: state.hovered,
                glass: None,
            }),
            submenu: self.menu.as_ref().and_then(|state| {
                state.submenu.as_ref().map(|panel| MenuScene {
                    menu: &panel.menu,
                    metrics: state.metrics,
                    layout: &panel.layout,
                    at: panel.at,
                    hovered: panel.hovered,
                    glass: None,
                })
            }),
            ask: self.ask.as_ref().map(|ask| AskScene {
                title: ask.title,
                body: &ask.body,
                buttons: &buttons,
                hover: match self.hover {
                    Hover::Ask(slot) => Some(slot),
                    _ => None,
                },
            }),
            organize_preview: self.organize_preview.as_ref().map(|p| {
                let rows = p
                    .items
                    .iter()
                    .map(|r| {
                        let old_name = r
                            .old_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| r.old_path.to_string_lossy().into_owned());
                        let new_base = r
                            .new_path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| r.new_path.to_string_lossy().into_owned());
                        let new_name = if r.new_path.parent() != r.old_path.parent() {
                            let sub = r
                                .new_path
                                .parent()
                                .and_then(|d| d.file_name())
                                .map(|s| format!("{}/", s.to_string_lossy()))
                                .unwrap_or_default();
                            format!("{sub}{new_base}")
                        } else {
                            new_base
                        };
                        let source_label = match r.source.as_str() {
                            "invoice" => "电子发票",
                            "ai" => "AI 语义",
                            _ => "本地规则",
                        };
                        view::OrganizeRowScene {
                            old_name,
                            new_name,
                            reason: r.reason.clone(),
                            source_label: source_label.to_owned(),
                            checked: r.checked,
                        }
                    })
                    .collect();
                view::OrganizePreviewScene {
                    rows,
                    scroll: p.scroll,
                    hover: self.hover,
                }
            }),
            drop: self.drop_hint.as_ref().map(|hint| crate::view::DropScene {
                name: &hint.name,
                copy: hint.copy,
                at: hint.at,
            }),
            rename: self.renaming.as_ref().map(|state| Rename {
                index: state.index,
                text: &state.text,
                caret: state.caret,
                selection: Self::selected(state),
                composition: &state.composition,
            }),
            inspector: self.inspect.as_ref().map(|info| Inspector {
                path: &info.path,
                name: &info.name,
                detail: &info.detail,
                date: &info.date,
                type_text: &info.type_text,
                size: &info.size,
                place: &info.place,
                kind: info.kind,
                path_copied: self
                    .path_copied_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(COPY_FEEDBACK_MS as u64)),
            }),
            failed: self.failure.is_some(),
            notice,
        };
        if let Some(index) = self.selection.focus() {
            let _ = quicklook::follow(self.preview_anchor(index));
        }
        // The merged bottom status bar now sits directly on the window's
        // native DWM `CreateHostBackdropBrush` chrome (same as sidebar/toolbar),
        // so zero GPU→CPU readback / CPU blur is needed per frame.
        // The glass: the window as it is behind each panel, blurred. Rendered
        // through the same scene with the menus left out, once per opening —
        // per frame would be one extra window render per mouse move.
        let mut menu_picture = self.menu_picture.borrow_mut().take();
        let mut submenu_picture = self.submenu_picture.borrow_mut().take();
        if scene.menu.is_some() && menu_picture.is_none() {
            if let Some(panel) = &scene.menu {
                menu_picture = capture_glass(
                    &self.device,
                    &scene,
                    panel_layout(panel),
                    panel.metrics.radius_panel,
                    self.scale,
                );
            }
        }
        if scene.submenu.is_some() && submenu_picture.is_none() {
            if let Some(panel) = &scene.submenu {
                submenu_picture = capture_glass(
                    &self.device,
                    &scene,
                    panel_layout(panel),
                    panel.metrics.radius_panel,
                    self.scale,
                );
            }
        }
        if let Some(menu) = scene.menu.as_mut() {
            menu.glass = menu_picture.as_ref().map(|picture| &picture.glass);
        }
        if let Some(panel) = scene.submenu.as_mut() {
            panel.glass = submenu_picture.as_ref().map(|picture| &picture.glass);
        }
        let started = std::time::Instant::now();
        let painted = self
            .canvas
            .draw(&self.device, |canvas| view::paint(canvas, &scene));
        *self.menu_picture.borrow_mut() = menu_picture;
        *self.submenu_picture.borrow_mut() = submenu_picture;
        // A frame that takes longer than a display's budget is what a customer
        // feels as a slow window; the probe keeps that measurable.
        if *FRAME_PROBE {
            let ms = started.elapsed().as_secs_f32() * 1000.0;
            if ms > 8.0 {
                quicklook::note(&format!(
                    "marco {ms:.1} ms · {} filas · {} columnas",
                    self.entries.len(),
                    self.columns.len()
                ));
            }
        }
        painted
    }

    fn message(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_NCCALCSIZE => {
                // The client area is the whole window: every pixel is ours, and
                // the caption is drawn, not hosted.
                (w.0 != 0).then_some(LRESULT(0))
            }
            WM_NCHITTEST => {
                let point = self.to_client(l);
                let edge = resize_edge(self.width, self.height, point);
                if let Some(hit) = edge {
                    return Some(LRESULT(hit as isize));
                }
                if point.1 < TITLE && !self.hits_title_control(point) {
                    return Some(LRESULT(HTCAPTION as isize));
                }
                Some(LRESULT(HTCLIENT as isize))
            }
            // Nothing here hosts a control, so a window left to its class
            // cursor shows the arrow over everything — the path field, the
            // buttons, the sidebar alike — until some other window sets one.
            // Only the client area is answered: the frame's own resize cursors
            // are Windows' and must keep coming from `WM_NCHITTEST`.
            WM_SETCURSOR if (l.0 as u32 & 0xFFFF) == HTCLIENT as u32 => {
                let mut at = POINT::default();
                // SAFETY: `at` is a local the call fills; the handle is ours.
                let hovered = unsafe { GetCursorPos(&raw mut at) }.is_ok() && unsafe {
                    ScreenToClient(self.hwnd, &raw mut at)
                }
                .as_bool();
                if hovered {
                    let dip = (at.x as f32 / self.scale, at.y as f32 / self.scale);
                    // SAFETY: the stock cursors are owned by Windows.
                    if let Ok(cursor) = unsafe { LoadCursorW(None, self.cursor_at(dip)) } {
                        unsafe { SetCursor(Some(cursor)) };
                    }
                }
                Some(LRESULT(1))
            }
            WM_GETMINMAXINFO => {
                // A frameless maximised window would otherwise cover the task
                // bar; this pins it to the monitor's work area.
                let info = l.0 as *mut MINMAXINFO;
                if info.is_null() {
                    return None;
                }
                // SAFETY: the pointer is the one Windows supplied for this
                // message, and it is writable for its duration.
                unsafe {
                    let mut monitor = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let handle = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                    if GetMonitorInfoW(handle, &raw mut monitor).as_bool() {
                        let work = monitor.rcWork;
                        let full = monitor.rcMonitor;
                        (*info).ptMaxPosition.x = work.left - full.left;
                        (*info).ptMaxPosition.y = work.top - full.top;
                        (*info).ptMaxSize.x = work.right - work.left;
                        (*info).ptMaxSize.y = work.bottom - work.top;
                    }
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                // Apply the OS-suggested monitor rect before resizing our surface.
                if l.0 != 0 {
                    // SAFETY: Windows passes a valid `*const RECT` in `lParam`.
                    let suggested = unsafe { &*(l.0 as *const RECT) };
                    unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            suggested.left,
                            suggested.top,
                            suggested.right - suggested.left,
                            suggested.bottom - suggested.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                let _ = self.sync_size();
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                let next_appearance = match std::env::var("WINOVA_FILEMAN_DARK").as_deref() {
                    Ok("1") => muelle_ui::Appearance::Dark,
                    Ok("0") => muelle_ui::Appearance::Light,
                    _ if muelle_shell::darkmode::is_dark() => muelle_ui::Appearance::Dark,
                    _ => muelle_ui::Appearance::Light,
                };
                if self.theme.appearance != next_appearance {
                    self.theme = Theme::window_for(
                        next_appearance,
                        muelle_canvas::Color::from_rgba8(0x2F, 0x6F, 0xE0, 255),
                    );
                    self.content_rev = self.content_rev.wrapping_add(1);
                    self.dirty = true;
                }
                None
            }
            WM_CAPTURECHANGED => {
                self.drag = None;
                self.band = None;
                self.path_drag = None;
                self.rename_drag = None;
                self.tab_drag = None;
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_SIZE => {
                if w.0 != SIZE_MINIMIZED as usize {
                    let _ = self.sync_size();
                }
                None
            }
            WM_MOUSEMOVE => {
                let point = self.point(l);
                self.pointer = point;
                // Ask for one leave message; otherwise hover states outlive the
                // pointer.
                // SAFETY: the struct is a local the call reads and fills.
                unsafe {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&raw mut track);
                }
                if self.menu.is_some() {
                    self.menu_mouse_move(point);
                    return Some(LRESULT(0));
                }
                if let Some(anchor) = self.path_drag {
                    let at = self.path_caret_at(point.0);
                    if let Some(state) = self.path_edit.as_mut() {
                        state.caret = at;
                        state.selection = (anchor != at).then_some((anchor.min(at), anchor.max(at)));
                        self.dirty = true;
                    }
                    return Some(LRESULT(0));
                }
                if let Some(anchor) = self.rename_drag {
                    if let Some(at) = self.rename_caret_at(point.0)
                        && let Some(state) = self.renaming.as_mut()
                    {
                        state.caret = at;
                        state.anchor = Some(anchor);
                        state.selection = (anchor != at).then_some((anchor.min(at), anchor.max(at)));
                        self.dirty = true;
                    }
                    return Some(LRESULT(0));
                }
                if let Some((start, _)) = self.band {
                    self.band = Some((start, point));
                    let band = muelle_files_view::band_rect(start, point);
                    let hits = self.band_indices(band);
                    let mut next = self.band_base.clone();
                    next.extend(hits);
                    next.sort_unstable();
                    next.dedup();
                    self.selection.replace(next);
                    self.dirty = true;
                    // A band is recomputed from the pointer, not chased: while
                    // it is open it is the only thing the move means.
                    return Some(LRESULT(0));
                }
                // A tab pulled far enough from the strip is no longer a click:
                // the strip stops drawing it and the release opens a window.
                // The threshold is the pointer's own travel, so a shaky hand on
                // a tab still reads as the click it was.
                if let Some(drag) = self.tab_drag.as_mut() {
                    if !drag.out {
                        let moved = (point.0 - drag.start.0)
                            .abs()
                            .max((point.1 - drag.start.1).abs());
                        if moved >= TAB_DETACH {
                            drag.out = true;
                            self.hover = Hover::None;
                            self.dirty = true;
                        }
                    }
                    return Some(LRESULT(0));
                }
                // A press on a row, moved past the threshold, becomes an OLE
                // drag out. The paths are handed to the message loop through
                // `drag_request`; it starts `DoDragDrop` as soon as this
                // handler returns, which is the same context a native list
                // view starts its drag in — button still down, capture ours.
                if let Some((paths, start)) = self.drag.take() {
                    let moved = (point.0 - start.0).abs().max((point.1 - start.1).abs());
                    if moved >= DRAG_START {
                        // SAFETY: the capture was taken on press; OLE takes its
                        // own for the loop that follows.
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                        self.drag_request = Some(paths);
                        return Some(LRESULT(0));
                    }
                    self.drag = Some((paths, start));
                }
                let hover = self.hover_at(point);
                if hover != self.hover {
                    self.hover = hover;
                    self.dirty = true;
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                if self.hover != Hover::None {
                    self.hover = Hover::None;
                    self.dirty = true;
                }
                Some(LRESULT(0))
            }
            WM_IME_STARTCOMPOSITION => {
                if let Some(state) = self.renaming.as_mut().or(self.path_edit.as_mut()) {
                    state.composing = true;
                    state.composition.clear();
                    self.move_composition();
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_IME_COMPOSITION => {
                if self.renaming.is_some() || self.path_edit.is_some() {
                    self.ime_composition(l.0 as u32);
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_IME_ENDCOMPOSITION => {
                if let Some(state) = self.renaming.as_mut().or(self.path_edit.as_mut()) {
                    state.composing = false;
                    state.composition.clear();
                    self.dirty = true;
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_LBUTTONDOWN => {
                let point = self.point(l);
                self.press(point);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                self.drag = None;
                self.path_drag = None;
                self.rename_drag = None;
                // The tab left the strip: it becomes a window where it was let
                // go, and this one loses it (the last tab takes the window).
                // Nothing below may run — `detach_tab` may destroy this window.
                if let Some(tab) = self.tab_drag.take()
                    && tab.out
                {
                    let point = self.point(l);
                    self.detach_tab(tab.index, point);
                    return Some(LRESULT(0));
                }
                if self.band.take().is_some() {
                    self.band_base.clear();
                    self.prepare();
                }
                // SAFETY: ends the capture taken on press; harmless when the
                // press never took one.
                unsafe {
                    let _ = ReleaseCapture();
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONDOWN => {
                let point = self.point(l);
                self.press_right(point);
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                let point = self.point(l);
                if self.renaming.is_some() {
                    let inside = self.renaming.as_ref().is_some_and(|state| {
                        view::rename_editor(self.layout(), state.index, self.scroll.offset())
                            .is_some_and(|(editor, _)| editor.contains(point))
                    });
                    if inside {
                        let at = self.rename_caret_at(point.0).unwrap_or(0);
                        if let Some(state) = self.renaming.as_mut()
                            && let Some((start, end)) = word_range_at(&state.text, at)
                        {
                            state.selection = Some((start, end));
                            state.anchor = Some(start);
                            state.caret = end;
                            self.dirty = true;
                        }
                        return Some(LRESULT(0));
                    }
                }
                if self.path_edit.is_some() && self.layout().path_field_rect().contains(point) {
                    if let Some(state) = self.path_edit.as_mut() {
                        let count = state.text.chars().count();
                        state.selection = (count > 0).then_some((0, count));
                        state.caret = count;
                        self.dirty = true;
                    }
                    return Some(LRESULT(0));
                }
                if let Hover::Row(index) | Hover::Cell(index) = self.hover_at(point) {
                    self.activate(index);
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let notch = wheel_delta(w) as f32 / 120.0;
                if self.organize_preview.is_some() {
                    self.scroll_preview(-(notch * 3.0) as isize);
                    return Some(LRESULT(0));
                }
                let stride = if self.view == View::Grid { CELL } else { ROW };
                self.scroll.wheel(-notch * stride * 3.0);
                self.request_thumbs();
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_APP_THUMB => {
                while let Ok((path, image)) = self.thumb_results.try_recv() {
                    self.thumb_pending.remove(&path);
                    if let Some(image) = image {
                        self.thumbs.insert(path, image);
                    }
                }
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_APP_EXTENSIONS => {
                let mut landed = false;
                while let Ok((path, rows)) = self.extension_results.try_recv() {
                    self.extension_pending.remove(&path);
                    self.extensions.insert(path, rows);
                    landed = true;
                }
                if landed {
                    self.refresh_menu_rows();
                }
                Some(LRESULT(0))
            }
            WM_APP_SIDEWORK => {
                self.on_sidework();
                Some(LRESULT(0))
            }
            WM_APP_SEARCH => {
                while let Ok((seq, query, rows)) = self.search_results.try_recv() {
                    // An answer for a query that has since changed is history,
                    // not a result: merging it would put last keystroke's rows
                    // under this one's list.
                    if seq == self.search_seq && query == self.query {
                        self.merge_search_results(rows);
                    }
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let control = control_down();
                if self.key(w.0 as u32, control) {
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_PASTE | WM_COPY | WM_CUT => {
                let key = match msg {
                    WM_PASTE => 0x56,
                    WM_COPY => 0x43,
                    _ => 0x58,
                };
                if self.path_edit.is_some() {
                    self.text_chord(key, false);
                } else if self.renaming.is_some() {
                    self.text_chord(key, true);
                }
                Some(LRESULT(0))
            }
            WM_CHAR => {
                let code = w.0 as u32;
                // While the IME composes, its WM_CHARs echo the pinyin; the
                // real text arrives later as GCS_RESULTSTR. Inserting both is
                // how a rename ended up as "jginhao 你好".
                let composing = self
                    .renaming
                    .as_ref()
                    .or(self.path_edit.as_ref())
                    .is_some_and(|state| state.composing);
                let editing = self.renaming.is_some() || self.path_edit.is_some();
                if editing && !composing && code >= 0x20 && code != 0x7F {
                    if let Some(ch) = char::from_u32(code) {
                        self.type_in_rename(ch);
                    }
                    return Some(LRESULT(0));
                }
                if self.searching && code >= 0x20 && code != 0x7F {
                    if let Some(ch) = char::from_u32(code) {
                        self.type_in_search(ch);
                    }
                    return Some(LRESULT(0));
                }
                None
            }
            WM_ACTIVATE => {
                if w.0 as u32 != WA_INACTIVE {
                    self.activated = true;
                }
                if w.0 as u32 == WA_INACTIVE && quicklook::is_open() {
                    quicklook::close();
                }
                if w.0 as u32 == WA_INACTIVE && self.hover != Hover::None {
                    self.hover = Hover::None;
                    self.dirty = true;
                }
                None
            }
            WM_CLOSE => {
                // SAFETY: destroying this window ends the loop.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                };
                Some(LRESULT(0))
            }
            watch::CHANGED => {
                // Coalesce a burst: copying a folder posts one message per file.
                // SAFETY: our own window; re-setting the timer pushes it back.
                unsafe {
                    SetTimer(Some(self.hwnd), WATCH_TIMER, WATCH_DELAY_MS, None);
                }
                Some(LRESULT(0))
            }
            timer if timer == 0x0113 && w.0 == WATCH_TIMER => {
                // SAFETY: our own window and timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), WATCH_TIMER);
                }
                self.reload();
                Some(LRESULT(0))
            }
            timer if timer == 0x0113 && w.0 == FOREGROUND_TIMER => {
                // SAFETY: our own window and timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), FOREGROUND_TIMER);
                }
                reclaim_foreground(self.hwnd, self.activated);
                Some(LRESULT(0))
            }
            timer if timer == 0x0113 && w.0 == COPY_FEEDBACK_TIMER => {
                // SAFETY: our own window and timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), COPY_FEEDBACK_TIMER);
                }
                self.path_copied_at = None;
                self.dirty = true;
                Some(LRESULT(0))
            }
            ready if ready == quicklook::ready_message() => {
                let _ = quicklook::flush();
                Some(LRESULT(0))
            }
            0x031D /* WM_CLIPBOARDUPDATE */ => {
                self.sync_cut_paths();
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                // SAFETY: balances `AddClipboardFormatListener` on creation.
                unsafe {
                    let _ = windows::Win32::System::DataExchange::RemoveClipboardFormatListener(
                        self.hwnd,
                    );
                }
                // The window is going away: keep each folder's view, sort and
                // scroll for the next time it is opened.
                self.remember_place();
                self.places.save();
                // SAFETY: posts the WM_QUIT the loop reads.
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// True when a press at `point` belongs to a control inside the title bar
    /// rather than to the window's drag area.
    fn hits_title_control(&self, point: (f32, f32)) -> bool {
        let layout = self.layout();
        (0..self.tabs.len()).any(|index| layout.tab(index).contains(point))
            || layout.plus().contains(point)
            || layout.sort_button().contains(point)
            || layout.inspector_button().contains(point)
            || (0..3).any(|index| layout.caption(index).contains(point))
    }

    /// A pointer message's position, in DIPs.
    ///
    /// `WM_MOUSEMOVE` and the button messages already carry client coordinates —
    /// running `ScreenToClient` on them would subtract the window's own origin a
    /// second time, which is why a click used to land 120 px left and 80 px up
    /// from the pointer. Only `WM_NCHITTEST` speaks screen space, and it does its
    /// own conversion.
    fn point(&self, l: LPARAM) -> (f32, f32) {
        (
            f32::from(low(l)) / self.scale,
            f32::from(high(l)) / self.scale,
        )
    }

    /// A screen-space point (as an OLE drag reports it), in DIPs.
    fn client_of(&self, point: POINTL) -> (f32, f32) {
        let mut spot = POINT {
            x: point.x,
            y: point.y,
        };
        // SAFETY: `spot` is a valid in-out parameter for a live window.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut spot);
        }
        (spot.x as f32 / self.scale, spot.y as f32 / self.scale)
    }

    /// A screen-space point (as `WM_NCHITTEST` reports it), in DIPs.
    fn to_client(&self, l: LPARAM) -> (f32, f32) {
        let mut point = POINT {
            x: low(l) as i32,
            y: high(l) as i32,
        };
        // SAFETY: `point` is a valid in-out parameter for a live window.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut point);
        }
        (point.x as f32 / self.scale, point.y as f32 / self.scale)
    }
}

// ---------------------------------------------------------------------------
// Drops from other applications
// ---------------------------------------------------------------------------

/// The window's drop target: files dragged in from Explorer land in the folder
/// being shown. Ctrl forces a copy, Alt forces a move, and without a modifier
/// the shell's own rule decides — move within a volume, copy across volumes.
#[implement(IDropTarget)]
struct FolderDrop {
    hwnd: isize,
    files: RefCell<Vec<String>>,
}

impl FolderDrop {
    /// Safely borrows the window's `RefCell<App>` without risking `&mut App`
    /// aliasing UB during nested OLE/Win32 message pumps.
    fn with_app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        let hwnd = HWND(self.hwnd as *mut _);
        with_app_cell(hwnd, f)
    }
}

fn answer(effect: *mut DROPEFFECT, chosen: DROPEFFECT) {
    if effect.is_null() {
        return;
    }
    // SAFETY: OLE passes a valid pointer holding the allowed effects.
    unsafe { *effect = DROPEFFECT((*effect).0 & chosen.0) };
}

/// Reads the paths an incoming `CF_HDROP` carries.
fn dropped_files(data: &IDataObject) -> Vec<String> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: The medium is released after reading; each buffer is sized from
    // the length `DragQueryFileW` reports.
    unsafe {
        let Ok(mut medium) = data.GetData(&format) else {
            return Vec::new();
        };
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let files = (0..count)
            .map(|index| {
                let len = DragQueryFileW(drop, index, None) as usize;
                let mut buffer = vec![0u16; len + 1];
                DragQueryFileW(drop, index, Some(&mut buffer));
                String::from_utf16_lossy(&buffer[..len])
            })
            .collect();
        ReleaseStgMedium(&mut medium);
        files
    }
}

impl IDropTarget_Impl for FolderDrop_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let files = data.ok().map(dropped_files).unwrap_or_default();
        *self.files.borrow_mut() = files;
        answer(effect, DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0));
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // The hint is what tells a person whether this drag is about to move
        // their files or copy them; the volume rule alone is invisible.
        self.with_app(|app| {
            let at = app.client_of(*point);
            let source = self.files.borrow().first().map(PathBuf::from);
            app.hover_drop(at, keys, source);
        });
        // One effect, not both: the cursor badge has to agree with the chip.
        answer(
            effect,
            if keys & MK_CONTROL == MK_CONTROL {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0)
            },
        );
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.files.borrow_mut().clear();
        self.with_app(|app| {
            app.clear_drop_hint();
        });
        Ok(())
    }

    fn Drop(
        &self,
        _data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let files = std::mem::take(&mut *self.files.borrow_mut());
        answer(effect, DROPEFFECT_COPY);
        self.with_app(|app| {
            let at = app.client_of(*point);
            app.clear_drop_hint();
            if files.is_empty() {
                return;
            }
            let paths: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
            app.drop_in(&paths, keys, at);
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Shell operations
// ---------------------------------------------------------------------------

/// Reads one composition string (the in-flight text or the commit) from the
/// IME context.
///
/// # Safety
/// `context` must be a live context from `ImmGetContext`.
unsafe fn composition_string(context: HIMC, kind: IME_COMPOSITION_STRING) -> String {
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

/// Copies, moves or recycles a set of paths with the shell doing the work.
///
/// Handing it to `SHFileOperationW` is what makes a delete land in the recycle
/// bin, a move keep its undo entry, and a copy report progress on a folder that
/// takes a minute — none of which a hand-written loop would get right.
fn transfer(hwnd: HWND, op: u32, from: &[PathBuf], to: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    let mut source: Vec<u16> = Vec::new();
    for path in from {
        source.extend(path.as_os_str().encode_wide());
        source.push(0);
    }
    source.push(0);
    let mut target: Vec<u16> = to.as_os_str().encode_wide().collect();
    target.push(0);
    target.push(0);

    let flags = FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0;
    let mut info = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: op,
        pFrom: PCWSTR(source.as_ptr()),
        pTo: PCWSTR(target.as_ptr()),
        fFlags: flags as u16,
        ..Default::default()
    };
    // SAFETY: both lists are double-NUL terminated and outlive the call, which
    // reads them synchronously.
    let rc = unsafe { SHFileOperationW(&raw mut info) };
    if rc != 0 {
        return Err(format!("文件操作失败（错误码 {rc:#x}）"));
    }
    Ok(())
}

/// True when `destination` already holds something with `source`'s name.
///
/// This is the whole of "would this paste overwrite something": a name taken in
/// the target folder is a clash, whatever kind of item is sitting there.
fn taken_at(destination: &Path, source: &Path) -> bool {
    source
        .file_name()
        .is_some_and(|name| destination.join(name).exists())
}

/// The name a person reads in a prompt: the last component, not the path.
fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The index's answer, kept to `folder` and everything under it.
///
/// The service has one query shape and no path scope, so the scope is applied
/// here. `C:\a` must not adopt `C:\abc`'s files, hence the separator check
/// rather than a bare prefix.
fn search_under(query: &str, folder: &Path) -> Vec<Entry> {
    let hits = muelle_shell::index_client::search(query, 800);
    let under = folder.to_string_lossy().to_lowercase();
    // A drive root already ends in a separator, and there is nothing after it
    // to compare: `G:\` has to adopt everything on G:, while `G:\Cod` must not
    // adopt `G:\Coding\`'s neighbours.
    let needs_separator = !under.ends_with('\\');
    let mut rows = Vec::new();
    for hit in hits {
        let path = hit.path.to_lowercase();
        if !path.starts_with(&under)
            || (needs_separator && path.as_bytes().get(under.len()) != Some(&b'\\'))
        {
            continue;
        }
        let name = hit.name().to_string();
        rows.push(Entry {
            kind: FileKind::of(&name, hit.is_dir),
            path: PathBuf::from(&hit.path),
            folder: hit.is_dir,
            hidden: false,
            size: std::fs::metadata(&hit.path)
                .map(|meta| meta.len())
                .unwrap_or(0),
            modified: None,
            name,
            origin: None,
        });
    }
    rows
}

/// Whether `path` is an archive Windows itself opens as a folder.
///
/// Same list as `muelle_shell::open`'s containers, and for the same reason:
/// the verb behind `.zip` is Explorer's compressed-folder handler, and there is
/// no Explorer here to run it. This window reads the archive itself.
fn is_container(path: &Path) -> bool {
    archive::is_archive(path)
}

/// Runs a shell call on a worker.
///
/// `ShellExecuteW` does the whole association dance inline, and a handler that
/// is cold, slow or unreachable blocks the caller. This window paints from its
/// UI thread, so a blocked UI thread is a window with no content at all. The
/// apartment is per worker: shell extensions may want one, and this thread has
/// none of its own.
fn spawn_shell(job: impl FnOnce() + Send + 'static) {
    let spawned = thread::Builder::new()
        .name("fileman-shell".into())
        .spawn(move || {
            // SAFETY: This thread owns the apartment it initializes and
            // balances it before it ends.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            job();
            if com.is_ok() {
                // SAFETY: matches the successful initialization above.
                unsafe { CoUninitialize() };
            }
        });
    if let Err(error) = spawned {
        eprintln!("fileman: no se pudo lanzar el hilo del shell: {error}");
    }
}

/// A path in `folder` that no existing item is using: "新建文件夹", then
/// "新建文件夹 (2)", and so on.
fn unique_path(folder: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut candidate = folder.join(format!("{stem}{extension}"));
    let mut index = 2;
    while candidate.exists() {
        candidate = folder.join(format!("{stem} ({index}){extension}"));
        index += 1;
    }
    candidate
}

/// Where a clashing paste lands under "keep both": the same stem, numbered
/// before the extension — "报告.docx" -> "报告 (2).docx", "资料" -> "资料 (2)".
///
/// Folders keep dotted names whole ("v1.0" -> "v1.0 (2)"), and multi-dot file
/// names split on the last dot ("archive.tar.gz" -> "archive.tar (2).gz"),
/// sharing the exact rule in `muelle-files-view` with the desktop.
fn unique_transfer_path(folder: &Path, source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    muelle_files_view::unique_path_in(folder, &name, source.is_dir())
}

// ---------------------------------------------------------------------------
// Window boilerplate
// ---------------------------------------------------------------------------

fn scale_of(hwnd: HWND) -> f32 {
    // SAFETY: the window is live and owned by this thread.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// The client area in logical pixels.
fn client_size(hwnd: HWND, scale: f32) -> (f32, f32) {
    let mut rect = RECT::default();
    // SAFETY: the window is live and `rect` is a valid out-pointer.
    unsafe {
        let _ = GetClientRect(hwnd, &mut rect);
    };
    (
        (rect.right - rect.left) as f32 / scale,
        (rect.bottom - rect.top) as f32 / scale,
    )
}

fn is_maximized(hwnd: HWND) -> bool {
    // SAFETY: the window is live; the call only reads its placement.
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd).as_bool() }
}

/// Which resize edge a press is on, if any.
fn resize_edge(width: f32, height: f32, point: (f32, f32)) -> Option<u32> {
    let (x, y) = point;
    let left = x < GRIP;
    let right = x > width - GRIP;
    let top = y < GRIP;
    let bottom = y > height - GRIP;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => return None,
    })
}

fn low(l: LPARAM) -> i16 {
    (l.0 as i32 & 0xffff) as i16
}

fn high(l: LPARAM) -> i16 {
    ((l.0 as i32 >> 16) & 0xffff) as i16
}

fn wheel_delta(w: WPARAM) -> i16 {
    ((w.0 >> 16) & 0xffff) as u16 as i16
}

fn key_down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: reads this thread's key state and touches nothing else.
    unsafe { (GetKeyState(key.0 as i32) as u16 & 0x8000) != 0 }
}

fn control_down() -> bool {
    key_down(VK_CONTROL)
}

fn shift_down() -> bool {
    key_down(VK_SHIFT)
}

fn alt_down() -> bool {
    key_down(VK_MENU)
}

fn modifiers() -> Modifiers {
    Modifiers {
        ctrl: control_down(),
        shift: shift_down(),
    }
}

/// The name a tab shows for a folder: its own name, or the root's drive.
/// One bin record as a row of the list.
///
/// The payload is the row's path: it is a real file, so the type column, the
/// size column and even the thumbnail all work unchanged. The name is the one
/// the item had before it went in the bin — `$R…` is a name the bin invented.
fn bin_entry(item: &BinItem) -> Entry {
    Entry {
        name: item.name.clone(),
        path: item.payload.clone(),
        folder: item.folder,
        hidden: false,
        size: item.size,
        modified: item.deleted,
        kind: FileKind::of(&item.name, item.folder),
        origin: Some(item.origin.clone()).filter(|origin| !origin.is_empty()),
    }
}

fn folder_title(directory: &Path) -> String {
    if recycle_bin::is_bin(&directory.to_string_lossy()) {
        return "回收站".into();
    }
    if model::is_recents(directory) {
        return "最近使用".into();
    }
    if model::is_inbox(directory) {
        return "暂存与大文件".into();
    }
    if archive::archive_of(directory).is_some() {
        return archive::file_name(directory);
    }
    directory
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| directory.display().to_string())
}

/// Whether two paths live on the same volume, which decides whether a drop
/// without a modifier means "move" or "copy".
fn same_volume(a: &Path, b: &Path) -> bool {
    let root = |path: &Path| {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix("\\") {
            // A UNC path is rooted at \\server\\share.
            let mut parts = rest.split('\\');
            return parts
                .next()
                .zip(parts.next())
                .map(|(server, share)| format!("\\{server}\\{share}"));
        }
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(letter), Some(':')) => Some(letter.to_ascii_uppercase().to_string()),
            _ => None,
        }
    };
    match (root(a), root(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn home_directory() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile);
    }
    PathBuf::from("C:\\")
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Marks a `WM_COPYDATA` that is our own reveal hand-off, not a stranger's.
const HANDOFF_MAGIC: usize = 0x5756;

/// `COPYDATASTRUCT`, spelled out here rather than imported: only its layout
/// matters to either side, and this shape is fixed in stone.
#[repr(C)]
struct CopyData {
    kind: usize,
    bytes: u32,
    data: *const std::ffi::c_void,
}

/// Where a new window's top-left corner goes.
///
/// `--at` wins: that is a tab dropped somewhere, and its window belongs under
/// the pointer. Otherwise the window steps down and right from the last one —
/// two windows opened from the dock must not land exactly on top of each
/// other — and wraps back to the top-left of the same monitor rather than
/// walking off the screen once the cascade has gone as far as it can.
fn window_origin(at: Option<(i32, i32)>, width: i32) -> (i32, i32) {
    const START: (i32, i32) = (120, 80);
    const STEP: i32 = 28;
    const WRAP: (i32, i32) = (60, 60);
    if let Some(point) = at {
        return point;
    }
    // SAFETY: read-only queries on a window of our own class, if any.
    unsafe {
        let Ok(existing) = FindWindowW(w!("MuelleFileman"), None) else {
            return START;
        };
        if existing.is_invalid() {
            return START;
        }
        if IsIconic(existing).as_bool() {
            return START;
        }
        let mut rect = RECT::default();
        if GetWindowRect(existing, &raw mut rect).is_err() {
            return START;
        }
        // Parked iconic/cloaked windows live at (-32000, -32000); never cascade
        // a brand-new Fileman window off-screen from a parked instance.
        if rect.left <= -16000 || rect.top <= -16000 {
            return START;
        }
        let point = (rect.left + STEP, rect.top + STEP);
        let monitor = MonitorFromWindow(existing, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
            let work = info.rcWork;
            if point.0 < work.left
                || point.1 < work.top
                || point.0 + width > work.right
                || point.1 + 120 > work.bottom
            {
                return (work.left + WRAP.0, work.top + WRAP.1);
            }
        }
        point
    }
}

/// Gives a running window the folder and entry it was asked to show.
///
/// Only a reveal comes here: another window with the same folder and no
/// highlight is not what "show me this file" asks for, and every "show in
/// folder" from a download manager used to leave another browser behind. An
/// ordinary start — the dock tile, a folder opened from the desktop, a tab
/// dragged out — builds its own window instead, the way Explorer does.
fn activate_existing(directory: &Path, select: Option<&str>) -> bool {
    // SAFETY: read-only lookup by class name; a missing window is `Err`.
    let Ok(existing) = (unsafe { FindWindowW(w!("MuelleFileman"), None) }) else {
        return false;
    };
    if existing.is_invalid() {
        return false;
    }
    // `path\nname`, so a name that contains a newline cannot be forged and a
    // missing name is simply an empty tail.
    let mut payload = directory.display().to_string();
    payload.push('\n');
    if let Some(name) = select {
        payload.push_str(name);
    }
    let message = CopyData {
        kind: HANDOFF_MAGIC,
        bytes: payload.len() as u32,
        data: payload.as_ptr().cast(),
    };
    // SAFETY: the struct and the string both outlive the call, and the
    // receiver copies what it needs before returning.
    unsafe {
        SendMessageW(
            existing,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM((&raw const message) as isize)),
        );
        if IsIconic(existing).as_bool() {
            let _ = ShowWindow(existing, SW_RESTORE);
        }
    }
    // The hand-off itself happens inside the window that already exists, and
    // that window does its own takeover; this covers the case where it does not
    // answer — a window that is hung still deserves to be looked at.
    take_foreground(existing);
    true
}

/// Puts this window in the foreground even when this process was started by a
/// background one.
///
/// A window opened from a search hit, a hooked `explorer.exe` or a shell verb
/// belongs to a process that does not own the foreground, and Windows refuses
/// a plain `SetForegroundWindow` from such a process: the window appears
/// without activation, so arrows go to whoever had the keyboard and the wheel
/// is only delivered if the system is set to scroll the window under the
/// pointer. Attaching to the foreground thread's input queue for the duration
/// of the call is the documented way around that, and `SwitchToThisWindow` is
/// the fallback for the queues Windows refuses to attach.
fn take_foreground(hwnd: HWND) {
    // SAFETY: reads of global state and foreground calls on our own window;
    // the input queues are detached again before returning.
    unsafe {
        let foreground = GetForegroundWindow();
        let owner = GetWindowThreadProcessId(foreground, None);
        let this = GetCurrentThreadId();
        if owner != 0 && owner != this {
            let _ = AttachThreadInput(this, owner, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(this, owner, false);
        } else {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
        SwitchToThisWindow(hwnd, true);
    }
}

/// Takes the foreground back when this window never got it in the first place.
///
/// The takeover at startup is one attempt, and it races the caller's own window
/// closing: the search panel is the active window, so hiding it a moment later
/// hands the keyboard to the next window in the z-order — possibly after this
/// one had already taken it. The result is a folder that is up, in front, and
/// deaf: nothing typed into it arrives, the arrows do nothing, which reads as
/// "it did not open properly".
///
/// `activated` is the whole guard. A window that has been activated and then
/// lost the keyboard lost it to something the user chose, and taking it back
/// would be the rudeness this is meant to fix. A window that has never been
/// activated was never really opened, so it is fair to ask once more.
fn reclaim_foreground(window: HWND, activated: bool) {
    // SAFETY: reads of global state and the same takeover used at startup.
    unsafe {
        if activated || IsIconic(window).as_bool() {
            return;
        }
        take_foreground(window);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Handle stateless frame geometry messages before `with_app_cell` so
    // nested/re-entrant Win32 resizes (maximize, snap, DPI) can never lose
    // frameless client sizing or work-area bounds to an active `RefCell` borrow.
    if msg == WM_NCCALCSIZE && w.0 != 0 {
        // When a `WS_THICKFRAME` frameless window maximizes, Windows inflates
        // its outer rect ~8px beyond the monitor work area so the invisible
        // sizing border hangs off-screen. Clamp the client rect back to
        // `rcWork` so no pixels of the tab bar or sidebar clip off-edge.
        if is_maximized(hwnd) {
            let params = l.0 as *mut NCCALCSIZE_PARAMS;
            if !params.is_null() {
                // SAFETY: `lParam` points to a writable `NCCALCSIZE_PARAMS` when `wParam != 0`.
                unsafe {
                    let mut monitor = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let handle = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    if GetMonitorInfoW(handle, &raw mut monitor).as_bool() {
                        (*params).rgrc[0] = monitor.rcWork;
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if msg == WM_GETMINMAXINFO {
        let info = l.0 as *mut MINMAXINFO;
        if !info.is_null() {
            // SAFETY: Windows supplies a valid writable `*mut MINMAXINFO` for
            // the duration of `WM_GETMINMAXINFO`.
            unsafe {
                let mut monitor = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let handle = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                if GetMonitorInfoW(handle, &raw mut monitor).as_bool() {
                    let work = monitor.rcWork;
                    let full = monitor.rcMonitor;
                    (*info).ptMaxPosition.x = work.left - full.left;
                    (*info).ptMaxPosition.y = work.top - full.top;
                    (*info).ptMaxSize.x = work.right - work.left;
                    (*info).ptMaxSize.y = work.bottom - work.top;
                }
            }
            return LRESULT(0);
        }
    }
    // Another start of the browser handing over what it was asked to show.
    if msg == WM_COPYDATA {
        // SAFETY: `WM_COPYDATA` guarantees the struct and its bytes are valid
        // for the duration of this call, and the sender copies nothing else.
        let handoff = unsafe { &*(l.0 as *const CopyData) };
        if handoff.kind == HANDOFF_MAGIC {
            // SAFETY: the same guarantee covers `bytes`, which `kind` marks.
            let bytes = unsafe {
                std::slice::from_raw_parts(handoff.data.cast::<u8>(), handoff.bytes as usize)
            };
            if let Ok(text) = std::str::from_utf8(bytes) {
                let (directory, select) = text.split_once('\n').unwrap_or((text, ""));
                let select = (!select.is_empty()).then_some(select);
                if with_app_cell(hwnd, |app| {
                    app.open_external(Path::new(directory), select);
                })
                .is_some()
                {
                    return LRESULT(0);
                }
            }
        }
        return LRESULT(0);
    }
    if let Some((result, pending)) = with_app_cell(hwnd, |app| {
        let result = app.message(msg, w, l);
        let pending = app.drag_request.take();
        (result, pending)
    }) {
        if let Some(paths) = pending {
            notify_file_shelf_drag(true);
            let refs: Vec<&std::path::Path> = paths.iter().map(|path| path.as_path()).collect();
            let _ = muelle_shell::dragdrop::drag_out(&refs);
            notify_file_shelf_drag(false);
            with_app_cell(hwnd, |app| app.reload());
            return LRESULT(0);
        }
        if let Some(result) = result {
            return result;
        }
    }
    // SAFETY: unhandled messages belong to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// Notifies Winova's Right-Edge File Dock (`WinovaFileShelf`) when Fileman
/// starts or ends an OLE file drag so the white shelf card pops immediately.
fn notify_file_shelf_drag(active: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};
    const WM_GLOBAL_DRAG: u32 = WM_APP + 241;
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("WinovaFileShelf"), None)
            && !hwnd.is_invalid()
        {
            let _ = PostMessageW(Some(hwnd), WM_GLOBAL_DRAG, WPARAM(usize::from(active)), LPARAM(0));
        }
    }
}

/// Safely borrows the `RefCell<App>` stored in `GWLP_USERDATA` for `hwnd`,
/// eliminating `&mut App` re-entrancy UB across nested OLE/Win32 callbacks.
fn with_app_cell<R>(hwnd: HWND, f: impl FnOnce(&mut App) -> R) -> Option<R> {
    // SAFETY: `GWLP_USERDATA` holds either 0 or a live `*const RefCell<App>`
    // cleared by `UserDataGuard` before the cell is dropped.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if raw == 0 {
        return None;
    }
    let cell = unsafe { &*(raw as *const RefCell<App>) };
    let Ok(mut guard) = cell.try_borrow_mut() else {
        return None;
    };
    Some(f(&mut guard))
}

struct OleGuard(bool);
impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances `OleInitialize` on this thread.
            unsafe { OleUninitialize() };
        }
    }
}

struct DropTargetGuard(HWND);
impl Drop for DropTargetGuard {
    fn drop(&mut self) {
        // SAFETY: Balances `RegisterDragDrop` for this live window.
        unsafe {
            let _ = RevokeDragDrop(self.0);
        }
    }
}

struct UserDataGuard(HWND);
impl Drop for UserDataGuard {
    fn drop(&mut self) {
        // SAFETY: Clears the pointer before `RefCell<App>` is dropped.
        unsafe {
            SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
        }
    }
}

/// Where the window should open, from the command line.
enum Start {
    /// A real directory, optionally with one entry to preselect.
    Folder {
        directory: PathBuf,
        select: Option<String>,
    },
    /// The recycle bin: a shell namespace, not a folder. Listed from the
    /// volumes' own `$I`/`$R` pairs, which is the only way to show it with no
    /// Explorer running.
    Recycle,
    /// Something this build cannot list; the shell gets it instead.
    Handoff(String),
    /// The hooked `explorer.exe` with nothing to open: this was Windows asking
    /// for a shell, and the answer is the dock, not a folder window.
    Shell,
    /// A hooked request that is neither a folder nor a shell: a COM
    /// activation (`/factory,{CLSID} -Embedding`) or a path that is gone.
    /// Dropping it is the point — serving it would mean starting Explorer.
    Dropped,
}

/// Drops the image path an `Image File Execution Options` debugger receives.
///
/// When Explorer is hooked, Windows starts us as `"<fileman>"
/// "<explorer.exe>" <original arguments…>`. That first argument is the image,
/// not a folder to open, so it is dropped; what follows is exactly the command
/// line Explorer would have seen. A lone image path means Explorer was started
/// with no arguments, which becomes an empty list (the home folder).
fn debugger_arguments(args: Vec<String>) -> Vec<String> {
    let Some(first) = args.first() else {
        return args;
    };
    if !is_explorer_image(first) {
        return args;
    }
    if args.len() > 1 {
        args[1..].to_vec()
    } else {
        Vec::new()
    }
}

/// Whether an argument names the Explorer image (`explorer.exe`).
fn is_explorer_image(argument: &str) -> bool {
    Path::new(&unquote(argument))
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
}

/// Reads `[path]`, `/select,<path>`, `/select <path>` and `--select <path>`.
///
/// These are the two shapes Windows uses: a folder association passes the
/// directory, and `explorer.exe /select,` passes the file to highlight. The
/// `--select` spelling is the shell host's own — it is the one Winova writes
/// when `SHOpenFolderAndSelectItems` asks for a reveal. A missing or
/// unreadable path falls back to the home folder, except for shell namespace
/// paths (`::{CLSID}`), which go back to the shell.
///
/// Also answers the window's corner: `--at <x>,<y>` in screen pixels, which is
/// what a tab dragged out of another window passes so its new window opens
/// where it was let go. It is consumed here because `classify` would otherwise
/// mistake it for the folder to open.
fn startup_target() -> (Start, Option<(i32, i32)>) {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // Only a line that starts with the Explorer image came through the hook;
    // that is what tells "the shell asked for a shell" apart from a user who
    // started the file manager with no path of their own.
    let hooked = raw.first().is_some_and(|first| is_explorer_image(first));
    if hooked {
        note_hooked(&raw);
    }
    let mut arguments = debugger_arguments(raw);
    let at = take_position(&mut arguments);
    (classify(arguments, hooked), at)
}

/// Removes `--at <x>,<y>` from the arguments and returns the point.
fn take_position(arguments: &mut Vec<String>) -> Option<(i32, i32)> {
    let index = arguments
        .iter()
        .position(|argument| argument.eq_ignore_ascii_case("--at"))?;
    let value = arguments.get(index + 1)?.clone();
    arguments.drain(index..=index + 1);
    let (x, y) = value.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Appends one line per start to `%LOCALAPPDATA%\Winova\starts.log`.
///
/// Diagnostic only, and temporary: a file manager that opens a folder nobody
/// asked for leaves no other trace, and the command line is the only way to
/// tell which caller it was.
fn note_start(raw: &[String]) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("starts.log"))
    {
        let _ = writeln!(
            file,
            "{} pid={} argv={:?}",
            muelle_shell::shadow::timestamp(),
            std::process::id(),
            raw
        );
    }
}

/// Appends one line per hooked start to `%LOCALAPPDATA%\Winova\hooked.log`.
///
/// Every request the shell used to serve now arrives here, and the arguments
/// are the only record of what was asked. Without them the difference between
/// "a folder to open" and "a shell view to host over COM" is invisible — and
/// those need different answers. Best effort: a file manager that cannot log
/// still has to open the folder.
fn note_hooked(raw: &[String]) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let line = format!("{} {}", muelle_shell::shadow::timestamp(), raw.join(" "));
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("hooked.log"))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Appends a line to `%LOCALAPPDATA%\Winova\<name>` when `gate` is set.
///
/// A probe reads the numbers the window itself computed — where a menu put its
/// rows, say — instead of guessing them off a screenshot. That is the difference
/// between a click test that repeats and one that clicks whatever moved.

/// Where a panel sits in the window.
fn panel_layout(panel: &MenuScene<'_>) -> Rect {
    Rect::new(
        panel.at.0,
        panel.at.1,
        panel.layout.width,
        panel.layout.height,
    )
}

/// The window behind `rect`, blurred: what a panel's glass shows.
///
/// Rendered through the same scene with the menus left out, so the picture is
/// the listing the panel covers and nothing of the panel itself.
/// What a panel shows through its glass: the window behind it, blurred.
struct PanelPicture {
    glass: frost::Glass,
}

fn capture_glass(
    device: &Device,
    scene: &Scene,
    rect: Rect,
    radius: f32,
    scale: f32,
) -> Option<PanelPicture> {
    let width = (rect.width * scale).round().max(1.0) as u32;
    let height = (rect.height * scale).round().max(1.0) as u32;
    let pixels = device
        .paint_pixels(
            width,
            height,
            scale,
            (-rect.x * scale, -rect.y * scale),
            |canvas| view::paint_under(canvas, scene),
        )
        .ok()?;
    // Back to the window's own pixels first, so the corner is cut at the size
    // it will be drawn at.
    let blurred = frost::blur_with(&pixels, width, height, 1.0);
    let mut glass = frost::resample(&blurred, width, height);
    frost::round_corners(&mut glass, radius * scale);
    Some(PanelPicture { glass })
}

fn note(gate: &str, name: &str, line: &str) {
    if std::env::var_os(gate).is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
    {
        let _ = writeln!(file, "{} {line}", muelle_shell::shadow::timestamp());
    }
}

/// Interprets the arguments Explorer would have seen.
///
/// Split from [`startup_target`] so the shapes the hook delivers — no
/// arguments, a folder, `/select,`, a DCOM factory call — are testable without
/// a process of their own.
fn classify(args: Vec<String>, hooked: bool) -> Start {
    let (mut target, mut select): (Option<String>, Option<String>) = (None, None);
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(rest) = arg
            .strip_prefix("/select,")
            .or_else(|| arg.strip_prefix("/SELECT,"))
        {
            select = Some(unquote(rest));
        } else if arg.eq_ignore_ascii_case("/select") || arg.eq_ignore_ascii_case("--select") {
            if let Some(next) = args.get(index + 1) {
                select = Some(unquote(next));
                index += 1;
            }
        } else if !arg.starts_with('/') && target.is_none() {
            target = Some(unquote(arg));
        }
        index += 1;
    }

    let picked = select.or(target);
    let Some(picked) = picked else {
        if hooked {
            return Start::Shell;
        }
        return Start::Folder {
            directory: home_directory(),
            select: None,
        };
    };
    let path = PathBuf::from(&picked);
    if muelle_shell::recycle_bin::is_bin(&picked) {
        return Start::Recycle;
    }
    if picked.starts_with("::") {
        return Start::Handoff(picked);
    }
    // An archive started from the command line is the archive itself, not its
    // folder with the file picked: this window reads it as a folder (see
    // `archive`), which is what double-clicking one means.
    if archive::is_archive(&path) {
        return Start::Folder {
            directory: path,
            select: None,
        };
    }
    if path.is_file() {
        return Start::Folder {
            directory: path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(home_directory),
            select: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
        };
    }
    if path.is_dir() {
        return Start::Folder {
            directory: path,
            select: None,
        };
    }
    // A reveal whose file is gone still has a folder worth showing; losing the
    // entry is not a reason to answer nothing.
    if let Some(parent) = path.parent().filter(|parent| parent.is_dir()) {
        return Start::Folder {
            directory: parent.to_path_buf(),
            select: None,
        };
    }
    if hooked {
        // The real shape of an Explorer start that is not a folder: DCOM
        // activates `CLSID_SeparateMultipleProcessExplorerHost` as
        // `explorer.exe /factory,{…} -Embedding`, and "reveal in folder" goes
        // through the same host. Nothing here is a directory, and answering
        // with a folder window would be a lie; answering with Explorer is what
        // this hook exists to stop.
        return Start::Dropped;
    }
    Start::Handoff(picked)
}

/// `%USERPROFILE%` and friends, expanded the way the shell would.
///
/// A path arrives from somewhere else as often as it is typed — copied out of a
/// document, out of a command line, out of a log — and those routinely carry
/// environment variables. Leaving them alone means the bar answers "not found"
/// for a path the user can see is right.
fn expand_variables(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('%') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('%') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        match std::env::var(name) {
            Ok(value) if !name.is_empty() => out.push_str(&value),
            // Not a variable: put the word back exactly as it came.
            _ => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Strips the quotes a command line may have kept around a path.
fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    let stripped = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    stripped.to_owned()
}

/// Asks the shell to handle a path this build does not.
fn shell_open(path: &str) {
    let fs_path = std::path::Path::new(path);
    if fs_path.is_file() {
        if let Err(error) = muelle_shell::open::open(fs_path) {
            eprintln!("fileman: 打开文件失败 {path}: {error:#}");
        }
        return;
    }
    let path = windows::core::HSTRING::from(path);
    // SAFETY: both strings outlive the call; the shell owns what it starts.
    unsafe {
        ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL);
    }
}

/// Starts the dock in place of a folder window.
///
/// Reached only when `explorer.exe` was asked for with nothing to open — the
/// logon path, or a program that wants "the shell" rather than a directory.
/// Both mean the dock. A dock that is already running exits on its own named
/// mutex, so calling this for every such request is safe.
fn become_shell() {
    use std::os::windows::process::CommandExt;

    let Some(dock) = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .map(|dir| dir.join(muelle_shell::dock_link::DOCK_EXE))
    }) else {
        return;
    };
    if !dock.is_file() {
        // Only the file manager was installed. A folder window is worse than
        // nothing to click, so open the home folder and let it be.
        eprintln!("muelle: no hay dock junto a este binario; se abre la carpeta personal");
        return;
    }
    // Detached and in its own group: this process exits immediately, and the
    // dock must outlive it.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    if let Err(error) = std::process::Command::new(&dock)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
    {
        eprintln!("muelle: no se pudo iniciar el dock: {error}");
    }
}

fn main() -> Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    note_start(&raw);
    // DCOM started us from `LocalServer32` to serve the desktop host class.
    if com_host::desktop_host(&raw) {
        com_host::run().ok();
        return Ok(());
    }
    // The shell's DCOM activation arrives as `/factory,{CLSID}`. It is waiting
    // on a class registration, so this has to answer before any window exists.
    if com_host::invoked(&raw) {
        com_host::run().ok();
        return Ok(());
    }
    // The verb handler the shell creates out of process: same answers, but the
    // class has to be registered from this process for COM to accept it.
    if com_host::serves_verb(&raw) {
        com_host::serve_verb().ok();
        return Ok(());
    }
    // Resolved before any window machinery: the hooked logon path answers and
    // exits, and building a compositor for it would only delay the desktop.
    let (target, at) = startup_target();
    match target {
        Start::Shell => {
            become_shell();
            return Ok(());
        }
        // A hooked request this build has no answer for; it must not reach the
        // window code, which would open a folder nobody asked for.
        Start::Dropped => return Ok(()),
        _ => {}
    }
    // SAFETY: set before any window exists; the context stays for the process.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };

    // OLE (drag in and out) needs a single-threaded apartment. The dispatcher
    // queue below asks for no apartment, so this is the one that counts.
    // SAFETY: first call on this thread; RPC_E_CHANGED_MODE would mean
    // something already chose one, which is fine to ignore.
    let _ole = OleGuard(unsafe { OleInitialize(None) }.is_ok());

    // DirectComposition's window target needs a dispatcher queue on this thread.
    // SAFETY: no dispatcher exists yet, and the controller lives for `main`.
    let _queue: DispatcherQueueController = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        })
    }?;

    let (start, reveal) = match target {
        Start::Folder { directory, select } => (directory, select),
        Start::Recycle => (PathBuf::from(muelle_shell::recycle_bin::PARSING_NAME), None),
        Start::Handoff(path) => {
            // A shell namespace item (`::{CLSID}` this build cannot list, or a
            // path that no longer exists): let the system answer it instead of
            // showing an empty window.
            shell_open(&path);
            return Ok(());
        }
        // Answered before the window was built.
        Start::Shell | Start::Dropped => return Ok(()),
    };

    // A reveal ("show this item in a folder") is a request to the window that
    // is already up — the caller wants the highlight, not a second window, and
    // without this every "show in folder" left another browser behind. Every
    // other start opens its own window: the browser has to be able to show two
    // folders side by side, which is the whole point of replacing Explorer.
    if reveal.is_some() && activate_existing(&start, reveal.as_deref()) {
        return Ok(());
    }

    let device = Device::new()?;
    println!(
        "backend: {}",
        if device.hardware() { "GPU" } else { "WARP" }
    );

    // SAFETY: `hwnd` is created here and used only while it is alive; every
    // out-parameter points at a local that outlives the call.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleFileman");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(instance.into()), windows::core::PCWSTR(1 as *const u16))
                .unwrap_or_default(),
            lpszClassName: class,
            hbrBackground: HBRUSH::default(),
            // Double clicks only arrive for a class that asks for them.
            style: CS_DBLCLKS,
            ..Default::default()
        });

        // A caption style with the caption removed: DWM keeps its shadow and
        // its snapping, `WM_NCCALCSIZE` gives the client the whole window, and
        // `WM_NCHITTEST` puts back exactly the parts of a frame we want.
        let style = WS_POPUP | WS_THICKFRAME | WS_CAPTION | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
        let scale = {
            let dpi = GetDpiForSystem();
            if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
        };
        // No redirection bitmap: the window is drawn by DirectComposition, and
        // DWM only hands a window its host backdrop — the live blur the frame
        // is made of — when there is no redirection surface for it to paint.
        // Every glass surface in this shell carries this bit for that reason.
        let width = (WIDTH * scale) as i32;
        let height = (HEIGHT * scale) as i32;
        let (x, y) = window_origin(at, width);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            class,
            w!("寻访"),
            style,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        // Signal input-idle to Windows startup feedback immediately so the
        // launch spinner cursor clears before folder reads begin.
        let mut init_msg = MSG::default();
        let _ = PeekMessageW(&raw mut init_msg, None, 0, 0, PM_NOREMOVE);

        round_corners(hwnd);
        // Files dragged in from Explorer land here; the target reaches the
        // application through the window's own pointer at drop time.
        let drop_target: IDropTarget = FolderDrop {
            hwnd: hwnd.0 as isize,
            files: RefCell::new(Vec::new()),
        }
        .into();
        // SAFETY: the target lives as long as the window; OLE holds a
        // reference for the lifetime of the registration. The surrounding
        // block is already unsafe.
        RegisterDragDrop(hwnd, &drop_target)?;
        let _drop_guard = DropTargetGuard(hwnd);
        let mut app = App::new(hwnd, device, start)?;
        if let Some(name) = reveal {
            app.select_entry(&name);
        }
        app.glass = apply_glass(hwnd);

        let brush = app.canvas.brush(&app.device)?;
        let visual = app.device.compositor.CreateSpriteVisual()?;
        visual.SetBrush(&brush)?;
        visual.SetSize(Vector2 {
            X: app.width * app.scale,
            Y: app.height * app.scale,
        })?;
        app.visual = Some(visual.clone());

        let root = app.device.compositor.CreateContainerVisual()?;
        let pixels = Vector2 {
            X: app.width * app.scale,
            Y: app.height * app.scale,
        };
        root.SetSize(pixels)?;
        let children = root.Children()?;
        if app.glass
            && let Ok(backdrop) = app.device.compositor.CreateHostBackdropBrush()
        {
            let frost = app.device.compositor.CreateSpriteVisual()?;
            frost.SetBrush(&backdrop)?;
            frost.SetSize(pixels)?;
            children.InsertAtTop(&frost)?;
            app.frost = Some(frost);
        }
        children.InsertAtTop(&visual)?;
        app.root = Some(root.clone());

        let target: DesktopWindowTarget = app
            .device
            .compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, true)?;
        target.SetRoot(&root)?;

        let app_cell = Box::new(RefCell::new(app));
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            std::ptr::from_ref(&*app_cell) as isize,
        );
        let _user_data_guard = UserDataGuard(hwnd);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        {
            let mut app = app_cell.borrow_mut();
            app.dirty = false;
            let _ = app.draw();
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        take_foreground(hwnd);
        let _ = SetTimer(Some(hwnd), FOREGROUND_TIMER, FOREGROUND_DELAY_MS, None);

        let mut last = Instant::now();
        let mut running = true;
        while running {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    running = false;
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if !running {
                break;
            }
            let now = Instant::now();
            let dt = (now - last).as_secs_f32().min(0.05);
            last = now;
            let (need_draw, gliding) = {
                let mut app = app_cell.borrow_mut();
                let _ = app.sync_size();
                let gliding = app.scroll.animate(dt);
                let need = app.dirty || gliding;
                if need {
                    app.dirty = false;
                }
                (need, gliding)
            };
            if need_draw {
                app_cell.borrow_mut().draw()?;
                if gliding {
                    // Pace smooth scrolling to the display vblank instead of
                    // spinning a CPU core at thousands of FPS.
                    let _ = DwmFlush();
                }
            } else {
                let _ = WaitMessage();
            }
        }

        drop(_user_data_guard);
        drop(app_cell);
        let _ = target;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debugger_arguments_drop_the_image_and_keep_the_rest() {
        let args = vec![
            r#""C:\Windows\explorer.exe""#.to_owned(),
            r#"/select,C:\Users\me\file.txt"#.to_owned(),
        ];
        assert_eq!(
            debugger_arguments(args),
            vec![r#"/select,C:\Users\me\file.txt"#.to_owned()]
        );
    }

    #[test]
    fn a_plain_folder_path_is_left_alone() {
        let args = vec![r"C:\Users\me\Documents".to_owned()];
        assert_eq!(debugger_arguments(args.clone()), args);
    }

    #[test]
    fn a_lone_image_means_no_arguments() {
        assert!(debugger_arguments(vec![r"C:\Windows\explorer.exe".to_owned()]).is_empty());
    }

    #[test]
    fn only_the_first_argument_is_checked_for_the_image_name() {
        let args = vec![
            r"C:\Windows".to_owned(),
            r"C:\Windows\explorer.exe".to_owned(),
        ];
        assert_eq!(debugger_arguments(args.clone()), args);
    }

    #[test]
    fn a_hooked_start_with_nothing_to_open_is_the_shell() {
        assert!(matches!(classify(Vec::new(), true), Start::Shell));
        // The same empty line without the hook is a user opening the file
        // manager on purpose, and gets the home folder.
        assert!(matches!(classify(Vec::new(), false), Start::Folder { .. }));
    }

    #[test]
    fn a_com_factory_start_is_dropped_instead_of_answered() {
        // This is what DCOM actually runs when a program asks Explorer for a
        // folder: `CLSID_SeparateMultipleProcessExplorerHost` is activated as
        // `/factory,{…} -Embedding`. `-Embedding` is not a path, and serving it
        // with a folder window would be wrong.
        let args = vec![
            "/factory,{75dff2b7-6936-4c06-a8bb-676a7b00b24b}".to_owned(),
            "-Embedding".to_owned(),
        ];
        assert!(matches!(classify(args, true), Start::Dropped));
    }

    /// A scratch folder that cleans itself up, for the tests that need real
    /// files on disk to ask "is this name taken".
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("winova-fileman-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("scratch folder");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_name_already_in_the_folder_counts_as_a_clash() {
        let scratch = Scratch::new("clash");
        std::fs::write(scratch.0.join("taken.txt"), b"x").expect("fixture");
        assert!(taken_at(&scratch.0, Path::new(r"C:\elsewhere\taken.txt")));
        assert!(!taken_at(&scratch.0, Path::new(r"C:\elsewhere\free.txt")));
    }

    #[test]
    fn keep_both_numbers_the_stem_before_the_extension() {
        let scratch = Scratch::new("keep-both");
        let folder = &scratch.0;
        std::fs::write(folder.join("报告.docx"), b"old").expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\报告.docx")),
            folder.join("报告 (2).docx")
        );
        // A chain of numbers keeps climbing instead of reusing a taken slot.
        std::fs::write(folder.join("报告 (2).docx"), b"old").expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\报告.docx")),
            folder.join("报告 (3).docx")
        );
        // Folders (including dotted names like "v1.0") are numbered whole.
        std::fs::create_dir(folder.join("资料")).expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\资料")),
            folder.join("资料 (2)")
        );
        let src_dir = scratch.0.join("src");
        std::fs::create_dir_all(src_dir.join("v1.0")).expect("fixture");
        std::fs::create_dir(folder.join("v1.0")).expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, &src_dir.join("v1.0")),
            folder.join("v1.0 (2)")
        );
        // Only the last dot splits: "archive.tar.gz" -> "archive.tar (2).gz".
        std::fs::write(folder.join("archive.tar.gz"), b"old").expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\archive.tar.gz")),
            folder.join("archive.tar (2).gz")
        );
        // Free names are not touched.
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\fresh.txt")),
            folder.join("fresh.txt")
        );
        // A dotfile has no extension to protect.
        std::fs::write(folder.join(".env"), b"old").expect("fixture");
        assert_eq!(
            unique_transfer_path(folder, Path::new(r"C:\elsewhere\.env")),
            folder.join(".env (2)")
        );
    }

    #[test]
    fn a_prompt_names_the_item_not_its_path() {
        assert_eq!(file_label(Path::new(r"C:\Users\me\报告.docx")), "报告.docx");
        // A path with no last component still has to render as something.
        assert_eq!(file_label(Path::new(r"C:\")), r"C:\");
    }

    #[test]
    fn the_position_flag_is_taken_out_of_the_arguments() {
        // A folder that exists: `classify` answers a path it cannot read with
        // a hand-off to the shell, which is not what this test is about.
        let folder = std::env::temp_dir();
        let folder = folder.to_string_lossy().into_owned();
        let mut args = vec![folder.clone(), "--at".to_owned(), "198,320".to_owned()];
        assert_eq!(take_position(&mut args), Some((198, 320)));
        // What is left has to classify as the folder, not as a stray argument.
        assert!(matches!(
            classify(args, false),
            Start::Folder { directory, .. } if directory == Path::new(&folder)
        ));
    }

    #[test]
    fn a_position_flag_without_a_usable_point_is_ignored() {
        let mut args = vec!["--at".to_owned(), "not-a-point".to_owned()];
        assert_eq!(take_position(&mut args), None);
    }

    #[test]
    fn a_hooked_select_opens_the_folder_holding_the_file() {
        let dir = std::env::temp_dir();
        let file = dir.join("winova-classify-test.txt");
        std::fs::write(&file, b"x").expect("temp file");
        let args = vec![format!("/select,{}", file.display())];
        match classify(args, true) {
            Start::Folder { directory, select } => {
                assert_eq!(directory, dir);
                assert_eq!(select.as_deref(), Some("winova-classify-test.txt"));
            }
            _ => panic!("a real file must open its folder"),
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_reveal_for_a_missing_file_still_shows_its_folder() {
        let dir = std::env::temp_dir();
        let missing = dir.join("winova-gone-for-sure.txt");
        let args = vec![format!("/select,{}", missing.display())];
        match classify(args, true) {
            Start::Folder { directory, .. } => assert_eq!(directory, dir),
            _ => panic!("the parent folder outlives the file"),
        }
    }

    #[test]
    fn the_shell_hosts_own_select_flag_is_read_too() {
        // `SHOpenFolderAndSelectItems` reaches us through the shell host, which
        // passes the folder first and then `--select <file>`. Those two names
        // drifted apart once and every reveal opened an unselected folder.
        let dir = std::env::temp_dir();
        let file = dir.join("winova-host-select-test.txt");
        std::fs::write(&file, b"x").expect("temp file");
        let args = vec![
            dir.display().to_string(),
            "--select".to_owned(),
            file.display().to_string(),
        ];
        match classify(args, false) {
            Start::Folder { directory, select } => {
                assert_eq!(directory, dir);
                assert_eq!(select.as_deref(), Some("winova-host-select-test.txt"));
            }
            _ => panic!("a reveal has to pick the file it named"),
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn path_edit_keys_step_and_delete_around_caret() {
        let mut state = Renaming {
            index: 0,
            text: r"C:\Users\Demo".to_owned(),
            original: r"C:\Users\Demo".to_owned(),
            is_dir: false,
            hidden_ext: None,
            caret: 13,
            selection: Some((0, 13)),
            anchor: Some(0),
            composition: String::new(),
            composing: false,
        };
        // Left collapses a selection to its start instead of jumping blindly.
        assert!(App::edit_key(&mut state, 0x25, false));
        assert_eq!(state.caret, 0);
        assert_eq!(state.selection, None);

        // Right steps one character forward; End jumps to the end.
        assert!(App::edit_key(&mut state, 0x27, false));
        assert_eq!(state.caret, 1);
        assert!(App::edit_key(&mut state, 0x23, false));
        assert_eq!(state.caret, 13);

        // Backspace removes the char before the caret; Home jumps to 0; Delete removes at caret.
        assert!(App::edit_key(&mut state, 0x08, false));
        assert_eq!(state.text, r"C:\Users\Dem");
        assert_eq!(state.caret, 12);
        assert!(App::edit_key(&mut state, 0x24, false));
        assert_eq!(state.caret, 0);
        assert!(App::edit_key(&mut state, 0x2E, false));
        assert_eq!(state.text, r":\Users\Dem");
    }

    #[test]
    fn rename_auto_selects_stem_and_supports_shift_selection_and_typing() {
        // Files select stem before last extension; folders and dotfiles select all.
        assert_eq!(
            initial_rename_selection("report.docx", false),
            (6, Some((0, 6)), Some(0))
        );
        assert_eq!(
            initial_rename_selection("报告.docx", false),
            (2, Some((0, 2)), Some(0))
        );
        assert_eq!(
            initial_rename_selection("archive.tar.gz", false),
            (11, Some((0, 11)), Some(0))
        );
        assert_eq!(
            initial_rename_selection(".gitignore", false),
            (10, Some((0, 10)), Some(0))
        );
        assert_eq!(
            initial_rename_selection("v1.0", true),
            (4, Some((0, 4)), Some(0))
        );

        // Typing replaces the selected stem while preserving the extension.
        let (caret, selection, anchor) = initial_rename_selection("report.docx", false);
        let mut state = Renaming {
            index: 0,
            text: "report.docx".to_owned(),
            original: "report.docx".to_owned(),
            is_dir: false,
            hidden_ext: None,
            caret,
            selection,
            anchor,
            composition: String::new(),
            composing: false,
        };
        App::insert_at_caret(&mut state, 'X');
        assert_eq!(state.text, "X.docx");
        assert_eq!(state.caret, 1);
        assert_eq!(state.selection, None);

        // Shift+Right extends selection; Delete removes the selected run.
        assert!(App::edit_key(&mut state, 0x27, true));
        assert!(App::edit_key(&mut state, 0x27, true));
        assert_eq!(state.selection, Some((1, 3)));
        assert!(App::edit_key(&mut state, 0x2E, false));
        assert_eq!(state.text, "Xocx");

        // Double-click word range respects separators.
        assert_eq!(
            word_range_at("start_without_steam.bat", 7),
            Some((6, 13))
        );
        assert_eq!(
            word_range_at("start_without_steam.bat", 21),
            Some((20, 23))
        );
    }

    #[test]
    fn undo_op_labels_describe_every_action() {
        let rename = UndoOp::Rename {
            from: PathBuf::from(r"C:\tmp\old.txt"),
            to: PathBuf::from(r"C:\tmp\new.txt"),
        };
        assert_eq!(rename.menu_label(), "撤回上一步：重命名 “new.txt”");

        let mv = UndoOp::Move {
            pairs: vec![
                (PathBuf::from(r"C:\a\1.txt"), PathBuf::from(r"C:\b\1.txt")),
                (PathBuf::from(r"C:\a\2.txt"), PathBuf::from(r"C:\b\2.txt")),
            ],
        };
        assert_eq!(mv.menu_label(), "撤回上一步：移动 2 个项目");

        let created = UndoOp::Create {
            path: PathBuf::from(r"C:\tmp\新建文件夹"),
            is_dir: true,
        };
        assert_eq!(created.menu_label(), "撤回上一步：新建文件夹 “新建文件夹”");

        let batch = UndoOp::BatchRename {
            moved: vec![(
                PathBuf::from(r"C:\tmp\old.txt"),
                PathBuf::from(r"C:\tmp\new.txt"),
            )],
            created_dirs: Vec::new(),
        };
        assert!(batch.menu_label().contains("撤回上一步"));
    }

    #[test]
    fn batch_rename_pushed_on_undo_stack_and_ctrl_z_restores_fully() {
        // End-to-end stack push + pop (what Ctrl+Z `undo_last` performs) using
        // the exact production batch executor and undo helper.
        let dir = std::env::temp_dir().join(format!(
            "winova-fileman-undo-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old1 = dir.join("mmexport1735459200000.txt");
        let old2 = dir.join("wx_camera_1735459200000.txt");
        std::fs::write(&old1, b"FIRST").unwrap();
        std::fs::write(&old2, b"SECOND").unwrap();

        let sub = dir.join("发票");
        let new1 = sub.join("2026-12-29_电子发票_甲公司_10.00元.txt");
        let new2 = sub.join("2026-12-29_电子发票_乙公司_20.00元.txt");
        let (moved, created_dirs, errors) =
            smart_organize::execute_batch_rename(&[(old1.clone(), new1.clone()), (old2.clone(), new2.clone())]);
        assert!(errors.is_empty(), "{errors:?}");

        let mut stack: Vec<UndoOp> = Vec::new();
        stack.push(UndoOp::BatchRename {
            moved: moved.clone(),
            created_dirs: created_dirs.clone(),
        });
        assert_eq!(stack.len(), 1);
        assert!(new1.exists() && new2.exists() && sub.is_dir());

        // Pop latest op like `undo_last` and run its exact reversal branch.
        let op = stack.pop().expect("undo stack non-empty");
        let UndoOp::BatchRename { moved, created_dirs } = op else {
            panic!("expected BatchRename op");
        };
        let (restored, errs) = smart_organize::undo_batch_rename(&moved, &created_dirs);
        assert_eq!(restored, 2);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(std::fs::read(&old1).unwrap(), b"FIRST");
        assert_eq!(std::fs::read(&old2).unwrap(), b"SECOND");
        assert!(!new1.exists() && !new2.exists());
        assert!(!sub.exists(), "newly created empty subdir should be cleaned up");
        assert!(stack.is_empty(), "undo stack drained");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
