//! Win+S: one panel over the applications, windows, settings pages, verbs and
//! arithmetic this shell can find.
//!
//! The material is the shell's own: DWM's host backdrop under a flat tint, the
//! same one the Dock and the control centre use, so there is no CSS blur, no
//! snapshot of the desktop and no second runtime. The shape is a rounded
//! rectangle clipped in the composition, because DWM's own corner radius is
//! fixed at 8 px and this panel is 20.
//!
//! The text field is drawn, not an `EDIT`: the caret, the IME composition and
//! the candidate window are handled here, exactly as the Launchpad does.

use crate::type_scale::{
    BODY, CAPTION, HERO_ART, HERO_ICON, HERO_NUMBER, LABEL, NUMBER, STRONG, TITLE,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    mem::size_of,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_ui::SHEET_RADIUS;

use crate::panel_clock::PanelClock;
use muelle_shell::{
    apps::{self, AppEntry},
    clipboard::{self, Summary},
    content_client,
    controls,
    icon_cache::IconCache,
    icons::IconImage,
    index_client::{self, FoundFile},
    launcher,
    search::{self, Action, Group, OpenWindow},
    system::primary_monitor,
    verbs,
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
        Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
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
                    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
                    ReleaseCapture, SendInput, SetCapture, SetFocus, VIRTUAL_KEY, VK_BACK,
                    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU,
                    VK_P, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V,
                },
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetClassNameW,
                GetForegroundWindow, GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW,
                KillTimer, LoadCursorW,
                MA_ACTIVATE, PostMessageW, RegisterClassW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
                SwitchToThisWindow, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
                WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
                WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    desktop_shell::text_width,
    gfx::{ClipGlyph, Gfx, Ink},
    window_frame,
};

/// Panel width, in logical pixels: the design's dual-column frame.
const PANEL_W: f32 = 980.0;
const PREVIEW_W: f32 = 336.0;
const FIELD_H: f32 = 60.0;
/// A longer query stops earning its keep — the list is already narrowed to
/// nothing by then, and the field would overflow its own plate.
const MAX_QUERY: usize = 60;
const RULE: f32 = 1.0;

const LIST_PAD: f32 = 9.0;
const ROW_H: f32 = 46.0;
const ROW_RADIUS: f32 = 9.0;
const ROW_INSET: f32 = 11.0;
/// Clipboard cards are taller than search rows: a 56 px thumbnail plus two
/// lines of real content, per `docs/design/clipboard-panel-v1.html`.
const CLIP_ROW_H: f32 = 76.0;
const CLIP_THUMB: f32 = 56.0;
const CLIP_THUMB_R: f32 = 12.0;
/// The card radius the design asks for (search rows use 9; a card with a
/// thumbnail reads better with a rounder corner).
const CLIP_RADIUS: f32 = 11.0;
/// The accent bar on the selected card. This is the only place the accent
/// appears in clipboard mode — `menu.rs` says selection is a quiet wash, and
/// the bar is the single deliberate exception.
const CLIP_BAR: f32 = 3.0;
const CLIP_BAR_INSET: f32 = 11.0;
/// The queue's ordinal badge on a card, and the slot it sits in. The number is
/// a sequence, so it is a number: a dot would say "in the queue" without saying
/// in which order the pastes will land.
const QUEUE_BADGE: f32 = 18.0;
const QUEUE_SLOT: f32 = 34.0;
/// The pin marker on a pinned card, and the slot that keeps the text off it.
const PIN_SLOT: f32 = 22.0;
/// The three action pills at the foot of the clipboard preview: pin, delete,
/// clear. Equal widths, because they are one row of one control and a row of
/// three different widths reads as three unrelated buttons.
const CLIP_ACTION_H: f32 = 26.0;
const AI_CLIP_H: f32 = 25.0;
const AI_CLIP_GAP: f32 = 6.0;
const CLIP_ACTION_W: f32 = 84.0;
const CLIP_ACTION_GAP: f32 = 7.0;
/// The left rail of the clipboard body: one icon per content type.
const RAIL_W: f32 = 48.0;
const RAIL_ICON: f32 = 32.0;
const RAIL_GLYPH: f32 = 17.0;
const RAIL_PAD: f32 = 9.0;
const RAIL_GAP: f32 = 4.0;
const RAIL_SEP_H: f32 = 11.0;
/// The panel's footer. It carries what the list cannot say in a row: how many
/// entries there are, how much they weigh, and which keys do what.
const FOOT_H: f32 = 34.0;
const FOOT_PAD: f32 = 18.0;
/// One-shot timer that hands the keystroke to the app the panel came from. Long
/// enough for the close animation and the foreground restore to land, short
/// enough that a held-down `Alt+V` still feels like a paste.
const QUEUE_TIMER: usize = 9;
/// Wait when nothing has to close: the entry is already restored, and the app
/// that had the focus still has it.
const QUEUE_DELAY: u32 = 30;
/// Wait when the panel itself has to leave first. The close animation is 200 ms
/// and the foreground comes back at its end, so the keystroke must be later
/// than that or it lands on the panel that is still on screen.
const QUEUE_CLOSING_DELAY: u32 = 300;
/// The card's line drawing inside its 56 px tile — the size the design draws
/// its 24-unit icons at, which keeps 1.5 units of stroke at 1.37 px.
const CLIP_GLYPH: f32 = 22.0;
/// The empty state's mark. One size up from a card's, because it is standing
/// alone instead of sitting next to two lines of text.
const EMPTY_MARK: f32 = 24.0;

const ICON: f32 = 25.0;
/// Most row icons kept alive at once. Every entry pins a composition surface
/// for the life of the process, and an hour of searching touches far more
/// applications than this, so the table is capped rather than left to grow.
const ICON_KEEP: usize = 48;
/// Point size of a row's second line, also the budget [`fit_path`] measures
/// against.
const SUB_SIZE: f32 = crate::type_scale::LABEL;
const HEAD_H: f32 = 26.0;
const NOTE_H: f32 = 34.0;
const CALC_H: f32 = 78.0;

/// Height of the results area, and the panel's only body height.
///
/// Fixed on purpose. It used to follow the results, and that was wrong twice
/// over: every keystroke cleared the file hits, so the body collapsed to the
/// applications group and sprang back when the index answered — two window
/// resizes per character. A resize makes the compositor re-sample the blur
/// behind the panel, which the eye reads as a flash. A search box that changes
/// size while you type is also just unpleasant.
const BODY_H: f32 = 452.0;

const PREVIEW_PAD: f32 = 22.0;
const ARM: Duration = Duration::from_millis(140);
const CARET_TIMER: usize = 7;
const CARET_BLINK: u32 = 530;
const ANIM_TIMER: usize = 8;
const ANIM_MS: u32 = 16;

const SHOW_ASKS: u32 = 0x8000 + 91;
const THEME_ASKS: u32 = 0x8000 + 92;
const CLOSE_ASKS: u32 = 0x8000 + 93;

/// How many rows each group may contribute. The list scrolls past these; the
/// caps are what keep a two-letter query from being a list of everything.
const APPS_LIMIT: usize = 6;
/// File hits shown per query. Larger than the other groups because a path is
/// the one result a user scans several of, but still bounded: the group must
/// not push applications off the panel.
const FILE_LIMIT: usize = 12;
/// Posted by the index worker when a reply is ready. Its `lParam` is a boxed
/// `(u64, Vec<FoundFile>)` the handler takes ownership of.
const WM_APP_FILES: u32 = 0x8000 + 40;
/// Posted by the window-enumeration worker: the snapshot moved, redraw.
const WM_APP_WINDOWS: u32 = 0x8000 + 42;
/// Posted by the app-catalog worker, same meaning.
const WM_APP_APPS: u32 = 0x8000 + 43;
/// Posted by the index probe: whether the service can answer files.
const WM_APP_INDEX: u32 = 0x8000 + 44;
/// One asynchronously loaded icon arrived from the search icon worker.
const WM_APP_ICON: u32 = 0x8000 + 45;
/// Posted by the recent-documents worker when the Windows Recent snapshot updates.
const WM_APP_RECENT_DOCS: u32 = 0x8000 + 46;
/// Posted by the `?` natural-language AI worker (400ms debounce, off UI thread).
const WM_APP_NL_AI: u32 = 0x8000 + 47;

type FileSearchJob = (isize, u64, String, Option<crate::search_nl::NlQuery>, ContentJobMode);
type FileSearchPayload = (u64, Vec<FoundFile>, Vec<(String, String)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentJobMode {
    Off,
    Auto,
    Only,
}

/// Recognises explicit content-search prefixes: `in:`, `内容:`, `content:`.
/// Returns the remaining body keyword query (trimmed).
fn content_prefix_query(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let low = trimmed.to_ascii_lowercase();
    for prefix in ["in:", "content:"] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let consumed = trimmed.len() - rest.len();
            return Some(trimmed[consumed..].trim());
        }
    }
    if let Some(rest) = trimmed.strip_prefix("内容:") {
        return Some(rest.trim());
    }
    None
}

/// Whether a plain query is eligible for automatic full-text supplement.
fn content_auto_eligible(raw: &str) -> bool {
    let q = raw.trim();
    if q.chars().count() < 2 || q.starts_with(['?', '>', '@', '=']) {
        return false;
    }
    content_prefix_query(q).is_none() && !is_pure_math_text(q)
}

fn is_pure_math_text(q: &str) -> bool {
    let mut has_digit = false;
    for c in q.chars() {
        if c.is_ascii_digit() {
            has_digit = true;
        } else if !matches!(c, '+' | '-' | '*' | '/' | '(' | ')' | '.' | ',' | ' ' | '×' | '÷') {
            return false;
        }
    }
    has_digit
}

/// Merges up to `max_extra` full-text hits from `winova-content` into filename
/// hits, skipping paths already present and recording `内容命中 · snippet`.
fn merge_content_hits(
    found: &mut Vec<FoundFile>,
    snips: &mut Vec<(String, String)>,
    query: &str,
    max_extra: usize,
) {
    for h in content_client::search(query, 16) {
        if snips.len() >= max_extra {
            break;
        }
        let low = h.path.to_ascii_lowercase();
        if found.iter().any(|f| f.path.to_ascii_lowercase() == low) {
            continue;
        }
        let snippet = if h.snippet.trim().is_empty() {
            "内容命中".to_owned()
        } else {
            format!("内容命中 · {}", h.snippet)
        };
        snips.push((low, snippet));
        found.push(FoundFile {
            path: h.path,
            is_dir: false,
        });
    }
}

/// Persistent debounced file-search worker channel: avoids spawning a new OS
/// thread + COM STA apartment on every keystroke.
static FILE_SEARCH_TX: OnceLock<mpsc::Sender<FileSearchJob>> = OnceLock::new();
/// Persistent async icon-loader worker channel: keeps `IconCache::get` (which
/// can touch disk/shell) completely off the UI thread during `draw_rows`.
static ICON_LOAD_TX: OnceLock<mpsc::Sender<(isize, String, String, u32)>> = OnceLock::new();

/// Off-thread index query + extension / mtime / keyword filter. File metadata
/// reads happen ONLY here on the worker thread, never on the UI thread.
fn run_index_search(query: &str, nl: Option<&crate::search_nl::NlQuery>) -> Vec<FoundFile> {
    let Some(nl) = nl else {
        return index_client::search(query, FILE_LIMIT);
    };
    let mut queries = crate::search_nl::index_queries(nl);
    if queries.is_empty() {
        let fallback = crate::search_nl::filename_keywords(nl).join(" ");
        if fallback.is_empty() {
            return Vec::new();
        }
        queries.push(fallback);
    }
    // `file_matches` performs one combined `fs::metadata` check per candidate
    // when size / mtime / age filters are present; this budget caps disk IO on
    // the worker thread even when thousands of extension-only hits come back.
    let needs_meta = crate::search_nl::needs_metadata(nl);
    let mut out: Vec<FoundFile> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut checked_stat = 0usize;
    'outer: for q in queries {
        for f in index_client::search(&q, 160) {
            if f.is_dir {
                continue;
            }
            if needs_meta {
                checked_stat += 1;
                if checked_stat > 800 {
                    break 'outer;
                }
            }
            if !crate::search_nl::file_matches(&f.path, nl) {
                continue;
            }
            if !seen.insert(f.path.to_ascii_lowercase()) {
                continue;
            }
            out.push(f);
            if out.len() >= 40 {
                break 'outer;
            }
        }
    }
    out
}

fn load_ai_flags() -> (bool, bool, bool, bool) {
    muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .map(|c| {
            (
                c.ai_assistant.enabled,
                c.ai_assistant.clipboard_ai,
                c.ai_assistant.search_nl_ai,
                c.phone_sync.enabled,
            )
        })
        .unwrap_or((false, false, false, false))
}

/// Locates `winova-ai.exe` beside `winova.exe` first (deployment), with dev
/// `target/release` fallback when running a `quick` binary.
fn find_winova_ai_exe() -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    let dir = cur.parent()?;
    let primary = dir.join("winova-ai.exe");
    if primary.is_file() {
        return Some(primary);
    }
    if let Some(root) = dir.parent() {
        let rel = root.join("release").join("winova-ai.exe");
        if rel.is_file() {
            return Some(rel);
        }
    }
    None
}

fn run_winova_ai_search_nl(query: &str) -> Option<crate::search_nl::NlQuery> {
    let exe = find_winova_ai_exe()?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("search-nl")
        .arg(query)
        .arg("--use-ai")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let text = reader.join().unwrap_or_default();
                if !status.success() {
                    return None;
                }
                return serde_json::from_str::<crate::search_nl::NlQuery>(&text).ok();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => return None,
        }
    }
}

fn nl_ai_tx() -> Option<&'static mpsc::Sender<(isize, u64, String)>> {
    static NL_AI_TX: OnceLock<mpsc::Sender<(isize, u64, String)>> = OnceLock::new();
    if let Some(tx) = NL_AI_TX.get() {
        return Some(tx);
    }
    let (tx, rx) = mpsc::channel::<(isize, u64, String)>();
    let spawned = std::thread::Builder::new()
        .name("winova-search-nl-ai".into())
        .spawn(move || {
            const DEBOUNCE: Duration = Duration::from_millis(400);
            while let Ok(mut latest) = rx.recv() {
                let deadline = Instant::now() + DEBOUNCE;
                loop {
                    let remain = deadline.saturating_duration_since(Instant::now());
                    if remain.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(remain) {
                        Ok(newer) => latest = newer,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                let (hwnd, seq, inner_query) = latest;
                // Re-check config on worker so disabled config never calls LLM.
                let flags = load_ai_flags();
                let mut result = None;
                if flags.0 && flags.2 {
                    result = run_winova_ai_search_nl(&inner_query);
                }
                if let Some(nlq) = result {
                    let payload = Box::into_raw(Box::new((seq, nlq)));
                    // SAFETY: reclaimed immediately if PostMessageW fails.
                    let posted = unsafe {
                        PostMessageW(
                            Some(HWND(hwnd as *mut core::ffi::c_void)),
                            WM_APP_NL_AI,
                            WPARAM(0),
                            LPARAM(payload as isize),
                        )
                    };
                    if posted.is_err() {
                        drop(unsafe { Box::from_raw(payload) });
                    }
                }
            }
        });
    if spawned.is_ok() {
        let _ = NL_AI_TX.set(tx);
    }
    NL_AI_TX.get()
}

fn file_search_tx() -> Option<&'static mpsc::Sender<FileSearchJob>> {
    if let Some(tx) = FILE_SEARCH_TX.get() {
        return Some(tx);
    }
    let (tx, rx) = mpsc::channel::<FileSearchJob>();
    let spawned = std::thread::Builder::new()
        .name("winova-search-files".into())
        .spawn(move || {
            const DEBOUNCE: Duration = Duration::from_millis(40);
            while let Ok(mut latest) = rx.recv() {
                let deadline = Instant::now() + DEBOUNCE;
                loop {
                    let remain = deadline.saturating_duration_since(Instant::now());
                    if remain.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(remain) {
                        Ok(newer) => latest = newer,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                let (hwnd, seq, query, nl_filter, content_mode) = latest;
                let (found, content_snips) = match content_mode {
                    ContentJobMode::Only => {
                        let mut f = Vec::new();
                        let mut s = Vec::new();
                        if !query.trim().is_empty() {
                            merge_content_hits(&mut f, &mut s, &query, 16);
                        }
                        (f, s)
                    }
                    mode => {
                        let mut f = run_index_search(&query, nl_filter.as_ref());
                        let mut s = Vec::new();
                        if mode == ContentJobMode::Auto {
                            merge_content_hits(&mut f, &mut s, &query, 8);
                        }
                        (f, s)
                    }
                };
                let payload: *mut FileSearchPayload =
                    Box::into_raw(Box::new((seq, found, content_snips)));
                // SAFETY: Reclaimed immediately if `PostMessageW` fails.
                let posted = unsafe {
                    PostMessageW(
                        Some(HWND(hwnd as *mut core::ffi::c_void)),
                        WM_APP_FILES,
                        WPARAM(0),
                        LPARAM(payload as isize),
                    )
                };
                if posted.is_err() {
                    // SAFETY: Ownership never transferred when `PostMessageW` failed.
                    drop(unsafe { Box::from_raw(payload) });
                }
            }
        });
    if spawned.is_ok() {
        let _ = FILE_SEARCH_TX.set(tx);
    }
    FILE_SEARCH_TX.get()
}

fn icon_load_tx() -> Option<&'static mpsc::Sender<(isize, String, String, u32)>> {
    if let Some(tx) = ICON_LOAD_TX.get() {
        return Some(tx);
    }
    let (tx, rx) = mpsc::channel::<(isize, String, String, u32)>();
    let spawned = std::thread::Builder::new()
        .name("winova-search-icons".into())
        .spawn(move || {
            // SAFETY: Worker owns its STA COM apartment for shell icon lookup.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let cache = IconCache::default();
            while let Ok((hwnd, key, source, side)) = rx.recv() {
                let image = cache.get(&source, side).ok().map(|visual| visual.icon);
                let payload = Box::into_raw(Box::new((key, side, image)));
                // SAFETY: Reclaimed immediately if `PostMessageW` fails.
                let posted = unsafe {
                    PostMessageW(
                        Some(HWND(hwnd as *mut core::ffi::c_void)),
                        WM_APP_ICON,
                        WPARAM(0),
                        LPARAM(payload as isize),
                    )
                };
                if posted.is_err() {
                    // SAFETY: Ownership never transferred when `PostMessageW` failed.
                    drop(unsafe { Box::from_raw(payload) });
                }
            }
            if com {
                // SAFETY: Balances `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        });
    if spawned.is_ok() {
        let _ = ICON_LOAD_TX.set(tx);
    }
    ICON_LOAD_TX.get()
}
const WINDOWS_LIMIT: usize = 5;
const SETTINGS_LIMIT: usize = 8;
const ACTIONS_LIMIT: usize = 5;
/// Rows the empty state remembers from last time. Three leaves room for the
/// verbs under them without the panel opening onto a list that ends mid-row.
const RECENT_LIMIT: usize = 3;
/// The empty state fills the panel with verbs instead of scrolling: a list
/// that starts out cut off reads as broken, not as scrollable.
const ACTIONS_EMPTY_MIN: usize = 4;
const HEAD_SIZE: f32 = crate::type_scale::LABEL;

/// 行内控件：右侧交互区总宽，滑块轨道 / 开关 / 数值都画在这里。
const CONTROL_W: f32 = 176.0;
/// 数值文本（百分比 / 开关状态）预留宽度。
const VALUE_W: f32 = 46.0;
const TRACK_H: f32 = 6.0;
/// The HUD's thumb: a pill, not a dot, so the two sliders read as one control.
const KNOB_W: f32 = 26.0;
const KNOB_H: f32 = 15.0;
const TOGGLE_W: f32 = 42.0;
const TOGGLE_H: f32 = 23.0;
/// 调节组最多贡献多少行（控件 + 展开的输出设备）。
const CONTROLS_LIMIT: usize = 8;

/// The panel's two slow inputs, read off the UI thread and handed over as
/// snapshots.
///
/// `open_windows` walks every top-level window and reads a cross-process title
/// from each — up to 30 ms of blocking `SendMessageTimeout` per busy window,
/// times however many are on screen. The app catalog reads a file and filters
/// it. Either one inside [`Panel::show`] spends that time on the frame where
/// the field is already up and the user has started typing, which is exactly
/// the pause that reads as "the box is slow". Workers own them instead; the
/// panel draws from whatever snapshot it last received, and a newer one arrives
/// as a posted message.
static WINDOW_SNAPSHOT: Mutex<Option<Arc<Vec<OpenWindow>>>> = Mutex::new(None);
static APP_SNAPSHOT: Mutex<Option<Arc<Vec<AppEntry>>>> = Mutex::new(None);
static RECENT_DOCS_SNAPSHOT: Mutex<Option<Arc<Vec<muelle_shell::recent::RecentFile>>>> =
    Mutex::new(None);
/// The catalog revision `APP_SNAPSHOT` was taken at, so a rescan elsewhere
/// (installing an app) is noticed without re-reading on every open.
static APP_REVISION: AtomicU64 = AtomicU64::new(0);
/// Whether the index service last answered with at least one entry.
static INDEX_READY: AtomicBool = AtomicBool::new(false);
/// One index probe in flight at a time.
static PROBING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static THEME: AtomicU32 = AtomicU32::new(0);

/// Which list the panel is showing.
///
/// Not a second window: `Win+S` and `Win+V` open the same 980 px panel and
/// only the body differs (AGENTS §2.2). Keeping one panel is what makes the
/// material, the radius, the field and the open animation identical by
/// construction rather than by two implementations that drift.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Search,
    Clipboard,
}

/// One of the three pills at the foot of the clipboard preview.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClipAction {
    Pin,
    Delete,
    Clear,
}

/// Shell-native NL actions not represented by `muelle_shell::search::Action`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShellAction {
    ToggleFocus,
    OpenDrop,
}

/// Zero-switch AI actions on a highlighted text clipboard entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClipAiAction {
    Translate,
    Summarize,
    Polish,
    Table,
}

impl ClipAiAction {
    fn subcommand(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Summarize => "summarize",
            Self::Polish => "polish",
            Self::Table => "table",
        }
    }

    fn pill_label(self) -> &'static str {
        match self {
            Self::Translate => "翻译 T",
            Self::Summarize => "总结 S",
            Self::Polish => "润色 P",
            Self::Table => "转表格 B",
        }
    }
}

/// What the clipboard rail filters by.
///
/// By content type, not by source application. The design's rail shows app
/// icons, but this shell has no table from a process name to an icon, and a
/// hard-coded one goes stale the week after it is written — a filter that
/// guesses is worse than a filter that does not exist. The type of a paste is
/// in the paste itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClipFilter {
    All,
    Text,
    Picture,
    Files,
    Link,
    Code,
}

impl ClipFilter {
    /// Rail order, top to bottom.
    const ALL: [ClipFilter; 6] = [
        ClipFilter::All,
        ClipFilter::Text,
        ClipFilter::Picture,
        ClipFilter::Files,
        ClipFilter::Link,
        ClipFilter::Code,
    ];

    fn glyph(self) -> ClipGlyph {
        match self {
            ClipFilter::All => ClipGlyph::Grid,
            ClipFilter::Text => ClipGlyph::Doc,
            ClipFilter::Picture => ClipGlyph::Picture,
            ClipFilter::Files => ClipGlyph::Folder,
            ClipFilter::Link => ClipGlyph::Link,
            ClipFilter::Code => ClipGlyph::Code,
        }
    }

    /// What a card of this type is called, for the empty state.
    fn label(self) -> &'static str {
        match self {
            ClipFilter::All => "剪贴板",
            ClipFilter::Text => "文本",
            ClipFilter::Picture => "图片",
            ClipFilter::Files => "文件",
            ClipFilter::Link => "链接",
            ClipFilter::Code => "代码",
        }
    }

    /// Whether an entry belongs under this filter.
    fn matches(self, item: &Summary) -> bool {
        match self {
            ClipFilter::All => true,
            _ => clip_family_of(item) == self,
        }
    }
}

/// The one type an entry belongs to.
///
/// Deliberately the same judgement the card's icon already makes, so the rail
/// and the icon can never disagree about what a paste is.
fn clip_family_of(item: &Summary) -> ClipFilter {
    if item.image.is_some() {
        return ClipFilter::Picture;
    }
    if item.file_count > 0 {
        return ClipFilter::Files;
    }
    match Panel::clip_glyph_of(item) {
        ClipGlyph::Link => ClipFilter::Link,
        ClipGlyph::Code | ClipGlyph::Terminal => ClipFilter::Code,
        _ => ClipFilter::Text,
    }
}

/// One row of the result list.
#[derive(Clone)]
enum Hit {
    /// A position in `Panel::clips`, the snapshot taken when the panel opened.
    Clip(usize),
    App(usize),
    Window(usize),
    /// An index hit, held separately from `search::Item` because it arrives
    /// asynchronously and its identity is a position in `files`.
    File(usize),
    Setting {
        uri: String,
        name: String,
    },
    Action(Action, String),
    Calc {
        expression: String,
        display: String,
        copy_value: String,
        subtitle: String,
    },
    /// Direct filesystem / `%ENV%` / `shell:` path typed into the search bar.
    DirectPath {
        path: String,
        is_dir: bool,
    },
    /// Environment variable hit (Enter copies its value).
    EnvVar {
        name: String,
        value: String,
    },
    /// Windows Recent document/folder hit (position in `Panel::recent_docs`).
    RecentDoc(usize),
    /// 行内控件（滑块 / 开关），来自 `search::controls`。
    Control(search::ControlHit),
    /// 输出设备列表里的一行：由 `OutputDevice` 命中展开，当前默认打勾。
    /// `id` 是取自 `Devices.ids` 的稳定标识：activate 时重新枚举、按 id
    /// 查当前下标再喂给 `set_output_device`（`outputs()` 默认设备优先排序，
    /// 切换默认后旧下标会整体错位）；不可用占位行 `available: false`
    /// 只置灰、不隐藏，也不触发写操作。
    Device {
        id: String,
        name: String,
        active: bool,
        available: bool,
    },
    /// Winova-native NL system action (`toggle_focus` / `open_drop`).
    ShellAction(ShellAction, String),
    /// Third-party extension `command` surface (`docs/extensions.md` §5, §8).
    ExtCommand {
        ext_id: String,
        command: String,
        title: String,
        subtitle: String,
    },
}

struct Row {
    top: f32,
    height: f32,
    kind: RowKind,
    /// Drawn faint and left out of the selection: the row exists, but this
    /// machine cannot carry it out right now. Greying is the honest version of
    /// offering it — a verb that silently does nothing reads as a broken panel.
    muted: bool,
}

#[derive(Clone)]
enum RowKind {
    Head(&'static str),
    Note(&'static str),
    Item(Hit),
}

struct Palette {
    tint: Color,
    stroke: Color,
    rule: Color,
    ink: Color,
    ink2: Color,
    ink3: Color,
    sel: Color,
    chip: Color,
    accent: Color,
    /// The slider's rail, its fill and its thumb, taken from the HUD card so
    /// the two sliders are one control and not two ideas of one.
    rail: Color,
    rail_fill: Color,
    rail_knob: Color,
    tile_ink: Color,
    windows_tile: Color,
    files_tile: Color,
    settings_tile: Color,
    actions_tile: Color,
    /// The colour of "this cannot be undone": the armed clear and nothing else.
    danger: Color,
}

impl Palette {
    fn of(light: bool) -> Self {
        let tone = crate::glass::Tone::of(!light);
        let glass_tint = if muelle_shell::system::transparency_enabled() {
            crate::glass::panel_tint(tone)
        } else {
            crate::glass::opaque(tone)
        };
        if light {
            Self {
                tint: glass_tint,
                stroke: rgba(0, 0, 0, 17),
                rule: rgba(0, 0, 0, 15),
                ink: rgba(20, 23, 28, 255),
                ink2: rgba(20, 23, 28, 138),
                ink3: rgba(20, 23, 28, 92),
                sel: rgba(0, 0, 0, 14),
                chip: rgba(0, 0, 0, 10),
                accent: rgba(10, 99, 204, 255),
                rail: rgba(21, 24, 29, 44),
                rail_fill: rgba(255, 255, 255, 247),
                rail_knob: rgba(255, 255, 255, 255),
                tile_ink: rgba(12, 16, 20, 255),
                windows_tile: rgba(123, 132, 148, 255),
                files_tile: rgba(84, 110, 148, 255),
                settings_tile: rgba(96, 120, 160, 255),
                actions_tile: rgba(139, 147, 163, 255),
                danger: rgba(197, 40, 40, 255),
            }
        } else {
            Self {
                tint: glass_tint,
                stroke: rgba(255, 255, 255, 22),
                rule: rgba(255, 255, 255, 18),
                ink: rgba(242, 244, 247, 255),
                ink2: rgba(242, 244, 247, 143),
                ink3: rgba(242, 244, 247, 92),
                sel: rgba(255, 255, 255, 26),
                chip: rgba(255, 255, 255, 15),
                accent: rgba(74, 163, 255, 255),
                rail: rgba(255, 255, 255, 56),
                rail_fill: rgba(255, 255, 255, 224),
                rail_knob: rgba(255, 255, 255, 255),
                tile_ink: rgba(12, 16, 20, 255),
                windows_tile: rgba(123, 132, 148, 255),
                files_tile: rgba(84, 110, 148, 255),
                settings_tile: rgba(96, 120, 160, 255),
                actions_tile: rgba(139, 147, 163, 255),
                danger: rgba(255, 122, 112, 255),
            }
        }
    }
}

/// One slider the left button is holding.
///
/// The value lives here, not on the machine, for the reason the HUD's own
/// slider does: every write is a blocking call into the audio service plus a
/// broadcast to whoever watches that level, so a drag that wrote per move
/// would spend each move waiting on the last one. The pointer owns the value
/// while the button is down; the machine hears about it once, on release.
struct Drag {
    hit: search::ControlHit,
    value: f32,
    /// The rail's left edge and its length, in window pixels, read at press
    /// time: rows do not move while the button is down.
    left: f32,
    span: f32,
}

struct Panel {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    gfx: Gfx,
    compositor: Compositor,
    root: ContainerVisual,
    /// Everything the panel shows, clipped to the rounded outline.
    plate: ContainerVisual,
    clip_geometry: windows::UI::Composition::CompositionRoundedRectangleGeometry,
    blur: SpriteVisual,
    tint: SpriteVisual,
    frame: ShapeVisual,
    frame_shape: windows::UI::Composition::CompositionSpriteShape,
    frame_geometry: windows::UI::Composition::CompositionRoundedRectangleGeometry,
    divider: SpriteVisual,
    field_rule: SpriteVisual,
    content: ContainerVisual,
    /// The scrolling viewport over the rows.
    viewport: ContainerVisual,
    rows_layer: ContainerVisual,
    preview: ContainerVisual,
    selection: ShapeVisual,
    /// The accent bar drawn over the selected clipboard card.
    clip_bar: ShapeVisual,
    clip_bar_geometry: windows::UI::Composition::CompositionRoundedRectangleGeometry,
    /// The clipboard body's left rail: one icon per content type, rebuilt when
    /// the filter or the theme changes and never per frame.
    rail: ContainerVisual,
    rail_rule: SpriteVisual,
    /// `(filter, dim glyph, lit glyph)`, rasterised once per theme.
    rail_icons: Vec<(ClipFilter, crate::gfx::LabelBrush, crate::gfx::LabelBrush)>,
    /// `(filter, dark)` the rail currently shows, so `draw_rows` can skip it.
    rail_key: Option<(ClipFilter, bool)>,
    /// The panel's footer: a hairline, a count, and the keys that work here.
    foot_rule: SpriteVisual,
    foot_left: SpriteVisual,
    foot_hint: SpriteVisual,
    /// The queue's count, in the field's trailing slot. Hidden at zero, so an
    /// empty queue leaves no mark anywhere.
    queue_chip: ShapeVisual,
    queue_chip_shape: windows::UI::Composition::CompositionSpriteShape,
    queue_chip_geometry: windows::UI::Composition::CompositionRoundedRectangleGeometry,
    queue_dot: ShapeVisual,
    queue_text: SpriteVisual,
    /// What the footer last said, so it is not re-rasterised per keystroke.
    foot_key: Option<(String, String, usize)>,
    caret: SpriteVisual,
    magnifier: SpriteVisual,
    field_text: SpriteVisual,
    esc_chip: ShapeVisual,
    esc_chip_shape: windows::UI::Composition::CompositionSpriteShape,
    selection_shape: windows::UI::Composition::CompositionSpriteShape,
    selection_geometry: windows::UI::Composition::CompositionRoundedRectangleGeometry,
    esc_text: SpriteVisual,
    scale: f32,
    screen: RECT,
    width: f32,
    height: f32,
    dark: bool,
    palette: Palette,
    apps: Arc<Vec<AppEntry>>,
    windows: Arc<Vec<OpenWindow>>,
    /// Latest hits from the index service, refreshed off-thread.
    files: Vec<FoundFile>,
    /// Lowercased file path -> `内容命中 · …` subtitle for full-text matches.
    content_snippets: HashMap<String, String>,
    /// The query `files` was asked for. Typing one more character must not
    /// restart a search that is already in flight for the same prefix.
    files_query: String,
    /// Cached `?` AI natural-language parse results keyed by full query text.
    nl_ai_results: HashMap<String, crate::search_nl::NlQuery>,
    /// Last `?` query already handed to the debounced AI worker.
    nl_ai_requested_for: String,
    /// Monotonic tag for `?` AI requests; stale replies are dropped.
    nl_ai_seq: u64,
    /// `(assistant_enabled, clipboard_ai, search_nl_ai, phone_sync_enabled)` read on open.
    ai_flags: (bool, bool, bool, bool),
    /// Monotonic tag on each request. A reply carrying an older tag is a
    /// straggler from a previous keystroke and is thrown away, which is what
    /// keeps the list from flickering back to a stale answer.
    file_seq: u64,
    /// Whether the service answered its last status check, so the panel knows
    /// whether an empty file group means "nothing matched" or "not installed".
    files_ready: bool,
    recent_docs: Arc<Vec<muelle_shell::recent::RecentFile>>,
    /// Real icons by `side:source`. `None` records a source the shell refused
    /// to draw, so it is asked once and not on every keystroke.
    icons: HashMap<String, Option<CompositionSurfaceBrush>>,
    /// Keys currently queued on the background icon loader thread.
    icon_pending: HashSet<String>,
    recent: Vec<RecentEntry>,
    query: String,
    /// Insertion point, counted in characters rather than bytes: the field
    /// draws its own caret, and a `String` has no such notion of its own.
    /// `0..=query.chars().count()`.
    caret_index: usize,
    composing: String,
    ime_active: bool,
    caret_at: (f32, f32),
    caret_on: bool,
    focused: bool,
    pending_commit: String,
    mode: Mode,
    /// The clipboard ring as it was when this panel opened. A copy, not a live
    /// view: a paste landing mid-scroll must not move the list under the
    /// pointer.
    clips: Vec<Summary>,
    /// `(index, full text, file paths)` for the selected entry. Cloned out of
    /// the ring on selection rather than per frame — an entry can carry 8 MB of
    /// DIB, and a preview that re-clones it every animation frame would be the
    /// most expensive thing this panel does.
    clip_detail: Option<(usize, Option<String>, Vec<String>)>,
    /// Tile-sized thumbnails, by entry sequence: decoded pixels composited
    /// once, not once per frame. Keyed by `seq` rather than by position, so a
    /// rebuild that reorders nothing still finds its picture.
    clip_thumbs: HashMap<u32, crate::gfx::LabelBrush>,
    /// `(seq, width, height, brush)` for the preview pane's picture.
    clip_picture: Option<(u32, f32, f32, crate::gfx::LabelBrush)>,
    /// Which content type the rail is showing. Reset to `All` on every open.
    clip_filter: ClipFilter,
    /// The queue: entry sequence numbers, in the order they will be pasted.
    ///
    /// Sequences, not positions: `clips` is a snapshot taken on open, and an
    /// entry copied between two opens would shift every queued item by one.
    queue: Vec<u32>,
    rows: Vec<Row>,
    selectable: Vec<usize>,
    selected: Option<usize>,
    /// A power verb waiting for its second press. Clicking a row runs it on
    /// the spot, so 重启 was one stray pixel away from a lost afternoon: the
    /// first press arms it, the second one (or Enter) carries it out, and
    /// anything that moves the selection or edits the query disarms it.
    pending_action: Option<search::Action>,
    /// "Clear history" waiting for its second press, for the same reason the
    /// power verbs need one: the button sits one pixel from the pin button, and
    /// the pins are the only part of this history that cannot be recreated.
    clear_armed: bool,
    body_h: f32,
    /// The top edge chosen when the panel opened. Typing changes the height,
    /// never this: a panel that re-centred itself on every keystroke would
    /// jump under the caret.
    anchor: Option<i32>,
    content_h: f32,
    scroll: f32,
    /// The slider being dragged, if any. Held from press to release so the
    /// value follows the pointer past the row it started on.
    drag: Option<Drag>,
    open: bool,
    closing: bool,
    clock: PanelClock,
    shown_at: Instant,
    previous: HWND,
    /// The last action handed the screen to another window — a folder opened
    /// here comes up as 寻访, an app starts, a window is activated. Putting the
    /// old foreground back would then take the keyboard away from the very
    /// window the user just asked for, and with it the arrow keys and, on a
    /// machine where the wheel follows the focused window, the wheel.
    /// The file-browser windows that were already open when the hit ran, so the
    /// one it started can be told apart from them. See [`hand_off_foreground`].
    fileman_before: Vec<HWND>,
    handed_off: bool,
    /// What that hand-off should end up in front, once this panel is gone.
    /// `Busy` leaves it to the window itself — an app's first window, or a
    /// folder the browser has not finished booting yet.
    handed_to: HandedTo,
}

/// The window a handed-off hit has to leave the keyboard to.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum HandedTo {
    /// Nothing to do: the window opens on its own, or there is no window.
    #[default]
    Nobody,
    /// One window that is already up: a task switch.
    Window(HWND),
    /// The file browser, which shows the folder the hit named. Looked up when
    /// the panel leaves rather than now, because a cold start has not created
    /// its window yet.
    Fileman,
}

impl Panel {
    fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    fn left_width(&self) -> f32 {
        self.width - self.px(PREVIEW_W) - self.px(RULE)
    }

    /// The list's own width: the left column minus the clipboard rail. Search
    /// mode draws no rail, so for it this equals [`Self::left_width`].
    fn list_width(&self) -> f32 {
        self.left_width() - self.rail_width()
    }

    /// How much of the left column the rail takes. Zero in search mode, which
    /// has no source to filter by.
    fn rail_width(&self) -> f32 {
        if self.mode == Mode::Clipboard {
            self.px(RAIL_W)
        } else {
            0.0
        }
    }

    /// Where the body starts, in window pixels.
    fn body_top(&self) -> f32 {
        self.field_h() + self.px(RULE)
    }

    fn field_h(&self) -> f32 {
        self.px(FIELD_H)
    }

    fn create(gfx: &Gfx, owner: HWND, dark: bool) -> Result<Self> {
        // SAFETY: A class and a window created on this UI thread; the window
        // lives until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaSearch");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(panel_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                w!("Winova Search"),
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
        // Debug hook: the panel follows the shell theme, but a screenshot of
        // the other one should not cost a config change.
        let dark = dark || std::env::var_os("WINOVA_SEARCH_DARK").is_some();
        // Strip DWM frame/rounding/shadow/Mica and enable live HostBackdropBrush
        // BEFORE `CreateDesktopWindowTarget`, or DWM rejects the backdrop brush
        // and paints black behind the rounded panel.
        let backdrop = window_frame::card_backdrop(hwnd, dark);
        let scale = unsafe { GetDpiForWindow(owner) }.max(96) as f32 / 96.0;
        let screen = primary_monitor()
            .map(|monitor| monitor.screen)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            });
        let c = gfx.compositor.clone();
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let width = (PANEL_W * scale).round();
        let height = ((FIELD_H + RULE + BODY_H + FOOT_H) * scale).round();
        let palette = Palette::of(!dark);

        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        root.SetIsVisible(false)?;
        let plate = c.CreateContainerVisual()?;
        plate.SetSize(Vector2::new(width, height))?;
        let clip_geometry = c.CreateRoundedRectangleGeometry()?;
        clip_geometry.SetSize(Vector2::new(width, height))?;
        clip_geometry.SetCornerRadius(Vector2::new(
            (SHEET_RADIUS * scale).round(),
            (SHEET_RADIUS * scale).round(),
        ))?;
        plate.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geometry)?)?;
        root.Children()?.InsertAtTop(&plate)?;

        let blur = c.CreateSpriteVisual()?;
        blur.SetSize(Vector2::new(width, height))?;
        if backdrop
            && muelle_shell::system::transparency_enabled()
            && let Ok(brush) = c.CreateHostBackdropBrush()
        {
            blur.SetBrush(&brush)?;
        } else {
            blur.SetBrush(&c.CreateColorBrushWithColor(
                crate::glass::opaque(crate::glass::Tone::of(dark)),
            )?)?;
        }
        plate.Children()?.InsertAtTop(&blur)?;

        let tint = c.CreateSpriteVisual()?;
        tint.SetSize(Vector2::new(width, height))?;
        tint.SetBrush(&c.CreateColorBrushWithColor(palette.tint)?)?;
        plate.Children()?.InsertAtTop(&tint)?;

        let (frame, frame_shape, frame_geometry) = outline(
            &c,
            width,
            height,
            (SHEET_RADIUS * scale).round(),
            palette.stroke,
        )?;
        plate.Children()?.InsertAtTop(&frame)?;

        let content = c.CreateContainerVisual()?;
        content.SetSize(Vector2::new(width, height))?;
        plate.Children()?.InsertAtTop(&content)?;

        let divider = c.CreateSpriteVisual()?;
        divider.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;
        content.Children()?.InsertAtTop(&divider)?;
        let field_rule = c.CreateSpriteVisual()?;
        field_rule.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;
        content.Children()?.InsertAtTop(&field_rule)?;

        let viewport = c.CreateContainerVisual()?;
        // An inset clip with no insets clips to the visual's own size, which
        // keeps rows from painting over the field or the preview.
        viewport.SetClip(&c.CreateInsetClip()?)?;
        content.Children()?.InsertAtTop(&viewport)?;
        let rows_layer = c.CreateContainerVisual()?;
        viewport.Children()?.InsertAtTop(&rows_layer)?;

        let preview = c.CreateContainerVisual()?;
        content.Children()?.InsertAtTop(&preview)?;

        let selection = rounded(
            &c,
            1.0,
            1.0,
            (ROW_RADIUS * scale).round(),
            palette.sel,
            None,
        )?;
        let selection_shape = only_shape(&selection)?;
        let selection_geometry = selection_shape.Geometry()?.cast()?;
        selection.SetIsVisible(false)?;
        rows_layer.Children()?.InsertAtTop(&selection)?;

        let clip_bar = rounded(&c, 1.0, 1.0, (1.5 * scale).round(), palette.accent, None)?;
        let clip_bar_geometry = only_shape(&clip_bar)?.Geometry()?.cast()?;
        clip_bar.SetIsVisible(false)?;
        rows_layer.Children()?.InsertAtTop(&clip_bar)?;

        // Over the viewport, under nothing: it is an edge of the pane, not a
        // row, so it must survive `draw_rows` clearing the list.
        let rail = c.CreateContainerVisual()?;
        rail.SetClip(&c.CreateInsetClip()?)?;
        content.Children()?.InsertAtTop(&rail)?;
        let rail_rule = c.CreateSpriteVisual()?;
        rail_rule.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;
        content.Children()?.InsertAtTop(&rail_rule)?;

        let foot_rule = c.CreateSpriteVisual()?;
        foot_rule.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;
        content.Children()?.InsertAtTop(&foot_rule)?;
        let foot_left = c.CreateSpriteVisual()?;
        foot_left.SetSize(Vector2::new(1.0, 1.0))?;
        foot_left.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        content.Children()?.InsertAtTop(&foot_left)?;
        let foot_hint = c.CreateSpriteVisual()?;
        foot_hint.SetSize(Vector2::new(1.0, 1.0))?;
        foot_hint.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        content.Children()?.InsertAtTop(&foot_hint)?;

        // The queue's count in the field. A pill, like the Esc chip next to it,
        // because both are the field telling you what a key will do.
        let queue_chip = rounded(
            &c,
            (58.0 * scale).round(),
            (24.0 * scale).round(),
            (7.0 * scale).round(),
            palette.chip,
            None,
        )?;
        let queue_chip_shape = only_shape(&queue_chip)?;
        let queue_chip_geometry = queue_chip_shape.Geometry()?.cast()?;
        queue_chip.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&queue_chip)?;
        let queue_dot = rounded(
            &c,
            (6.0 * scale).round(),
            (6.0 * scale).round(),
            (3.0 * scale).round(),
            palette.accent,
            None,
        )?;
        queue_dot.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&queue_dot)?;
        let queue_text = c.CreateSpriteVisual()?;
        queue_text.SetSize(Vector2::new(1.0, 1.0))?;
        queue_text.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        queue_text.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&queue_text)?;

        let magnifier = c.CreateSpriteVisual()?;
        let glyph = gfx.glyph_brush(
            &[('\u{E721}', 1.0)],
            scale,
            if dark { Ink::Light } else { Ink::Dark },
        )?;
        magnifier.SetSize(Vector2::new(glyph.width, glyph.height))?;
        magnifier.SetBrush(&glyph.brush)?;
        magnifier.SetOpacity(0.55)?;
        content.Children()?.InsertAtTop(&magnifier)?;

        let field_text = c.CreateSpriteVisual()?;
        field_text.SetSize(Vector2::new(1.0, 1.0))?;
        field_text.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        content.Children()?.InsertAtTop(&field_text)?;

        let (esc_chip, esc_chip_shape, _) = outline(
            &c,
            (30.0 * scale).round(),
            (20.0 * scale).round(),
            (5.0 * scale).round(),
            palette.stroke,
        )?;
        content.Children()?.InsertAtTop(&esc_chip)?;
        let esc_text = c.CreateSpriteVisual()?;
        esc_text.SetSize(Vector2::new(1.0, 1.0))?;
        esc_text.SetBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
        content.Children()?.InsertAtTop(&esc_text)?;

        let caret = c.CreateSpriteVisual()?;
        caret.SetSize(Vector2::new((1.5 * scale).max(1.0), (22.0 * scale).round()))?;
        caret.SetBrush(&c.CreateColorBrushWithColor(palette.accent)?)?;
        caret.SetIsVisible(false)?;
        content.Children()?.InsertAtTop(&caret)?;

        target.SetRoot(&root)?;

        let mut panel = Self {
            hwnd,
            _target: target,
            gfx: gfx.clone(),
            compositor: c,
            root,
            plate,
            clip_geometry,
            blur,
            tint,
            frame,
            frame_shape,
            frame_geometry,
            divider,
            field_rule,
            content,
            viewport,
            rows_layer,
            preview,
            selection,
            caret,
            magnifier,
            field_text,
            esc_chip,
            esc_chip_shape,
            selection_shape,
            selection_geometry,
            clip_bar,
            clip_bar_geometry,
            rail,
            rail_rule,
            rail_icons: Vec::new(),
            rail_key: None,
            foot_rule,
            foot_left,
            foot_hint,
            queue_chip,
            queue_chip_shape,
            queue_chip_geometry,
            queue_dot,
            queue_text,
            foot_key: None,
            esc_text,
            scale,
            screen,
            width,
            height,
            dark,
            palette,
            apps: Arc::new(Vec::new()),
            windows: Arc::new(Vec::new()),
            files: Vec::new(),
            content_snippets: HashMap::new(),
            files_query: String::new(),
            nl_ai_results: HashMap::new(),
            nl_ai_requested_for: String::new(),
            nl_ai_seq: 0,
            ai_flags: load_ai_flags(),
            file_seq: 0,
            files_ready: false,
            recent_docs: Arc::new(Vec::new()),
            icons: HashMap::new(),
            icon_pending: HashSet::new(),
            recent: load_recent(),
            query: String::new(),
            caret_index: 0,
            composing: String::new(),
            ime_active: false,
            caret_at: (0.0, 0.0),
            caret_on: true,
            focused: false,
            pending_commit: String::new(),
            mode: Mode::Search,
            clips: Vec::new(),
            clip_detail: None,
            clip_thumbs: HashMap::new(),
            clip_picture: None,
            clip_filter: ClipFilter::All,
            queue: Vec::new(),
            rows: Vec::new(),
            selectable: Vec::new(),
            selected: None,
            pending_action: None,
            clear_armed: false,
            body_h: (BODY_H * scale).round(),
            anchor: None,
            content_h: 0.0,
            scroll: 0.0,
            drag: None,
            open: false,
            closing: true,
            clock: PanelClock::new(muelle_core::motion::omega::PANEL),
            shown_at: Instant::now(),
            previous: HWND::default(),
            handed_off: false,
            fileman_before: Vec::new(),
            handed_to: HandedTo::Nobody,
        };
        panel.layout()?;
        panel.draw_field()?;
        WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
        Ok(panel)
    }

    /// Sizes and positions everything that does not depend on the results.
    fn layout(&self) -> Result<()> {
        let (w, h) = (self.width, self.height);
        let field = self.field_h();
        let body = self.body_h;
        self.root.SetSize(Vector2::new(w, h))?;
        self.plate.SetSize(Vector2::new(w, h))?;
        self.clip_geometry.SetSize(Vector2::new(w, h))?;
        self.blur.SetSize(Vector2::new(w, h))?;
        self.tint.SetSize(Vector2::new(w, h))?;
        self.frame.SetSize(Vector2::new(w, h))?;
        self.frame_geometry
            .SetSize(Vector2::new(w - 1.0, h - 1.0))?;
        self.root
            .SetCenterPoint(Vector3::new(w / 2.0, h / 2.0, 0.0))?;
        self.content.SetSize(Vector2::new(w, h))?;
        let left = self.left_width();
        let top = self.body_top();
        self.field_rule.SetSize(Vector2::new(w, self.px(RULE)))?;
        self.field_rule.SetOffset(Vector3::new(0.0, field, 0.0))?;
        self.divider.SetSize(Vector2::new(self.px(RULE), body))?;
        self.divider.SetOffset(Vector3::new(left, top, 0.0))?;
        // The rail is a column of the body, not of the window: the field is
        // full width, and so is the footer under it.
        let rail = self.rail_width();
        self.rail.SetSize(Vector2::new(rail, body))?;
        self.rail.SetOffset(Vector3::new(0.0, top, 0.0))?;
        self.rail_rule.SetSize(Vector2::new(self.px(RULE), body))?;
        self.rail_rule
            .SetOffset(Vector3::new((rail - self.px(RULE)).max(0.0), top, 0.0))?;
        self.rail_rule.SetIsVisible(rail > 0.0)?;
        self.viewport
            .SetSize(Vector2::new(self.list_width(), body))?;
        self.viewport.SetOffset(Vector3::new(rail, top, 0.0))?;
        self.rows_layer
            .SetSize(Vector2::new(self.list_width(), body))?;
        self.preview
            .SetSize(Vector2::new(self.px(PREVIEW_W), body))?;
        self.preview
            .SetOffset(Vector3::new(left + self.px(RULE), top, 0.0))?;
        self.foot_rule.SetSize(Vector2::new(w, self.px(RULE)))?;
        // The footer owns its hairline: it sits on the body's last row, so the
        // body keeps the height the search list was tuned to.
        self.foot_rule
            .SetOffset(Vector3::new(0.0, top + body, 0.0))?;

        let icon = self.px(20.0);
        self.magnifier.SetSize(Vector2::new(icon, icon))?;
        self.magnifier.SetOffset(Vector3::new(
            self.px(18.0),
            ((field - icon) / 2.0).round(),
            0.0,
        ))?;
        let chip_w = self.px(30.0);
        let chip_h = self.px(20.0);
        self.esc_chip.SetSize(Vector2::new(chip_w, chip_h))?;
        self.esc_chip.SetOffset(Vector3::new(
            w - self.px(20.0) - chip_w,
            ((field - chip_h) / 2.0).round(),
            0.0,
        ))?;
        Ok(())
    }

    /// The text on either side of the insertion point.
    fn split_at_caret(&self) -> (String, String) {
        let mut chars = self.query.chars();
        let before: String = chars.by_ref().take(self.caret_index).collect();
        (before, chars.collect())
    }

    /// Inserts at the caret, the way typing always should have. Returns whether
    /// the text changed, so the caller only rebuilds when it did.
    fn insert_text(&mut self, text: &str) -> bool {
        insert_at(&mut self.query, &mut self.caret_index, text, MAX_QUERY)
    }

    fn backspace_char(&mut self) -> bool {
        delete_before(&mut self.query, &mut self.caret_index)
    }

    fn delete_char(&mut self) -> bool {
        delete_after(&mut self.query, &mut self.caret_index)
    }

    fn move_caret(&mut self, delta: isize) -> bool {
        let count = self.query.chars().count();
        let next = (self.caret_index as isize + delta).clamp(0, count as isize) as usize;
        if next == self.caret_index {
            return false;
        }
        self.caret_index = next;
        true
    }

    /// Where a click at `cx` (client pixels) puts the caret: the character
    /// boundary closest to the pointer.
    fn caret_from_x(&self, cx: f32) -> usize {
        let left = self.px(51.0);
        let count = self.query.chars().count();
        let mut prefix = String::new();
        let mut best = 0;
        let mut best_distance = f32::MAX;
        for index in 0..=count {
            let width = self
                .gfx
                .text_width(&prefix, self.scale, NUMBER)
                .unwrap_or_default();
            let distance = (left + width - cx).abs();
            if distance < best_distance {
                best_distance = distance;
                best = index;
            }
            if let Some(ch) = self.query.chars().nth(index) {
                prefix.push(ch);
            }
        }
        best
    }

    fn draw_field(&mut self) -> Result<()> {
        // The composition sits at the caret, not at the end: the IME candidate
        // window follows the caret, and a caret parked after text the user is
        // editing in the middle would point at the wrong place.
        let (before, after) = self.split_at_caret();
        let typed = format!("{before}{}{after}", self.composing);
        let placeholder = typed.is_empty();
        let text = if placeholder {
            match self.mode {
                Mode::Search => "搜索应用、窗口、设置、动作",
                Mode::Clipboard => "搜索剪贴板",
            }
        } else {
            typed.as_str()
        };
        let color = if placeholder {
            self.palette.ink3
        } else {
            self.palette.ink
        };
        let label =
            self.gfx
                .text_brush_colored(&text, self.scale, NUMBER, Weight::Regular, color)?;
        let x = self.px(51.0);
        let y = ((self.field_h() - label.height) / 2.0).round();
        self.field_text
            .SetSize(Vector2::new(label.width, label.height))?;
        self.field_text.SetBrush(&label.brush)?;
        self.field_text.SetOffset(Vector3::new(x, y, 0.0))?;
        let caret_x = if placeholder {
            x
        } else {
            // Width of everything left of the caret, composition included:
            // measuring only the full string put the caret at the end and made
            // the arrows look like they did nothing.
            let prefix = format!("{before}{}", self.composing);
            let width = self
                .gfx
                .text_width(&prefix, self.scale, NUMBER)
                .unwrap_or(label.width);
            x + width + self.px(1.0)
        };
        let caret_y = ((self.field_h() - self.px(22.0)) / 2.0).round();
        self.caret
            .SetOffset(Vector3::new(caret_x.round(), caret_y, 0.0))?;
        self.caret_at = (caret_x.round(), (caret_y + self.px(22.0)).round());

        let esc = self.gfx.text_brush_colored(
            "Esc",
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
        )?;
        let chip = self.esc_chip.Offset()?;
        let size = self.esc_chip.Size()?;
        self.esc_text.SetSize(Vector2::new(esc.width, esc.height))?;
        self.esc_text.SetBrush(&esc.brush)?;
        self.esc_text.SetOffset(Vector3::new(
            (chip.X + (size.X - esc.width) / 2.0).round(),
            (chip.Y + (size.Y - esc.height) / 2.0).round(),
            0.0,
        ))?;
        Ok(())
    }

    /// Recomputes the hit list for the current query and draws it.
    ///
    /// Never touches the window size: the body is a fixed [`BODY_H`], so a new
    /// list only moves rows around inside it.
    fn rebuild(&mut self) -> Result<()> {
        let started = Instant::now();
        // A rebuild means the query or the list changed under the question, so
        // the question no longer applies to what is on screen.
        self.pending_action = None;
        self.gather();
        let gathered = started.elapsed();
        self.clamp_scroll();
        self.draw_rows()?;
        let rows = started.elapsed();
        self.place_selection()?;
        self.draw_preview()?;
        self.draw_foot()?;
        let previewed = started.elapsed();
        self.draw_field()?;
        self.draw_queue_chip()?;
        if std::env::var_os("WINOVA_SEARCH_DUMP").is_some() {
            self.dump_visuals(&format!("rebuild mode={:?}", self.mode));
        }
        let finished = started.elapsed();
        if std::env::var_os("WINOVA_SEARCH_PROBE").is_some() {
            eprintln!(
                "[search] rebuild gather={} rows={} preview={} field={} total={}us",
                gathered.as_micros(),
                (rows - gathered).as_micros(),
                (previewed - rows).as_micros(),
                (finished - previewed).as_micros(),
                finished.as_micros()
            );
        }
        Ok(())
    }

    fn gather(&mut self) {
        if self.mode == Mode::Clipboard {
            self.gather_clips();
            return;
        }
        self.rows.clear();
        self.selectable.clear();
        let raw_trimmed = self.query.trim().to_owned();
        let raw_trimmed = raw_trimmed.as_str();
        let query = raw_trimmed.to_lowercase();
        // Fire the index lookup now; whatever it returns arrives later and
        // redraws the panel then. The rows below use what is already here.
        self.request_files();
        let mut top = self.px(LIST_PAD);
        if query.is_empty() {
            self.push_note(
                &mut top,
                "输入应用、文件、高级设置/工具、算式/单位换算、路径，或用 > / @ / = 过滤。",
            );
            let recent = self.recent_hits();
            if !recent.is_empty() {
                self.push_group(&mut top, Group::Recent, recent, RECENT_LIMIT);
            }
            // The verbs fill whatever height is left, so the panel never opens
            // onto a list that is cut off at the bottom.
            let room = self.px(BODY_H) - top - self.px(LIST_PAD) - self.px(HEAD_H);
            let cap = ((room / self.px(ROW_H)).floor() as usize).max(ACTIONS_EMPTY_MIN);
            let actions = hits_from(search::actions(""));
            self.push_group(&mut top, Group::Actions, actions, cap);
            self.content_h = top + self.px(LIST_PAD);
            self.selected = None;
            return;
        }
        // Optional prefix scopes: `>` settings/actions, `@` open windows, `=` calc.
        let (scope, scoped_raw) = if let Some(rest) = raw_trimmed.strip_prefix('>') {
            ('>', rest.trim())
        } else if let Some(rest) = raw_trimmed.strip_prefix('@') {
            ('@', rest.trim())
        } else if let Some(rest) = raw_trimmed.strip_prefix('=') {
            ('=', rest.trim())
        } else {
            (' ', raw_trimmed)
        };
        let scoped_query = scoped_raw.to_lowercase();
        // Explicit full-text content search (`in:` / `内容:` / `content:`): the
        // worker fills `self.files` with content hits whose filenames need not
        // contain the query, so bypass filename scoring and show them directly.
        if content_prefix_query(raw_trimmed).is_some() {
            self.push_note(&mut top, "全文内容搜索 · 副标题为命中摘要，Enter 打开文件");
            let file_hits: Vec<Hit> = (0..self.files.len()).map(Hit::File).collect();
            self.push_group(&mut top, Group::Files, file_hits, FILE_LIMIT.max(16));
            if self.files.is_empty() {
                self.push_note(&mut top, "正在检索文档内容，或未找到匹配内容（请确认已开启全文内容搜索）。");
            }
            self.content_h = top + self.px(LIST_PAD);
            self.selected = (!self.selectable.is_empty()).then_some(0);
            return;
        }
        // Natural-language system action: pin the matched Winova action first
        // and select it by default so Enter executes it immediately.
        if !raw_trimmed.starts_with(['>', '@', '='])
            && let Some(action_hit) = self.current_nl_action_hit()
        {
            self.push_group(&mut top, Group::Actions, vec![action_hit], 1);
            self.content_h = top + self.px(LIST_PAD);
            self.selected = (!self.selectable.is_empty()).then_some(0);
            return;
        }
        // Natural-language file filter (0ms local rules or completed `?` AI result).
        if scope == ' ' && self.current_nl_filter().is_some() {
            self.push_note(
                &mut top,
                "自然语言筛选（类型 / 修改时间 / 关键词）· Enter 打开文件",
            );
            let file_hits: Vec<Hit> = (0..self.files.len()).map(Hit::File).collect();
            self.push_group(&mut top, Group::Files, file_hits, 30);
            if self.selectable.is_empty() {
                self.push_note(&mut top, "正在检索索引，或没有符合类型与时间的文件。");
            }
            self.content_h = top + self.px(LIST_PAD);
            self.selected = (!self.selectable.is_empty()).then_some(0);
            return;
        }
        // 行内控件组：搜「音量」「深色」直接给滑块 / 开关，不跳系统设置。
        if scope == ' ' || scope == '>' {
            let ext_hits: Vec<Hit> = crate::ext_runtime::search_commands(&scoped_query)
                .into_iter()
                .map(|c| Hit::ExtCommand {
                    ext_id: c.ext_id,
                    command: c.command,
                    title: c.title,
                    subtitle: c.subtitle,
                })
                .collect();
            if !ext_hits.is_empty() {
                self.push_group(&mut top, Group::Actions, ext_hits, 6);
            }
            let app_names: Vec<String> = self.apps.iter().map(|app| app.name.clone()).collect();
            let mut control_rows: Vec<Hit> = Vec::new();
            for hit in search::controls(&scoped_query, &app_names) {
                if hit.control == search::Control::OutputDevice {
                    let devices = controls::output_devices();
                    if devices.available {
                        for (index, name) in devices.names.iter().enumerate() {
                            control_rows.push(Hit::Device {
                                id: devices.ids.get(index).cloned().unwrap_or_default(),
                                name: name.clone(),
                                active: index == devices.active,
                                available: true,
                            });
                        }
                    } else {
                        control_rows.push(Hit::Device {
                            id: String::new(),
                            name: devices.reason.to_owned(),
                            active: false,
                            available: false,
                        });
                    }
                } else {
                    control_rows.push(Hit::Control(hit));
                }
            }
            self.push_group(&mut top, Group::Controls, control_rows, CONTROLS_LIMIT);
        }
        // Smart calc: arithmetic, hex/bin, unit conversion, and #RRGGBB color.
        if (scope == ' ' || scope == '=')
            && let Some(calc) = search::evaluate_smart(scoped_raw)
        {
            self.push_group(
                &mut top,
                Group::Calc,
                vec![Hit::Calc {
                    expression: calc.expression,
                    display: calc.display,
                    copy_value: calc.copy_value,
                    subtitle: calc.subtitle,
                }],
                1,
            );
        }
        // Direct path navigation (`C:\...`, `%LOCALAPPDATA%\...`, `shell:...`).
        if scope == ' '
            && let Some(path) = search::resolve_direct_path(raw_trimmed)
        {
            let is_dir = std::path::Path::new(&path).is_dir();
            self.push_group(
                &mut top,
                Group::Files,
                vec![Hit::DirectPath { path, is_dir }],
                1,
            );
        }
        if scope == ' ' {
            let mut apps: Vec<(u32, Hit)> = self
                .apps
                .iter()
                .enumerate()
                .filter_map(|(index, app)| {
                    search::score(&app.name, &query).map(|score| (score, Hit::App(index)))
                })
                .collect();
            apps.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            if !apps.is_empty() {
                self.push_group(
                    &mut top,
                    Group::Apps,
                    apps.into_iter().map(|(_, hit)| hit).collect(),
                    APPS_LIMIT,
                );
            }
            // Merge index hits + matching Windows Recent documents (deduplicated).
            let mut file_hits: Vec<Hit> = (0..self.files.len()).map(Hit::File).collect();
            let mut recent_matches: Vec<(u32, usize)> = self
                .recent_docs
                .iter()
                .enumerate()
                .filter_map(|(idx, doc)| {
                    let s = search::score(&doc.name, &query)?;
                    let p_low = doc.path.to_string_lossy().to_ascii_lowercase();
                    let dup = self
                        .files
                        .iter()
                        .any(|f| f.path.to_ascii_lowercase() == p_low);
                    (!dup).then_some((s, idx))
                })
                .collect();
            recent_matches.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, idx) in recent_matches.into_iter().take(4) {
                file_hits.push(Hit::RecentDoc(idx));
            }
            if !file_hits.is_empty() {
                self.push_group(&mut top, Group::Files, file_hits, FILE_LIMIT);
            }
        }
        if scope == ' ' || scope == '@' {
            let mut windows: Vec<(u32, Hit)> = self
                .windows
                .iter()
                .enumerate()
                .filter_map(|(index, window)| {
                    if scoped_query.is_empty() {
                        return Some((100, Hit::Window(index)));
                    }
                    let by_title = search::score(&window.title, &scoped_query);
                    let by_process =
                        search::score(&window.process, &scoped_query).map(|score| score * 3 / 4);
                    by_title
                        .max(by_process)
                        .map(|score| (score, Hit::Window(index)))
                })
                .collect();
            windows.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            if !windows.is_empty() {
                self.push_group(
                    &mut top,
                    Group::Windows,
                    windows.into_iter().map(|(_, hit)| hit).collect(),
                    WINDOWS_LIMIT,
                );
            }
        }
        if scope == ' ' || scope == '>' {
            let settings = hits_from(search::settings(&scoped_query));
            if !settings.is_empty() {
                self.push_group(&mut top, Group::Settings, settings, SETTINGS_LIMIT);
            }
            let env_hits: Vec<Hit> = search::env_vars(scoped_raw, 5)
                .into_iter()
                .map(|(name, value)| Hit::EnvVar { name, value })
                .collect();
            if !env_hits.is_empty() {
                self.push_group(&mut top, Group::Settings, env_hits, 5);
            }
            let actions = hits_from(search::actions(&scoped_query));
            if !actions.is_empty() {
                self.push_group(&mut top, Group::Actions, actions, ACTIONS_LIMIT);
            }
        }
        if self.selectable.is_empty() {
            self.push_note(&mut top, "没有匹配的结果。");
        }
        self.content_h = top + self.px(LIST_PAD);
        self.selected = (!self.selectable.is_empty()).then_some(0);
    }

    /// Ask the index service for the current query, once per distinct query.
    ///
    /// Runs off-thread and answers with [`WM_APP_FILES`]. The previous results
    /// are cleared first: showing paths that no longer match the query is
    /// worse than showing none for the few milliseconds the lookup takes.
    /// Resolves the active natural-language query from local rules or a cached
    /// `?` AI answer. Pure in-memory computation (0ms on the UI thread).
    fn current_nl_parsed(&self) -> Option<crate::search_nl::NlQuery> {
        if self.mode != Mode::Search {
            return None;
        }
        let raw = self.query.trim();
        if raw.is_empty() || raw.starts_with(['>', '@', '=']) {
            return None;
        }
        if let Some(inner) = raw.strip_prefix('?') {
            let inner = inner.trim();
            if inner.is_empty() {
                return None;
            }
            let local = crate::search_nl::parse_local(inner);
            if let Some(ai) = self.nl_ai_results.get(raw)
                && (ai.has_structured() || !ai.keywords.is_empty())
            {
                return Some(ai.clone());
            }
            return Some(local);
        }
        Some(crate::search_nl::parse_local(raw))
    }

    fn current_nl_filter(&self) -> Option<crate::search_nl::NlQuery> {
        let q = self.current_nl_parsed()?;
        let is_question = self.query.trim_start().starts_with('?');
        let file_ok = if is_question {
            q.action.is_none()
                && (q.modified_days.is_some()
                    || q.min_size_bytes.is_some()
                    || q.max_size_bytes.is_some()
                    || q.older_than_days.is_some()
                    || !q.extensions.is_empty()
                    || !crate::search_nl::filename_keywords(&q).is_empty())
        } else {
            crate::search_nl::is_nl_file_query(&q)
        };
        file_ok.then_some(q)
    }

    fn current_nl_action_hit(&self) -> Option<Hit> {
        let q = self.current_nl_parsed()?;
        let code = q.action.as_deref()?;
        Some(match code {
            "lock" => Hit::Action(Action::Lock, "锁定屏幕".to_owned()),
            "sleep" => Hit::Action(Action::Sleep, "睡眠".to_owned()),
            "empty_bin" => Hit::Action(Action::EmptyTrash, "清空回收站".to_owned()),
            "toggle_focus" => {
                Hit::ShellAction(ShellAction::ToggleFocus, "专注模式（切换勿扰）".to_owned())
            }
            "open_drop" => Hit::ShellAction(ShellAction::OpenDrop, "手机传文件（扫码闪传）".to_owned()),
            _ => return None,
        })
    }

    fn request_files(&mut self) {
        let nl = self.current_nl_filter();
        let nl_action_only = self.current_nl_action_hit().is_some()
            && nl.is_none();
        let content_explicit = content_prefix_query(&self.query);
        let raw_query = if let Some(rest) = content_explicit {
            format!("CONTENT:{rest}")
        } else if nl.is_some() || nl_action_only {
            let trimmed = self.query.trim();
            let q_for_index = if let Some(q) = &nl {
                let qs = crate::search_nl::index_queries(q);
                if qs.is_empty() {
                    crate::search_nl::filename_keywords(q).join(" ")
                } else {
                    // Individual extension queries are expanded in worker; pass
                    // a non-empty marker term for logging/dedup.
                    qs.first().cloned().unwrap_or_default()
                }
            } else {
                String::new()
            };
            format!("NL:{q_for_index}:{trimmed}")
        } else {
            self.query.trim().to_owned()
        };
        if raw_query == self.files_query {
            return;
        }
        self.files_query = raw_query.clone();

        // Kick off `?` AI search once per distinct `?...` query (400ms debounce
        // on the worker, off the UI thread).
        let raw_trimmed = self.query.trim();
        if let Some(inner) = raw_trimmed.strip_prefix('?') {
            let inner_trimmed = inner.trim();
            if !inner_trimmed.is_empty()
                && self.nl_ai_requested_for != raw_trimmed
                && self.ai_flags.0
                && self.ai_flags.2
            {
                self.nl_ai_requested_for = raw_trimmed.to_owned();
                self.nl_ai_seq = self.nl_ai_seq.wrapping_add(1);
                if let Some(tx) = nl_ai_tx() {
                    let _ = tx.send((self.hwnd.0 as isize, self.nl_ai_seq, inner_trimmed.to_owned()));
                }
            }
        }

        if nl_action_only {
            self.files.clear();
            self.content_snippets.clear();
            return;
        }
        if self.query.trim().is_empty() {
            self.files.clear();
            self.content_snippets.clear();
            return;
        }
        if !self.files_ready && content_explicit.is_none() {
            self.files.clear();
            self.content_snippets.clear();
            probe_index(self.hwnd.0 as isize);
            return;
        }

        self.file_seq = self.file_seq.wrapping_add(1);
        let seq = self.file_seq;
        let hwnd = self.hwnd.0 as isize;
        let (query_for_worker, content_mode) = if let Some(rest) = content_explicit {
            (rest.to_owned(), ContentJobMode::Only)
        } else if nl.is_some() {
            // Worker ignores plain string in favor of `nl` structured queries.
            (
                nl.as_ref()
                    .and_then(|q| crate::search_nl::index_queries(q).into_iter().next())
                    .unwrap_or_else(|| raw_query.clone()),
                ContentJobMode::Off,
            )
        } else {
            let mode = if content_auto_eligible(&self.query) {
                ContentJobMode::Auto
            } else {
                ContentJobMode::Off
            };
            (self.query.trim().to_owned(), mode)
        };
        if let Some(tx) = file_search_tx() {
            let _ = tx.send((hwnd, seq, query_for_worker, nl, content_mode));
        }
    }

    /// Clipboard rows: one card per entry, no group headings.
    ///
    /// The design calls the list a shelf, not an archive — so there is no date
    /// grouping and no type tabs. Typing filters; it does not search a second
    /// corpus. Filtering is a plain substring match because 500 entries is a
    /// few megabytes of text, and an index for that would cost more than it
    /// saves.
    fn gather_clips(&mut self) {
        self.rows.clear();
        self.selectable.clear();
        let query = self.query.trim().to_lowercase();
        let mut top = self.px(LIST_PAD);
        for (index, item) in self.clips.iter().enumerate() {
            if !self.clip_filter.matches(item) {
                continue;
            }
            if !query.is_empty() && !item.preview.to_lowercase().contains(&query) {
                continue;
            }
            let height = self.px(CLIP_ROW_H);
            self.selectable.push(self.rows.len());
            self.rows.push(Row {
                top,
                height,
                kind: RowKind::Item(Hit::Clip(index)),
                muted: false,
            });
            top += height;
        }
        self.content_h = (top + self.px(LIST_PAD)).max(self.body_h);
        if self.selectable.is_empty() {
            self.selected = None;
            return;
        }
        // The pointer keeps its place when the filter shortens the list, but
        // never points past the end: an ordinal into `selectable` is not an
        // index into the ring.
        let last = self.selectable.len() - 1;
        self.selected = Some(self.selected.map_or(0, |at| at.min(last)));
    }

    fn push_note(&mut self, top: &mut f32, text: &'static str) {
        let height = self.px(NOTE_H);
        self.rows.push(Row {
            top: *top,
            height,
            kind: RowKind::Note(text),
            muted: false,
        });
        *top += height;
    }

    fn push_group(&mut self, top: &mut f32, group: Group, items: Vec<Hit>, limit: usize) {
        if items.is_empty() {
            return;
        }
        if group != Group::Calc {
            let head = self.px(HEAD_H);
            self.rows.push(Row {
                top: *top,
                height: head,
                kind: RowKind::Head(group.label()),
                muted: false,
            });
            *top += head;
        }
        for hit in items.into_iter().take(limit) {
            let height = match hit {
                Hit::Calc { .. } => self.px(CALC_H),
                Hit::Clip(_) => self.px(CLIP_ROW_H),
                _ => self.px(ROW_H),
            };
            // A verb this machine cannot perform is still listed — hiding it
            // would leave the query looking unanswered — but it is not a row
            // the keyboard or the mouse can land on.
            let muted = match &hit {
                Hit::Action(action, _) => !verbs::available(*action),
                _ => false,
            };
            if !muted {
                self.selectable.push(self.rows.len());
            }
            self.rows.push(Row {
                top: *top,
                height,
                kind: RowKind::Item(hit),
                muted,
            });
            *top += height;
        }
    }

    /// The recent entries that still resolve to something this session can
    /// show. A row that no longer exists — an uninstalled app, a verb this
    /// build dropped — is skipped rather than offered dead.
    fn recent_hits(&self) -> Vec<Hit> {
        self.recent
            .iter()
            .filter_map(|entry| match entry.kind.as_str() {
                "app" => self
                    .apps
                    .iter()
                    .position(|app| app.id == entry.id)
                    .map(Hit::App),
                "setting" => Some(Hit::Setting {
                    uri: entry.id.clone(),
                    name: entry.name.clone(),
                }),
                "action" => Action::from_tag(&entry.id)
                    .map(|action| Hit::Action(action, entry.name.clone())),
                _ => None,
            })
            .collect()
    }

    /// Files a row at the head of the recent list, once per identity.
    fn remember(&mut self, hit: &Hit) {
        let entry = match hit {
            Hit::App(index) => self.apps.get(*index).map(|app| RecentEntry {
                kind: "app".to_owned(),
                id: app.id.clone(),
                name: app.name.clone(),
            }),
            Hit::Setting { uri, name } => Some(RecentEntry {
                kind: "setting".to_owned(),
                id: uri.clone(),
                name: name.clone(),
            }),
            // Power verbs live in the 操作 group, which is always there, and
            // never in the recent list — recent rows lead the empty query, and
            // "重启" parked at the top of the panel is exactly the row a
            // mis-aimed click finds first.
            Hit::Action(action, _) if power_verb(*action) => None,
            Hit::Action(action, name) => Some(RecentEntry {
                kind: "action".to_owned(),
                id: action.tag().to_owned(),
                name: name.clone(),
            }),
            // Windows are transient, a calculation is not a destination, and a
            // file is re-found by searching again — storing a path that may be
            // gone by the next launch would only produce dead rows.
            Hit::Window(_)
            | Hit::Calc { .. }
            | Hit::DirectPath { .. }
            | Hit::EnvVar { .. }
            | Hit::RecentDoc(_)
            | Hit::File(_)
            | Hit::Control(_)
            | Hit::Device { .. }
            | Hit::ShellAction(..)
            | Hit::ExtCommand { .. }
            | Hit::Clip(_) => None,
        };
        let Some(entry) = entry else {
            return;
        };
        push_recent(&mut self.recent, entry);
        save_recent(&self.recent);
    }

    /// What the shell should draw an icon from, for the rows that have one.
    fn icon_source(&self, hit: &Hit) -> Option<String> {
        match hit {
            Hit::App(index) => self.apps.get(*index).map(|app| app.id.clone()),
            Hit::Window(index) => self
                .windows
                .get(*index)
                .map(|window| window.exe.clone())
                .filter(|exe| !exe.is_empty()),
            // The shell knows how to draw a file from its path, which is all
            // `IShellItemImageFactory` needs.
            Hit::File(index) => self.files.get(*index).map(|file| file.path.clone()),
            Hit::RecentDoc(index) => self
                .recent_docs
                .get(*index)
                .map(|doc| doc.path.to_string_lossy().into_owned()),
            Hit::DirectPath { path, .. } => Some(path.clone()),
            Hit::Setting { .. }
            | Hit::Action(..)
            | Hit::Calc { .. }
            | Hit::EnvVar { .. }
            | Hit::Clip(_)
            | Hit::Control(_)
            | Hit::ShellAction(..)
            | Hit::ExtCommand { .. }
            | Hit::Device { .. } => None,
        }
    }
    /// The shell's icon for a row, painted once per size and kept. `None` for
    /// rows with no icon and for the few sources the shell cannot draw, which
    /// fall back to the letter tile.
    ///
    /// Read through `IconCache`, not `icons::load_icon`: the shell takes
    /// 10–250 ms per icon, which is the whole first keystroke's budget, while
    /// the on-disk cache the Dock already filled answers in under a millisecond.
    ///
    /// Bounded on purpose. Each entry pins a composition surface, and a session
    /// spent searching walks hundreds of distinct applications. Past `ICON_KEEP`
    /// the table is dropped whole and refilled from the disk cache, which costs
    /// about a millisecond per icon — far cheaper than an unbounded ceiling.
    fn item_icon(&mut self, hit: &Hit, side: u32) -> Option<CompositionSurfaceBrush> {
        let source = self.icon_source(hit)?;
        let key = format!("{side}:{source}");
        if let Some(cached) = self.icons.get(&key) {
            return cached.clone();
        }
        if self.icon_pending.insert(key.clone())
            && let Some(tx) = icon_load_tx()
        {
            let _ = tx.send((self.hwnd.0 as isize, key, source, side));
        }
        None
    }

    fn draw_rows(&mut self) -> Result<()> {
        self.rows_layer.Children()?.RemoveAll()?;
        let pad = self.px(LIST_PAD);
        // Copied out first: drawing a real icon fills the icon cache, which
        // needs the panel mutably while the list is being walked.
        let jobs: Vec<(f32, RowKind, bool)> = self
            .rows
            .iter()
            .map(|row| (row.top - self.scroll, row.kind.clone(), row.muted))
            .collect();
        for (y, kind, muted) in jobs {
            match kind {
                RowKind::Head(text) => {
                    let label = self.gfx.text_brush_colored_fitted(
                        text,
                        self.scale,
                        HEAD_SIZE,
                        Weight::Semibold,
                        self.palette.ink3,
                        self.list_width() - pad * 2.0,
                    )?;
                    let visual =
                        self.sprite_at(&label, pad + self.px(ROW_INSET), y + self.px(8.0))?;
                    self.rows_layer.Children()?.InsertAtTop(&visual)?;
                }
                RowKind::Note(text) => {
                    let label = self.gfx.text_brush_colored_fitted(
                        text,
                        self.scale,
                        LABEL,
                        Weight::Regular,
                        self.palette.ink3,
                        self.list_width() - pad * 2.0,
                    )?;
                    let visual =
                        self.sprite_at(&label, pad + self.px(ROW_INSET), y + self.px(10.0))?;
                    self.rows_layer.Children()?.InsertAtTop(&visual)?;
                }
                RowKind::Item(hit) => {
                    if matches!(hit, Hit::Clip(_)) {
                        self.draw_clip_row(&hit, y)?;
                    } else {
                        self.draw_item(&hit, y, muted)?;
                    }
                }
            }
        }
        // The selection lives in the same layer; keep it under the rows.
        self.rows_layer
            .Children()?
            .InsertAtBottom(&self.selection)?;
        // The accent bar sits over everything, including the cards.
        self.rows_layer.Children()?.InsertAtTop(&self.clip_bar)?;
        self.draw_rail()?;
        if self.mode == Mode::Clipboard && self.rows.is_empty() {
            self.draw_clip_empty()?;
        }
        Ok(())
    }

    /// One clipboard card: a thumbnail slot, two lines of real content, one
    /// meta line. Nothing else — the card is a shelf label, and every extra
    /// line in it is a line of the content the user actually wanted.
    fn draw_clip_row(&mut self, hit: &Hit, y: f32) -> Result<()> {
        let Hit::Clip(index) = hit else {
            return Ok(());
        };
        let Some(item) = self.clips.get(*index).cloned() else {
            return Ok(());
        };
        let x = self.px(LIST_PAD);
        let width = self.list_width() - self.px(LIST_PAD) * 2.0;
        let height = self.px(CLIP_ROW_H);
        let thumb = self.px(CLIP_THUMB);
        let thumb_x = x + self.px(16.0);
        let thumb_y = y + ((height - thumb) / 2.0).round();
        let glyph = Self::clip_glyph_of(&item);

        // The thumbnail slot. An image wears the pixels it holds (below, once
        // the DIB is decoded); everything else wears a line drawing of its own
        // shape. A letter in a rounded tile is what every generic list looks
        // like, and this one should not look like that.
        let tint = if item.image.is_some() {
            self.palette.files_tile
        } else if item.file_count > 0 {
            self.palette.actions_tile
        } else {
            self.palette.chip
        };
        let tile = rounded(
            &self.compositor,
            thumb,
            thumb,
            self.px(CLIP_THUMB_R),
            tint,
            None,
        )?;
        tile.SetOffset(Vector3::new(thumb_x, thumb_y, 0.0))?;
        self.rows_layer.Children()?.InsertAtTop(&tile)?;

        if item.image.is_some() {
            // The pixels themselves, cropped to fill the tile. A grey square
            // where a screenshot should be hides the one fact the tile exists
            // to show, and a clipboard that holds a picture is exactly when
            // the thumbnail is worth its surface.
            if let Some(brush) = self.clip_thumb(*index, &item) {
                let picture = self.sprite_at(&brush, thumb_x, thumb_y)?;
                self.rows_layer.Children()?.InsertAtTop(&picture)?;
            } else {
                let inner = thumb - self.px(18.0);
                let mat = rounded(
                    &self.compositor,
                    inner,
                    inner,
                    self.px(7.0),
                    self.palette.ink3,
                    None,
                )?;
                mat.SetOffset(Vector3::new(
                    thumb_x + (thumb - inner) / 2.0,
                    thumb_y + (thumb - inner) / 2.0,
                    0.0,
                ))?;
                self.rows_layer.Children()?.InsertAtTop(&mat)?;
            }
        } else {
            let side = self.px(CLIP_GLYPH);
            let brush = self.gfx.clip_glyph_brush(glyph, side, self.palette.ink2)?;
            let picture = self.sprite_at(
                &brush,
                thumb_x + (thumb - brush.width) / 2.0,
                thumb_y + (thumb - brush.height) / 2.0,
            )?;
            self.rows_layer.Children()?.InsertAtTop(&picture)?;
        }

        let text_x = thumb_x + thumb + self.px(14.0);
        // A queued card gives up the width of its badge: the number is the only
        // thing on the row that can answer "in what order".
        let queued = self.queue.iter().position(|seq| *seq == item.seq);
        let slot = if queued.is_some() {
            self.px(QUEUE_SLOT)
        } else {
            0.0
        };
        // A pinned card keeps a marker of its own: the flag has to be visible
        // without opening the preview, or "why did this survive the clear"
        // has no answer on screen.
        let pin_slot = if item.pinned { self.px(PIN_SLOT) } else { 0.0 };
        let text_w = (x + width - self.px(14.0) - slot - pin_slot - text_x).max(1.0);
        let body = if item.preview.is_empty() {
            "（空）".to_string()
        } else {
            item.preview.clone()
        };
        let label = self.gfx.text_brush_clamped(
            &body,
            self.scale,
            BODY,
            Weight::Regular,
            self.palette.ink,
            text_w,
            2,
        )?;
        let label_y = y + self.px(13.0);
        let visual = self.sprite_at(&label, text_x, label_y)?;
        self.rows_layer.Children()?.InsertAtTop(&visual)?;

        let meta = format!(
            "{}  ·  {}",
            item.source.clone().unwrap_or_else(|| "未知来源".to_owned()),
            ago(item.at_ms)
        );
        let meta_brush = self.gfx.text_brush_colored_fitted(
            &meta,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
            text_w,
        )?;
        let meta_visual =
            self.sprite_at(&meta_brush, text_x, label_y + label.height + self.px(5.0))?;
        self.rows_layer.Children()?.InsertAtTop(&meta_visual)?;

        if item.pinned {
            let brush =
                self.gfx
                    .clip_glyph_brush(ClipGlyph::Pin, self.px(13.0), self.palette.accent)?;
            let right = x + width - self.px(14.0) - slot;
            let visual = self.sprite_at(
                &brush,
                (right - pin_slot + (pin_slot - brush.width) / 2.0).round(),
                (y + (height - brush.height) / 2.0).round(),
            )?;
            self.rows_layer.Children()?.InsertAtTop(&visual)?;
        }

        if let Some(nth) = queued {
            let badge = self.px(QUEUE_BADGE);
            let badge_x = (x + width - self.px(14.0) - badge).round();
            let badge_y = (y + (height - badge) / 2.0).round();
            let disc = rounded(
                &self.compositor,
                badge,
                badge,
                badge / 2.0,
                self.palette.accent,
                None,
            )?;
            disc.SetOffset(Vector3::new(badge_x, badge_y, 0.0))?;
            self.rows_layer.Children()?.InsertAtTop(&disc)?;
            // The accent is a blue in both themes: dark ink on the bright one,
            // white on the deep one. A fixed colour would vanish in one of them.
            let ink = if self.dark {
                rgba(14, 19, 25, 255)
            } else {
                rgba(255, 255, 255, 255)
            };
            let digit = self.gfx.text_brush_colored(
                &(nth + 1).to_string(),
                self.scale,
                crate::type_scale::MICRO,
                Weight::Semibold,
                ink,
            )?;
            let visual = self.sprite_at(
                &digit,
                (badge_x + (badge - digit.width) / 2.0).round(),
                (badge_y + (badge - digit.height) / 2.0).round(),
            )?;
            self.rows_layer.Children()?.InsertAtTop(&visual)?;
        }
        Ok(())
    }

    /// Adds the selected card to the queue, or takes it out again.
    ///
    /// Returns whether anything moved, so a caller that only paints does not
    /// repaint for a keystroke that did nothing.
    fn toggle_queue(&mut self) -> bool {
        let Some(index) = self.selected_clip() else {
            return false;
        };
        let Some(seq) = self.clips.get(index).map(|item| item.seq) else {
            return false;
        };
        match self.queue.iter().position(|queued| *queued == seq) {
            Some(at) => {
                self.queue.remove(at);
            }
            None => self.queue.push(seq),
        }
        true
    }

    /// The ring position of the selected card.
    fn selected_clip(&self) -> Option<usize> {
        let row = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index))?;
        match &row.kind {
            RowKind::Item(Hit::Clip(index)) => Some(*index),
            _ => None,
        }
    }

    /// The selected entry as the snapshot saw it.
    fn selected_clip_item(&self) -> Option<Summary> {
        self.selected_clip()
            .and_then(|index| self.clips.get(index).cloned())
    }

    /// Re-reads the ring after an edit and repaints everything that carries it.
    ///
    /// The list is a snapshot, and every index in it — rows, thumbnails, the
    /// preview cache — points into that snapshot. A delete invalidates all of
    /// them at once, so the snapshot is replaced rather than patched: patching
    /// would mean rebuilding the same maps by hand and getting one of them
    /// wrong.
    fn refresh_clips(&mut self) -> Result<()> {
        self.clips = clipboard::summaries();
        let live: std::collections::HashSet<u32> = self.clips.iter().map(|i| i.seq).collect();
        self.queue.retain(|seq| live.contains(seq));
        self.clip_thumbs.retain(|seq, _| live.contains(seq));
        self.clip_detail = None;
        self.clip_picture = None;
        self.gather_clips();
        self.draw_rows()?;
        self.place_selection()?;
        self.draw_preview()?;
        self.draw_foot()?;
        self.draw_queue_chip()
    }

    fn toggle_pin_clip(&mut self) -> Result<()> {
        let Some(item) = self.selected_clip_item() else {
            return Ok(());
        };
        if !clipboard::set_pinned(item.seq, !item.pinned) {
            // Gone between the snapshot and the press (evicted by a copy that
            // arrived a moment ago). Re-read and say nothing: the card leaving
            // the list is the answer.
            return self.refresh_clips();
        }
        crate::trace::trace!("clipboard: pin seq={} -> {}", item.seq, !item.pinned);
        self.clear_armed = false;
        self.refresh_clips()
    }

    fn delete_clip(&mut self) -> Result<()> {
        let Some(item) = self.selected_clip_item() else {
            return Ok(());
        };
        if !clipboard::remove(item.seq) {
            return self.refresh_clips();
        }
        crate::trace::trace!("clipboard: 删除 seq={}", item.seq);
        self.clip_thumbs.remove(&item.seq);
        self.clear_armed = false;
        self.refresh_clips()
    }

    fn clear_clips(&mut self) -> Result<()> {
        let dropped = clipboard::clear_unpinned();
        crate::trace::trace!(
            "clipboard: 清空 {dropped} 条，留 {} 条钉住",
            clipboard::len()
        );
        self.clip_thumbs.clear();
        self.refresh_clips()
    }

    /// Runs one pill. "Clear" takes two presses, like the power verbs: the
    /// button is one pixel from "delete", and clearing is the one action here
    /// that cannot be undone by copying again.
    fn run_clip_action(&mut self, action: ClipAction) -> Result<()> {
        match action {
            ClipAction::Pin => self.toggle_pin_clip(),
            ClipAction::Delete => self.delete_clip(),
            ClipAction::Clear if self.clear_armed => {
                self.clear_armed = false;
                self.clear_clips()
            }
            ClipAction::Clear => {
                self.clear_armed = true;
                self.draw_preview()
            }
        }
    }

    /// Puts the head of the queue on the clipboard and pastes it.
    ///
    /// The entry goes to the clipboard first and the keystroke follows, in that
    /// order and with nothing in between: `Ctrl+V` reaches the application that
    /// had the foreground, and by the time it does the clipboard already holds
    /// what the queue promised.
    fn paste_next(&mut self) -> Result<()> {
        // Anything evicted since the queue was built cannot be pasted, and a
        // head that cannot be pasted must not block the rest.
        loop {
            let Some(seq) = self.queue.first().copied() else {
                return Ok(());
            };
            self.queue.remove(0);
            let Some(entry) = clipboard::by_seq(seq) else {
                crate::trace::trace!("queue: seq={seq} 已经不在历史里，跳过");
                continue;
            };
            // A failed write must not be followed by a keystroke: the paste
            // would land with whatever was on the clipboard before, which is
            // worse than not pasting at all. The entry keeps its place at the
            // head and the next press tries again.
            if let Err(error) = clipboard::restore(&entry) {
                self.queue.insert(0, seq);
                crate::trace::trace!("queue: restore 失败，{error}");
                return Ok(());
            }
            crate::trace::trace!("queue: paste seq={seq} left={}", self.queue.len());
            break;
        }
        let was_open = self.open;
        // The badge of what was just pasted disappears now, not on the next
        // open: the panel may still be fading out in front of the user.
        if was_open {
            self.draw_rows()?;
            self.draw_foot()?;
            self.draw_queue_chip()?;
            self.hide();
        }
        // SAFETY: Our own window and one of our own timer ids; `WM_TIMER`
        // kills it on the first tick.
        unsafe {
            let delay = if was_open {
                QUEUE_CLOSING_DELAY
            } else {
                QUEUE_DELAY
            };
            let _ = SetTimer(Some(self.hwnd), QUEUE_TIMER, delay, None);
        }
        Ok(())
    }

    /// Which rail icon a point is on, if any.
    fn rail_hit(&self, x: f32, y: f32) -> Option<ClipFilter> {
        if self.mode != Mode::Clipboard || x > self.rail_width() {
            return None;
        }
        let top = self.body_top();
        if y < top || y > top + self.body_h {
            return None;
        }
        let side = self.px(RAIL_ICON);
        let step = side + self.px(RAIL_GAP);
        let mut item_y = top + self.px(RAIL_PAD);
        for (n, filter) in ClipFilter::ALL.into_iter().enumerate() {
            if n == 1 {
                item_y += self.px(RAIL_SEP_H);
            }
            if y >= item_y && y < item_y + step {
                return Some(filter);
            }
            item_y += step;
        }
        None
    }

    /// Switches the rail's filter and redraws what depends on it.
    fn set_filter(&mut self, filter: ClipFilter) -> Result<()> {
        if self.clip_filter == filter {
            return Ok(());
        }
        self.clip_filter = filter;
        self.scroll = 0.0;
        self.rebuild()
    }

    /// Builds the rail's six glyphs, in both inks.
    ///
    /// Rasterised once per theme, not once per filter: the icons do not change,
    /// only which one wears the wash. Twelve small surfaces hold still for the
    /// life of the process, and switching a filter costs a dozen visual rewires
    /// instead of twelve glyph runs.
    fn rebuild_rail_icons(&mut self) -> Result<()> {
        let side = self.px(RAIL_GLYPH);
        let mut icons = Vec::with_capacity(ClipFilter::ALL.len());
        for filter in ClipFilter::ALL {
            let dim = self
                .gfx
                .clip_glyph_brush(filter.glyph(), side, self.palette.ink2)?;
            let lit = self
                .gfx
                .clip_glyph_brush(filter.glyph(), side, self.palette.ink)?;
            icons.push((filter, dim, lit));
        }
        self.rail_icons = icons;
        self.rail_key = None;
        Ok(())
    }

    /// Prints the visual tree, for the day a sprite appears that nothing drew.
    ///
    /// Off unless `WINOVA_SEARCH_DUMP` is set. A leaked visual is invisible to
    /// the code that made it — the question is always "what is in there" — and
    /// the compositor is the only thing that can answer it. Only the big or the
    /// hidden are printed: a panel of a hundred sprites is a wall of text, and
    /// an unexpected one is generally both.
    fn dump_visuals(&self, label: &str) {
        fn layer(name: &str, visual: &ContainerVisual) {
            let Ok(children) = visual.Children() else {
                return;
            };
            let count = children.Count().unwrap_or(0);
            eprintln!("[dump] {name}: {count}");
            let Ok(mut walker) = children.First() else {
                return;
            };
            let mut index = 0;
            loop {
                let Ok(child) = walker.Current() else {
                    break;
                };
                let size = child.Size().unwrap_or_default();
                let offset = child.Offset().unwrap_or_default();
                let visible = child.IsVisible().unwrap_or(true);
                let opacity = child.Opacity().unwrap_or(1.0);
                if size.X > 120.0 || size.Y > 120.0 || !visible {
                    eprintln!(
                        "[dump]   {name}[{index}] {:.0}x{:.0} @({:.0},{:.0}) vis={visible} op={opacity:.2}",
                        size.X, size.Y, offset.X, offset.Y
                    );
                }
                index += 1;
                if !walker.MoveNext().unwrap_or(false) {
                    break;
                }
            }
        }
        eprintln!("[dump] --- {label}");
        layer("content", &self.content);
        layer("viewport", &self.viewport);
        layer("rows", &self.rows_layer);
        layer("preview", &self.preview);
        layer("rail", &self.rail);
        layer("plate", &self.plate);
    }

    /// The rail: one icon per content type, the current one on a wash.
    ///
    /// Skipped unless the filter or the theme moved, because `draw_rows` runs on
    /// every keystroke and the rail does not depend on the query.
    fn draw_rail(&mut self) -> Result<()> {
        if self.mode != Mode::Clipboard {
            self.rail.SetIsVisible(false)?;
            self.rail_key = None;
            return Ok(());
        }
        self.rail.SetIsVisible(true)?;
        let key = (self.clip_filter, self.dark);
        if self.rail_key == Some(key) {
            return Ok(());
        }
        self.rail_key = Some(key);
        if self.rail_icons.is_empty() {
            self.rebuild_rail_icons()?;
        }
        self.rail.Children()?.RemoveAll()?;
        let side = self.px(RAIL_ICON);
        let step = side + self.px(RAIL_GAP);
        let column = self.px(RAIL_W);
        let mut y = self.px(RAIL_PAD);
        let mut icons = self.rail_icons.clone();
        for (n, (filter, dim, lit)) in icons.drain(..).enumerate() {
            // Between "everything" and "one kind": the first is a scope, the
            // ones under it are types.
            if n == 1 {
                let sep = self.compositor.CreateSpriteVisual()?;
                sep.SetSize(Vector2::new(self.px(20.0), self.px(RULE)))?;
                sep.SetBrush(
                    &self
                        .compositor
                        .CreateColorBrushWithColor(self.palette.rule)?,
                )?;
                sep.SetOffset(Vector3::new(
                    ((column - self.px(20.0)) / 2.0).round(),
                    (y + self.px(3.0)).round(),
                    0.0,
                ))?;
                self.rail.Children()?.InsertAtTop(&sep)?;
                y += self.px(RAIL_SEP_H);
            }
            let on = filter == self.clip_filter;
            if on {
                let wash = rounded(
                    &self.compositor,
                    side,
                    side,
                    self.px(9.0),
                    self.palette.sel,
                    None,
                )?;
                wash.SetOffset(Vector3::new(
                    ((column - side) / 2.0).round(),
                    y.round(),
                    0.0,
                ))?;
                self.rail.Children()?.InsertAtTop(&wash)?;
            }
            let brush = if on { &lit } else { &dim };
            let glyph = self.sprite_at(
                brush,
                ((column - brush.width) / 2.0).round(),
                (y + (side - brush.height) / 2.0).round(),
            )?;
            self.rail.Children()?.InsertAtTop(&glyph)?;
            y += step;
        }
        Ok(())
    }

    /// The footer: what the list holds, and what the keys do.
    ///
    /// Recomputed only when its text would change. It is drawn from the same
    /// `rebuild` that runs on every keystroke, and two glyph runs per character
    /// is two more surfaces per character.
    fn draw_foot(&mut self) -> Result<()> {
        let (left, hint) = match self.mode {
            Mode::Clipboard => {
                let shown: Vec<&Summary> = self
                    .clips
                    .iter()
                    .filter(|item| self.clip_filter.matches(item))
                    .collect();
                let bytes: usize = shown.iter().map(|item| item.total_bytes).sum();
                let pinned = shown.iter().filter(|item| item.pinned).count();
                let count = if pinned > 0 {
                    format!(
                        "{} 条  ·  {} 钉住  ·  {}",
                        shown.len(),
                        pinned,
                        bytes_text(bytes)
                    )
                } else {
                    format!("{} 条  ·  {}", shown.len(), bytes_text(bytes))
                };
                let hint: &'static str = if self.clip_ai_enabled_for_selected() {
                    "↑↓ 选择 · Tab 排队 · Alt+T/S/P/B AI处理 · Esc"
                } else {
                    "↑↓ 选择  ·  Tab 排队  ·  Alt+V 粘贴  ·  ^Del 删除  ·  Esc 关闭"
                };
                (count, hint)
            }
            Mode::Search => (
                format!("{} 项结果", self.selectable.len()),
                "↑↓ 选择  ·  Enter 打开  ·  Esc 关闭",
            ),
        };
        let key = (left.clone(), hint.to_owned(), self.queue.len());
        if self.foot_key.as_ref() == Some(&key) {
            return Ok(());
        }
        self.foot_key = Some(key);
        let width = self.width;
        let height = self.px(FOOT_H);
        let y = self.body_top() + self.body_h + self.px(RULE);
        let pad = self.px(FOOT_PAD);
        let label = self.gfx.text_brush_colored_fitted(
            &left,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
            width / 2.0,
        )?;
        self.foot_left
            .SetSize(Vector2::new(label.width, label.height))?;
        self.foot_left.SetBrush(&label.brush)?;
        self.foot_left.SetOffset(Vector3::new(
            pad,
            (y + (height - label.height) / 2.0).round(),
            0.0,
        ))?;
        let right = self.gfx.text_brush_colored_fitted(
            hint,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
            width / 2.0,
        )?;
        self.foot_hint
            .SetSize(Vector2::new(right.width, right.height))?;
        self.foot_hint.SetBrush(&right.brush)?;
        self.foot_hint.SetOffset(Vector3::new(
            (width - pad - right.width).round(),
            (y + (height - right.height) / 2.0).round(),
            0.0,
        ))?;
        Ok(())
    }

    /// The queue's count, in the field's trailing slot.
    fn draw_queue_chip(&mut self) -> Result<()> {
        if self.queue.is_empty() {
            self.queue_chip.SetIsVisible(false)?;
            self.queue_text.SetIsVisible(false)?;
            self.queue_dot.SetIsVisible(false)?;
            return Ok(());
        }
        let text = format!("队列 {}", self.queue.len());
        let label = self.gfx.text_brush_colored(
            &text,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink2,
        )?;
        // A dot and a gap on the left, the rhythm the design's pill has.
        let dot = self.px(6.0);
        let gap = self.px(7.0);
        let pad = self.px(10.0);
        let chip_w = (pad * 2.0 + dot + gap + label.width).round();
        let chip_h = self.px(24.0);
        let chip_x = (self.width - self.px(20.0) - self.px(30.0) - self.px(8.0) - chip_w).round();
        let chip_y = ((self.field_h() - chip_h) / 2.0).round();
        self.queue_chip.SetSize(Vector2::new(chip_w, chip_h))?;
        self.queue_chip_geometry
            .SetSize(Vector2::new(chip_w, chip_h))?;
        self.queue_chip
            .SetOffset(Vector3::new(chip_x, chip_y, 0.0))?;
        self.queue_chip.SetIsVisible(true)?;
        self.queue_dot.SetSize(Vector2::new(dot, dot))?;
        self.queue_dot.SetOffset(Vector3::new(
            (chip_x + pad).round(),
            (chip_y + (chip_h - dot) / 2.0).round(),
            0.0,
        ))?;
        self.queue_dot.SetIsVisible(true)?;
        self.queue_text
            .SetSize(Vector2::new(label.width, label.height))?;
        self.queue_text.SetBrush(&label.brush)?;
        self.queue_text.SetOffset(Vector3::new(
            (chip_x + pad + dot + gap).round(),
            (chip_y + (chip_h - label.height) / 2.0).round(),
            0.0,
        ))?;
        self.queue_text.SetIsVisible(true)?;
        Ok(())
    }

    /// Which line drawing a card wears, from the shape of what was copied.
    ///
    /// Deliberately crude: this is a decoration, and a misread costs a bracket on a
    /// sentence. Only the first line is inspected, because a paste is one thing and
    /// its first line is what names it.
    fn clip_glyph_of(item: &Summary) -> ClipGlyph {
        if item.file_count > 0 {
            return ClipGlyph::Folder;
        }
        let head = item.preview.trim_start();
        let first = head.lines().next().unwrap_or_default().trim();
        // A command is a verb the shell owns, at the very front of the line.
        const COMMANDS: [&str; 14] = [
            "cargo",
            "npm",
            "pnpm",
            "yarn",
            "git",
            "dotnet",
            "node",
            "python",
            "python3",
            "pip",
            "pwsh",
            "powershell",
            "cmd",
            "sudo",
        ];
        // A link is text too, and the only way to tell is how it starts.
        let lowered = first.to_lowercase();
        for prefix in ["http://", "https://", "www.", "ftp://", "mailto:"] {
            if lowered.starts_with(prefix) {
                return ClipGlyph::Link;
            }
        }
        let verb = first.split_whitespace().next().unwrap_or_default();
        let verb = verb.trim_end_matches(".exe").to_lowercase();
        if COMMANDS.contains(&verb.as_str()) {
            return ClipGlyph::Terminal;
        }
        let code = head.contains('{')
            || head.contains("=>")
            || head.contains("->")
            || head.contains("::")
            || head.contains("</")
            || head.contains("();");
        if code {
            return ClipGlyph::Code;
        }
        ClipGlyph::Doc
    }

    /// Nothing to show — either the ring is empty or the query matched nothing.
    ///
    /// The two are different sentences and the same layout. What they must never
    /// differ in is *why* the ring is empty: an entry withheld as a secret looks
    /// exactly like a ring that was never used, because a state saying "a secret
    /// was skipped" is itself the disclosure. `withheld()` is a counter for the
    /// log, never a badge here.
    fn draw_clip_empty(&mut self) -> Result<()> {
        let width = self.list_width();
        let typed = !self.query.trim().is_empty();
        let (headline, detail) = if typed {
            (
                "没有匹配的条目".to_owned(),
                "换个词试试 · 搜索框按 Esc 清空",
            )
        } else if self.clip_filter != ClipFilter::All {
            // The rail narrowed the shelf to nothing: that is a different
            // sentence from "nothing has ever been copied", and it points at
            // the rail, which is where the state came from.
            (
                format!("还没有{}", self.clip_filter.label()),
                "左边换一个类型 · 复制过的内容会自动归类",
            )
        } else {
            ("还没有内容".to_owned(), "复制的东西会出现在这里 · 密码不会")
        };
        let title = self.gfx.text_brush_colored(
            &headline,
            self.scale,
            LABEL,
            Weight::Regular,
            self.palette.ink2,
        )?;
        let sub = self.gfx.text_brush_colored(
            detail,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
        )?;
        let mark =
            self.gfx
                .clip_glyph_brush(ClipGlyph::Doc, self.px(EMPTY_MARK), self.palette.ink3)?;
        let gap = self.px(8.0);
        let total = mark.height + self.px(15.0) + title.height + gap + sub.height;
        let top = ((self.body_h - total) / 2.0).round();
        let mark_visual = self.sprite_at(&mark, ((width - mark.width) / 2.0).round(), top)?;
        self.rows_layer.Children()?.InsertAtTop(&mark_visual)?;
        let title_y = top + mark.height + self.px(15.0);
        let title_visual =
            self.sprite_at(&title, ((width - title.width) / 2.0).round(), title_y)?;
        self.rows_layer.Children()?.InsertAtTop(&title_visual)?;
        let sub_visual = self.sprite_at(
            &sub,
            ((width - sub.width) / 2.0).round(),
            title_y + title.height + gap,
        )?;
        self.rows_layer.Children()?.InsertAtTop(&sub_visual)?;
        Ok(())
    }

    /// Full text and file paths for one entry, cloned once per selection.
    fn clip_detail_of(&mut self, index: usize) -> (Option<String>, Vec<String>) {
        if let Some((cached, text, files)) = &self.clip_detail {
            if *cached == index {
                return (text.clone(), files.clone());
            }
        }
        let entry = clipboard::entry(index);
        let text = entry.as_ref().and_then(|entry| entry.text.clone());
        let files = entry
            .as_ref()
            .map(|entry| {
                entry
                    .files
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.clip_detail = Some((index, text.clone(), files.clone()));
        (text, files)
    }

    /// The pane-sized picture for the selected image entry.
    ///
    /// One slot, because one entry is selected: the cache exists so scrolling
    /// the list does not re-upload a full screenshot every frame, and a second
    /// slot would only ever hold a picture nothing is drawing.
    fn clip_picture(
        &mut self,
        index: usize,
        item: &Summary,
        width: f32,
        height: f32,
    ) -> Option<crate::gfx::LabelBrush> {
        if let Some((seq, cached_w, cached_h, brush)) = &self.clip_picture {
            if *seq == item.seq
                && (*cached_w - width).abs() < 0.5
                && (*cached_h - height).abs() < 0.5
            {
                return Some(brush.clone());
            }
        }
        let entry = clipboard::entry(index)?;
        let (bgra, source_width, source_height) = clipboard::image_bgra(&entry)?;
        let scale = (width / source_width as f32).min(height / source_height as f32);
        let (draw_w, draw_h) = (
            (source_width as f32 * scale).round().max(1.0),
            (source_height as f32 * scale).round().max(1.0),
        );
        let brush = self
            .gfx
            .image_brush_masked(
                &bgra,
                source_width,
                source_height,
                muelle_canvas::Rect::new(
                    ((width - draw_w) / 2.0).floor(),
                    ((height - draw_h) / 2.0).floor(),
                    draw_w,
                    draw_h,
                ),
                muelle_canvas::Rect::new(0.0, 0.0, width, height),
                self.px(8.0),
            )
            .ok()?;
        self.clip_picture = Some((item.seq, width, height, brush.clone()));
        Some(brush)
    }

    /// The tile-sized picture for an image entry, decoded on first sight.
    ///
    /// Cropped to fill rather than letterboxed: a 16:9 screenshot in a square
    /// tile leaves two grey bars, and the tile is 56 px — a bar is half of it.
    /// Entries whose DIB this build cannot decode get nothing back, and the row
    /// keeps its plain tile.
    fn clip_thumb(&mut self, index: usize, item: &Summary) -> Option<crate::gfx::LabelBrush> {
        if let Some(brush) = self.clip_thumbs.get(&item.seq) {
            return Some(brush.clone());
        }
        // Surfaces are pinned for the life of the process; a long session would
        // collect one per picture ever copied. The snapshot is a screenful.
        if self.clip_thumbs.len() >= 64 {
            self.clip_thumbs.clear();
        }
        let entry = clipboard::entry(index)?;
        let (bgra, width, height) = clipboard::image_bgra(&entry)?;
        let side = self.px(CLIP_THUMB);
        let scale = (side / width as f32).max(side / height as f32);
        let (draw_w, draw_h) = (width as f32 * scale, height as f32 * scale);
        let brush = self
            .gfx
            .image_brush_masked(
                &bgra,
                width,
                height,
                muelle_canvas::Rect::new(
                    (side - draw_w) / 2.0,
                    (side - draw_h) / 2.0,
                    draw_w,
                    draw_h,
                ),
                muelle_canvas::Rect::new(0.0, 0.0, side, side),
                self.px(CLIP_THUMB_R),
            )
            .ok()?;
        self.clip_thumbs.insert(item.seq, brush.clone());
        Some(brush)
    }

    fn draw_item(&mut self, hit: &Hit, y: f32, muted: bool) -> Result<()> {
        let x = self.px(LIST_PAD);
        let width = self.left_width() - self.px(LIST_PAD) * 2.0;
        if let Hit::Calc {
            expression,
            display,
            ..
        } = hit
        {
            let big = self.gfx.text_brush_colored(
                display,
                self.scale,
                HERO_ICON,
                Weight::Semibold,
                self.palette.accent,
            )?;
            let value_x = x + self.px(ROW_INSET);
            let value_y = y + self.px(6.0);
            let visual = self.sprite_at(&big, value_x, value_y)?;
            self.rows_layer.Children()?.InsertAtTop(&visual)?;
            let expr = self.gfx.text_brush_colored_fitted(
                &format!("= {expression}"),
                self.scale,
                BODY,
                Weight::Regular,
                self.palette.ink3,
                width - self.px(ROW_INSET) * 2.0,
            )?;
            let expr_visual = self.sprite_at(&expr, value_x, value_y + big.height)?;
            self.rows_layer.Children()?.InsertAtTop(&expr_visual)?;
            return Ok(());
        }
        // 控件行 / 设备行单独绘制：要置灰、画右侧滑块开关，且标题宽度
        // 要让出交互区，因此不走通用 describe 路径。
        if let Hit::Control(hit) = hit {
            return self.draw_control_row(hit, y, x, width);
        }
        if let Hit::Device {
            name,
            active,
            available,
            ..
        } = hit
        {
            return self.draw_device_row(name, *active, *available, y, x, width);
        }
        let (name, mut sub, tile, badge) = self.describe(hit);
        // A muted row says why it is muted, or it looks like a rendering bug.
        if muted && sub.is_empty() {
            sub = "未启用".to_owned();
        }
        let icon = self.px(ICON);
        let text_x = x + self.px(ROW_INSET) + icon + self.px(12.0);
        let text_max = width - (text_x - x) - self.px(ROW_INSET);
        // Paths are cut here rather than by the renderer: DirectWrite trims the
        // end, and the end of a path is the folder — the part that tells two
        // entries apart. Application rows carry a shortcut path and get the same
        // treatment, so the two groups do not trim in different directions.
        let is_content_snippet = if let Hit::File(index) = hit {
            self.files
                .get(*index)
                .is_some_and(|f| self.content_snippets.contains_key(&f.path.to_ascii_lowercase()))
        } else {
            false
        };
        if !is_content_snippet
            && matches!(hit, Hit::File(_) | Hit::App(_) | Hit::RecentDoc(_) | Hit::DirectPath { .. })
        {
            sub = fit_path(&sub, text_max, SUB_SIZE * self.scale);
        }
        let icon_y = y + ((self.px(ROW_H) - icon) / 2.0).round();
        let icon_x = x + self.px(ROW_INSET);
        if let Some(brush) = self.item_icon(hit, icon as u32) {
            let visual = self.compositor.CreateSpriteVisual()?;
            visual.SetSize(Vector2::new(icon, icon))?;
            visual.SetBrush(&brush)?;
            visual.SetOffset(Vector3::new(icon_x, icon_y, 0.0))?;
            self.rows_layer.Children()?.InsertAtTop(&visual)?;
        } else {
            // Settings pages and verbs have no icon of their own, and a source
            // the shell refuses still needs something in the slot.
            let card = rounded(&self.compositor, icon, icon, self.px(6.5), tile, None)?;
            card.SetOffset(Vector3::new(icon_x, icon_y, 0.0))?;
            self.rows_layer.Children()?.InsertAtTop(&card)?;
            let badge_brush = self.gfx.text_brush_colored(
                &badge,
                self.scale,
                LABEL,
                Weight::Semibold,
                self.palette.tile_ink,
            )?;
            let badge_visual = self.sprite_at(
                &badge_brush,
                icon_x + ((icon - badge_brush.width) / 2.0).round(),
                icon_y + ((icon - badge_brush.height) / 2.0).round(),
            )?;
            self.rows_layer.Children()?.InsertAtTop(&badge_visual)?;
        }

        let ink = if muted {
            self.palette.ink3
        } else {
            self.palette.ink
        };
        let title = self.gfx.text_brush_colored_fitted(
            &name,
            self.scale,
            STRONG,
            Weight::Regular,
            ink,
            text_max,
        )?;
        let title_visual = self.sprite_at(&title, text_x, y + self.px(5.0))?;
        self.rows_layer.Children()?.InsertAtTop(&title_visual)?;
        if !sub.is_empty() {
            let sub_y = y + self.px(25.0);
            if is_content_snippet {
                let raw_q = self.query.trim();
                let keyword = raw_q
                    .strip_prefix("in:")
                    .or_else(|| raw_q.strip_prefix("IN:"))
                    .or_else(|| raw_q.strip_prefix("内容:"))
                    .unwrap_or(raw_q)
                    .trim();
                let _ = self.draw_highlighted_snippet(&sub, keyword, text_x, sub_y, text_max);
            } else {
                let sub = self.gfx.text_brush_colored_fitted(
                    &sub,
                    self.scale,
                    SUB_SIZE,
                    Weight::Regular,
                    self.palette.ink3,
                    text_max,
                )?;
                let sub_visual = self.sprite_at(&sub, text_x, sub_y)?;
                self.rows_layer.Children()?.InsertAtTop(&sub_visual)?;
            }
        }
        Ok(())
    }

    /// Renders a file-content match excerpt with the matched keyword
    /// highlighted in semibold accent color (case-insensitive).
    fn draw_highlighted_snippet(
        &self,
        snippet: &str,
        keyword: &str,
        start_x: f32,
        y: f32,
        max_w: f32,
    ) -> Result<()> {
        let clean = snippet.replace(['\r', '\n', '\t'], " ");
        let clean = clean.trim();
        let needle = keyword.to_lowercase();
        let found = if !needle.is_empty() {
            clean.to_lowercase().find(&needle)
        } else {
            None
        };
        let Some(pos) = found else {
            let brush = self.gfx.text_brush_colored_fitted(
                clean,
                self.scale,
                SUB_SIZE,
                Weight::Regular,
                self.palette.ink3,
                max_w,
            )?;
            let visual = self.sprite_at(&brush, start_x, y)?;
            self.rows_layer.Children()?.InsertAtTop(&visual)?;
            return Ok(());
        };
        // Find matching character span in `clean` safely on UTF-8 boundaries.
        let lower = clean.to_lowercase();
        let char_start = lower[..pos].chars().count();
        let char_len = needle.chars().count();
        let chars: Vec<char> = clean.chars().collect();
        let prefix_chars = char_start.min(18);
        let window_start = char_start.saturating_sub(prefix_chars);
        let before: String = if window_start > 0 {
            format!(
                "…{}",
                chars[window_start..char_start].iter().collect::<String>()
            )
        } else {
            chars[..char_start].iter().collect()
        };
        let match_end = (char_start + char_len).min(chars.len());
        let matched: String = chars[char_start..match_end].iter().collect();
        let after: String = chars[match_end..].iter().collect();

        let mut cursor_x = start_x;
        let mut rem_w = max_w;

        if !before.is_empty() && rem_w > 4.0 {
            let b = self.gfx.text_brush_colored_fitted(
                &before,
                self.scale,
                SUB_SIZE,
                Weight::Regular,
                self.palette.ink3,
                rem_w,
            )?;
            let w = b.width;
            let v = self.sprite_at(&b, cursor_x, y)?;
            self.rows_layer.Children()?.InsertAtTop(&v)?;
            cursor_x += w;
            rem_w = (rem_w - w).max(0.0);
        }
        if !matched.is_empty() && rem_w > 4.0 {
            let m = self.gfx.text_brush_colored_fitted(
                &matched,
                self.scale,
                SUB_SIZE,
                Weight::Semibold,
                self.palette.accent,
                rem_w,
            )?;
            let w = m.width;
            let v = self.sprite_at(&m, cursor_x, y)?;
            self.rows_layer.Children()?.InsertAtTop(&v)?;
            cursor_x += w;
            rem_w = (rem_w - w).max(0.0);
        }
        if !after.is_empty() && rem_w > 8.0 {
            let a = self.gfx.text_brush_colored_fitted(
                &after,
                self.scale,
                SUB_SIZE,
                Weight::Regular,
                self.palette.ink3,
                rem_w,
            )?;
            let v = self.sprite_at(&a, cursor_x, y)?;
            self.rows_layer.Children()?.InsertAtTop(&v)?;
        }
        Ok(())
    }

    /// 行右侧交互矩形（rows_layer 局部坐标），返回 `(x, y, w, h)`。
    /// 滑块轨道 / 开关 / 数值都画在这里；滚轮与点击共用它做命中判定，
    /// 不再另存矩形表。`row_y` 与 `draw_item` 的 `y` 同系（行顶 - scroll）。
    fn slider_rect(&self, row_y: f32) -> (f32, f32, f32, f32) {
        let w = self.left_width() - self.px(LIST_PAD) * 2.0;
        let right = self.px(LIST_PAD) + w - self.px(ROW_INSET);
        let x = right - self.px(CONTROL_W);
        let h = self.px(TOGGLE_H).max(self.px(KNOB_H));
        let y = row_y + (self.px(ROW_H) - h) / 2.0;
        (x, y, self.px(CONTROL_W), h)
    }

    /// 把滚轮 `lParam` 的屏幕坐标换算成客户区坐标。`WM_MOUSEWHEEL` 的
    /// `lParam` 是屏幕坐标，与 `LBUTTONDOWN` / `MOUSEMOVE` 不同，不能直接用
    /// `point_of` 的结果当客户区坐标。
    fn client_point(&self, sx: f32, sy: f32) -> (f32, f32) {
        let mut point = POINT {
            x: sx as i32,
            y: sy as i32,
        };
        // SAFETY: 我们自己的窗口句柄；POINT 由调用方持有。返回值只是成功
        // 标志，转换后的点已写回 `point`，与项目里其它 ScreenToClient 一样
        // 不必检查。
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut point);
        }
        (point.x as f32, point.y as f32)
    }

    /// 当前选中行的 `Hit` 克隆（没有选中或非 Item 行为 `None`）。
    fn selected_hit(&self) -> Option<Hit> {
        self.selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index))
            .and_then(|row| match &row.kind {
                RowKind::Item(hit) => Some(hit.clone()),
                _ => None,
            })
    }

    /// 指针（客户区坐标）命中的滑块行。只看位置、不看 `selected`；仅滑块
    /// 类型的控件行算命中，不可用滑块也命中（滚轮不滚列表、只是空操作）。
    fn slider_hit(&self, cx: f32, cy: f32) -> Option<search::ControlHit> {
        let body_top = self.field_h() + self.px(RULE);
        let local_y = cy - body_top;
        for row in &self.rows {
            let (rx, ry, rw, rh) = self.slider_rect(row.top - self.scroll);
            if cx >= rx && cx <= rx + rw && local_y >= ry && local_y <= ry + rh {
                if let RowKind::Item(Hit::Control(hit)) = &row.kind
                    && matches!(
                        control_view(&hit.control, &hit.app),
                        ControlView::Slider { .. }
                    )
                {
                    return Some(hit.clone());
                }
                return None;
            }
        }
        None
    }

    /// 点击（客户区坐标）落在哪个控件交互矩形里，以及该做什么。
    fn control_click(&self, cx: f32, cy: f32) -> Option<ControlClick> {
        let body_top = self.field_h() + self.px(RULE);
        let local_y = cy - body_top;
        for row in &self.rows {
            let (rx, ry, rw, rh) = self.slider_rect(row.top - self.scroll);
            if cx >= rx && cx <= rx + rw && local_y >= ry && local_y <= ry + rh {
                if let RowKind::Item(Hit::Control(hit)) = &row.kind {
                    return Some(match control_view(&hit.control, &hit.app) {
                        ControlView::Slider {
                            available: true, ..
                        } => {
                            let track_w = (rw - self.px(VALUE_W) - self.px(10.0)).max(1.0);
                            let ratio = ((cx - rx) / track_w).clamp(0.0, 1.0);
                            ControlClick::Slider {
                                hit: hit.clone(),
                                value: ratio,
                            }
                        }
                        ControlView::Toggle {
                            available: true, ..
                        } => ControlClick::Toggle { hit: hit.clone() },
                        _ => ControlClick::Disabled,
                    });
                }
                return None;
            }
        }
        None
    }

    /// 值变更后只重画，不 `rebuild`：`gather()` 会把 `self.selected` 重置为
    /// 0，用户按一次 ←→ 选中就跳回第一行。控件值不缓存，重画时实时读回。
    fn refresh_controls(&mut self) -> Result<()> {
        self.draw_rows()?;
        self.place_selection()?;
        self.draw_preview()
    }

    /// 按下滑块：抓住轨道的位置与长度，接管指针，值由指针而非机器决定。
    ///
    /// 这里先不写机器。点击与拖动走同一条路径：按下只改屏幕上的值，抬起时
    /// 一次写下去。以前这里只算了一次比例就结束，所以滑块看起来是一排按钮。
    fn press_slider(&mut self, hit: search::ControlHit, value: f32) {
        let Some((left, span)) = self.rail_of(&hit) else {
            return;
        };
        self.drag = Some(Drag {
            hit,
            value,
            left,
            span,
        });
        // SAFETY: 捕获发生在自己的窗口上，抬起时释放；拖动越出面板也照样
        // 收到鼠标消息。
        unsafe {
            let _ = SetCapture(self.hwnd);
        }
    }

    /// 某个控件行的轨道：左边缘与长度（窗口像素）。行不在屏上时为 `None`。
    fn rail_of(&self, hit: &search::ControlHit) -> Option<(f32, f32)> {
        for row in &self.rows {
            if let RowKind::Item(Hit::Control(ch)) = &row.kind
                && ch.control == hit.control
                && ch.app == hit.app
            {
                let (rx, _, rw, _) = self.slider_rect(row.top - self.scroll);
                let span = (rw - self.px(VALUE_W) - self.px(10.0)).max(1.0);
                return Some((rx, span));
            }
        }
        None
    }

    /// 拖动中：按指针的新位置改屏幕上的值。整百分比没变就不重画。
    fn drag_to(&mut self, cx: f32) -> Result<()> {
        let Some(drag) = &self.drag else {
            return Ok(());
        };
        let value = ((cx - drag.left) / drag.span).clamp(0.0, 1.0);
        if (value * 100.0).round() as i32 == (drag.value * 100.0).round() as i32 {
            return Ok(());
        }
        self.drag.as_mut().expect("checked above").value = value;
        self.refresh_controls()
    }

    /// 抬起：把手里的值写进机器，然后重画一遍以读回真实状态。
    fn release_slider(&mut self) -> Result<()> {
        let Some(drag) = self.drag.take() else {
            return Ok(());
        };
        if drag.hit.control == search::Control::MasterVolume {
            // 写主音量会唤醒 HUD 卡片，它会盖在搜索面板正在显示的同一个
            // 数字上；跟控制中心一样把卡片压住。
            crate::hud::suppress(1200);
        }
        self.set_control_value(&drag.hit, drag.value);
        self.refresh_controls()
    }

    /// 切换默认输出设备后，用新的 names/active 就地刷新设备行。
    /// 不 rebuild、不改行顺序/数量/selected（用户刚选中的行不会跳走），
    /// 只按稳定 id 更新每个 Device 行的内容，再走同一条重绘链。
    fn refresh_devices(&mut self) -> Result<()> {
        let devices = controls::output_devices();
        for row in &mut self.rows {
            if let RowKind::Item(Hit::Device {
                id,
                name,
                active,
                available,
            }) = &mut row.kind
            {
                if let Some(index) = devices
                    .ids
                    .iter()
                    .position(|candidate| candidate.as_str() == id.as_str())
                {
                    *name = devices.names[index].clone();
                    *active = index == devices.active;
                    *available = devices.available;
                } else {
                    // 该设备已不在列表里：整行置灰，不隐藏。
                    *active = false;
                    *available = false;
                }
            }
        }
        self.draw_rows()?;
        self.place_selection()?;
        self.draw_preview()
    }

    /// 把一个滑块写到底层（0.0..=1.0）。写失败只记日志，不弹错。
    fn set_control_value(&self, hit: &search::ControlHit, value: f32) {
        let value = value.clamp(0.0, 1.0);
        let result: Result<()> = match &hit.control {
            search::Control::MasterVolume => controls::set_master_volume(value),
            search::Control::AppVolume => controls::set_app_volume(&hit.app, value),
            search::Control::Brightness => controls::set_brightness(value),
            _ => Ok(()),
        };
        if let Err(error) = result {
            eprintln!("winova: 搜索：控件调节失败：{error:#}");
        }
    }

    /// 读回当前状态，翻转一个开关型控件。写失败只记日志，不弹错。
    fn flip_control(&self, control: &search::Control) {
        let result: Result<()> = match control {
            search::Control::Mute => {
                let on = controls::mute().on;
                controls::set_mute(!on)
            }
            search::Control::DarkMode => {
                let on = controls::dark_mode().on;
                // 走 app::set_dark：同时写系统深浅并广播，Winova 自身联动。
                crate::app::set_dark(!on);
                Ok(())
            }
            search::Control::SystemAnimation => {
                let on = controls::system_animation().on;
                controls::set_system_animation(!on)
            }
            search::Control::WinovaGlass => {
                let on = crate::app::glass_blur();
                crate::app::set_glass_blur(!on);
                Ok(())
            }
            search::Control::WindowsTransparency => {
                let on = controls::windows_transparency().on;
                controls::set_windows_transparency(!on)
            }
            search::Control::MicMute => {
                let on = controls::mic_mute().on;
                controls::set_mic_mute(!on)
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            eprintln!("winova: 搜索：控件切换失败：{error:#}");
        }
    }

    /// `←→` 调值 / 开关切换，`Shift` 加速。`TAB` 保持原来的「吞掉」行为。
    fn adjust_selected(&mut self, key: u16, shift: bool) -> Result<()> {
        if key == VK_TAB.0 {
            return Ok(());
        }
        let Some(hit) = self.selected_hit() else {
            return Ok(());
        };
        let Hit::Control(ch) = &hit else {
            return Ok(());
        };
        match control_view(&ch.control, &ch.app) {
            ControlView::Slider {
                value,
                available: true,
                ..
            } => {
                let step = if shift { 0.10 } else { 0.02 };
                let delta = if key == VK_LEFT.0 { -step } else { step };
                self.set_control_value(ch, value + delta);
            }
            ControlView::Toggle {
                available: true, ..
            } => {
                self.flip_control(&ch.control);
            }
            _ => return Ok(()),
        }
        self.refresh_controls()
    }

    /// 画一个行内控件行（滑块 / 开关）。控件行不走通用 `describe` 路径，
    /// 因为要置灰、画右侧控件，且标题宽度要让出交互区。
    fn draw_control_row(
        &mut self,
        hit: &search::ControlHit,
        y: f32,
        x: f32,
        width: f32,
    ) -> Result<()> {
        let view = control_view(&hit.control, &hit.app);
        // While this row is the one being dragged, the pointer's value is the
        // truth: the machine keeps the pre-drag level until the button comes
        // up, so reading it back here would snap the thumb to its old place.
        let view = match (self.drag.as_ref(), view) {
            (
                Some(drag),
                ControlView::Slider {
                    available: true, ..
                },
            ) if drag.hit.control == hit.control && drag.hit.app == hit.app => {
                ControlView::Slider {
                    value: drag.value,
                    available: true,
                    reason: "",
                }
            }
            (_, view) => view,
        };
        let (available, sub) = match &view {
            ControlView::Slider {
                available, reason, ..
            }
            | ControlView::Toggle {
                available, reason, ..
            } => {
                let text = if *available {
                    control_scope(&hit.control).to_owned()
                } else {
                    (*reason).to_owned()
                };
                (*available, text)
            }
            ControlView::Device => (true, control_scope(&hit.control).to_owned()),
        };
        let ink = if available {
            self.palette.ink
        } else {
            self.palette.ink3
        };

        let icon = self.px(ICON);
        let icon_y = y + ((self.px(ROW_H) - icon) / 2.0).round();
        let icon_x = x + self.px(ROW_INSET);
        let card = rounded(
            &self.compositor,
            icon,
            icon,
            self.px(6.5),
            self.palette.settings_tile,
            None,
        )?;
        card.SetOffset(Vector3::new(icon_x, icon_y, 0.0))?;
        self.rows_layer.Children()?.InsertAtTop(&card)?;
        let badge = self.gfx.text_brush_colored(
            &initial(&hit.name),
            self.scale,
            LABEL,
            Weight::Semibold,
            self.palette.tile_ink,
        )?;
        let badge_visual = self.sprite_at(
            &badge,
            icon_x + ((icon - badge.width) / 2.0).round(),
            icon_y + ((icon - badge.height) / 2.0).round(),
        )?;
        self.rows_layer.Children()?.InsertAtTop(&badge_visual)?;

        let text_x = x + self.px(ROW_INSET) + icon + self.px(12.0);
        let text_max =
            (width - (text_x - x) - self.px(ROW_INSET) - self.px(CONTROL_W) - self.px(8.0))
                .max(1.0);
        let title = self.gfx.text_brush_colored_fitted(
            &hit.name,
            self.scale,
            STRONG,
            Weight::Regular,
            ink,
            text_max,
        )?;
        let title_visual = self.sprite_at(&title, text_x, y + self.px(5.0))?;
        self.rows_layer.Children()?.InsertAtTop(&title_visual)?;
        if !sub.is_empty() {
            let label = self.gfx.text_brush_colored_fitted(
                &sub,
                self.scale,
                SUB_SIZE,
                Weight::Regular,
                self.palette.ink3,
                text_max,
            )?;
            let sub_visual = self.sprite_at(&label, text_x, y + self.px(25.0))?;
            self.rows_layer.Children()?.InsertAtTop(&sub_visual)?;
        }

        let (rx, ry, rw, rh) = self.slider_rect(y);
        match view {
            ControlView::Slider {
                value, available, ..
            } => {
                let value = value.clamp(0.0, 1.0);
                let track_w = (rw - self.px(VALUE_W) - self.px(10.0)).max(1.0);
                let track_h = self.px(TRACK_H);
                let track_y = ry + (rh - track_h) / 2.0;
                let track = rounded(
                    &self.compositor,
                    track_w,
                    track_h,
                    track_h / 2.0,
                    self.palette.rail,
                    None,
                )?;
                track.SetOffset(Vector3::new(rx, track_y, 0.0))?;
                self.rows_layer.Children()?.InsertAtTop(&track)?;
                if available {
                    let fill_w = (track_w * value).max(1.0);
                    let fill = rounded(
                        &self.compositor,
                        fill_w,
                        track_h,
                        track_h / 2.0,
                        self.palette.rail_fill,
                        None,
                    )?;
                    fill.SetOffset(Vector3::new(rx, track_y, 0.0))?;
                    self.rows_layer.Children()?.InsertAtTop(&fill)?;
                    // The HUD's thumb, down to the size: a pill that rides the
                    // rail and never runs past either end of it.
                    let knob_w = self.px(KNOB_W);
                    let knob_h = self.px(KNOB_H);
                    let knob_visual = rounded(
                        &self.compositor,
                        knob_w,
                        knob_h,
                        knob_h / 2.0,
                        self.palette.rail_knob,
                        None,
                    )?;
                    let travel = (track_w - knob_w).max(0.0);
                    knob_visual.SetOffset(Vector3::new(
                        (rx + (track_w * value - knob_w / 2.0).clamp(0.0, travel)).round(),
                        (ry + (rh - knob_h) / 2.0).round(),
                        0.0,
                    ))?;
                    self.rows_layer.Children()?.InsertAtTop(&knob_visual)?;
                }
                let text = if available {
                    format!("{}%", (value * 100.0).round() as i32)
                } else {
                    "—".to_owned()
                };
                let value_color = if available {
                    self.palette.ink2
                } else {
                    self.palette.ink3
                };
                let value_label = self.gfx.text_brush_colored(
                    &text,
                    self.scale,
                    LABEL,
                    Weight::Semibold,
                    value_color,
                )?;
                let value_visual = self.sprite_at(
                    &value_label,
                    rx + rw - value_label.width,
                    ry + (rh - value_label.height) / 2.0,
                )?;
                self.rows_layer.Children()?.InsertAtTop(&value_visual)?;
            }
            ControlView::Toggle { on, available, .. } => {
                let tw = self.px(TOGGLE_W);
                let th = self.px(TOGGLE_H);
                let tx = rx + rw - tw;
                let ty = ry + (rh - th) / 2.0;
                let track_color = if on && available {
                    self.palette.accent
                } else {
                    self.palette.chip
                };
                let capsule = rounded(&self.compositor, tw, th, th / 2.0, track_color, None)?;
                capsule.SetOffset(Vector3::new(tx, ty, 0.0))?;
                self.rows_layer.Children()?.InsertAtTop(&capsule)?;
                let d = th - self.px(6.0);
                let kx = if on {
                    tx + tw - d - self.px(3.0)
                } else {
                    tx + self.px(3.0)
                };
                let knob = rounded(&self.compositor, d, d, d / 2.0, self.palette.tile_ink, None)?;
                knob.SetOffset(Vector3::new(kx, ty + self.px(3.0), 0.0))?;
                self.rows_layer.Children()?.InsertAtTop(&knob)?;
            }
            ControlView::Device => {}
        }
        Ok(())
    }

    /// 画一个输出设备行（当前默认打勾）。
    fn draw_device_row(
        &mut self,
        name: &str,
        active: bool,
        available: bool,
        y: f32,
        x: f32,
        width: f32,
    ) -> Result<()> {
        let ink = if available {
            self.palette.ink
        } else {
            self.palette.ink3
        };
        let icon = self.px(ICON);
        let icon_y = y + ((self.px(ROW_H) - icon) / 2.0).round();
        let icon_x = x + self.px(ROW_INSET);
        let card = rounded(
            &self.compositor,
            icon,
            icon,
            self.px(6.5),
            self.palette.windows_tile,
            None,
        )?;
        card.SetOffset(Vector3::new(icon_x, icon_y, 0.0))?;
        self.rows_layer.Children()?.InsertAtTop(&card)?;
        let badge = self.gfx.text_brush_colored(
            &initial(name),
            self.scale,
            LABEL,
            Weight::Semibold,
            self.palette.tile_ink,
        )?;
        let badge_visual = self.sprite_at(
            &badge,
            icon_x + ((icon - badge.width) / 2.0).round(),
            icon_y + ((icon - badge.height) / 2.0).round(),
        )?;
        self.rows_layer.Children()?.InsertAtTop(&badge_visual)?;

        let text_x = x + self.px(ROW_INSET) + icon + self.px(12.0);
        let text_max =
            (width - (text_x - x) - self.px(ROW_INSET) - self.px(CONTROL_W) - self.px(8.0))
                .max(1.0);
        let title = self.gfx.text_brush_colored_fitted(
            name,
            self.scale,
            STRONG,
            Weight::Regular,
            ink,
            text_max,
        )?;
        let title_visual = self.sprite_at(&title, text_x, y + self.px(5.0))?;
        self.rows_layer.Children()?.InsertAtTop(&title_visual)?;
        let sub = if !available {
            "没有可用的输出设备"
        } else if active {
            "默认输出设备"
        } else {
            "输出设备"
        };
        let sub_label = self.gfx.text_brush_colored_fitted(
            sub,
            self.scale,
            SUB_SIZE,
            Weight::Regular,
            self.palette.ink3,
            text_max,
        )?;
        let sub_visual = self.sprite_at(&sub_label, text_x, y + self.px(25.0))?;
        self.rows_layer.Children()?.InsertAtTop(&sub_visual)?;

        if active && available {
            // 当前默认设备：右侧打勾。
            let mark = self.gfx.text_brush_colored(
                "✓",
                self.scale,
                TITLE,
                Weight::Semibold,
                self.palette.accent,
            )?;
            let (rx, ry, rw, rh) = self.slider_rect(y);
            let mark_visual =
                self.sprite_at(&mark, rx + rw - mark.width, ry + (rh - mark.height) / 2.0)?;
            self.rows_layer.Children()?.InsertAtTop(&mark_visual)?;
        }
        Ok(())
    }

    /// The row's main line, its second line, its tile colour and its letter.
    fn describe(&self, hit: &Hit) -> (String, String, Color, String) {
        match hit {
            // Clipboard cards draw themselves; this path exists so the match
            // stays exhaustive and nothing silently falls through.
            Hit::Clip(_) => (
                String::new(),
                String::new(),
                self.palette.chip,
                String::new(),
            ),
            Hit::App(index) => {
                let app = self.apps.get(*index);
                let name = app.map(|app| app.name.clone()).unwrap_or_default();
                let sub = app.map(|app| app.id.clone()).unwrap_or_default();
                let tile = tile_color(&name);
                let badge = initial(&name);
                (name, sub, tile, badge)
            }
            Hit::Window(index) => {
                let window = self.windows.get(*index);
                let name = window
                    .map(|window| window.title.clone())
                    .unwrap_or_default();
                let sub = window
                    .map(|window| window.process.clone())
                    .unwrap_or_default();
                let badge = initial(&name);
                (name, sub, self.palette.windows_tile, badge)
            }
            Hit::File(index) => {
                let file = self.files.get(*index);
                let name = file.map(|file| file.name().to_owned()).unwrap_or_default();
                // The folder chain, not the whole path: the name already is the
                // row's first line, so repeating it in the second one spends
                // width on the one part the user is already reading. Cutting
                // from the middle (see `fit_path`) still keeps the volume on the
                // left, which is what tells `D:\ProgramData` from
                // `D:\Program Files`.
                let sub = file
                    .map(|file| {
                        self.content_snippets
                            .get(&file.path.to_ascii_lowercase())
                            .cloned()
                            .unwrap_or_else(|| file.parent().to_owned())
                    })
                    .unwrap_or_default();
                let badge = initial(&name);
                (name, sub, self.palette.files_tile, badge)
            }
            Hit::Setting { name, uri } => {
                let display_uri = uri
                    .strip_prefix("cmd:")
                    .map(|rest| rest.replace('|', " "))
                    .unwrap_or_else(|| uri.clone());
                (
                    name.clone(),
                    display_uri,
                    self.palette.settings_tile,
                    initial(name),
                )
            }
            Hit::DirectPath { path, is_dir } => (
                path.clone(),
                if *is_dir { "直达文件夹" } else { "直达文件" }.to_owned(),
                self.palette.files_tile,
                if *is_dir { "目录" } else { "文件" }.to_owned(),
            ),
            Hit::EnvVar { name, value } => (
                format!("%{name}%"),
                value.clone(),
                self.palette.settings_tile,
                "EV".to_owned(),
            ),
            Hit::RecentDoc(index) => {
                let (name, sub) = self.recent_docs.get(*index).map_or_else(
                    || (String::new(), String::new()),
                    |doc| {
                        let parent = doc
                            .path
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        (doc.name.clone(), format!("最近使用 · {parent}"))
                    },
                );
                let badge = initial(&name);
                (name, sub, self.palette.files_tile, badge)
            }
            Hit::Action(action, name) => {
                if self.pending_action == Some(*action) {
                    return (
                        format!("确认{name}？"),
                        "再按一次 Enter 执行 · Esc 取消".to_owned(),
                        self.palette.actions_tile,
                        initial(name),
                    );
                }
                (
                    name.clone(),
                    String::new(),
                    self.palette.actions_tile,
                    initial(name),
                )
            }
            Hit::Calc { .. } => (
                String::new(),
                String::new(),
                self.palette.accent,
                String::new(),
            ),
            Hit::Control(hit) => (
                hit.name.clone(),
                control_scope(&hit.control).to_owned(),
                self.palette.settings_tile,
                initial(&hit.name),
            ),
            Hit::Device { name, .. } => (
                name.clone(),
                "输出设备".to_owned(),
                self.palette.windows_tile,
                initial(name),
            ),
            Hit::ShellAction(_, name) => (
                name.clone(),
                "Winova 系统动作".to_owned(),
                self.palette.actions_tile,
                initial(name),
            ),
            Hit::ExtCommand {
                title, subtitle, ..
            } => (
                title.clone(),
                subtitle.clone(),
                self.palette.actions_tile,
                initial(title),
            ),
        }
    }

    fn sprite_at(&self, label: &crate::gfx::LabelBrush, x: f32, y: f32) -> Result<SpriteVisual> {
        let visual = self.compositor.CreateSpriteVisual()?;
        visual.SetSize(Vector2::new(label.width, label.height))?;
        visual.SetBrush(&label.brush)?;
        visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        Ok(visual)
    }

    /// The preview pane: the entry at its own size, on a raised mat.
    ///
    /// This is the one place the design spends effort — the list stays flat,
    /// and the pane is the only surface with a shadow and an inner hairline. A
    /// preview that looked like the list would make the two halves read as one
    /// column of chips.
    fn draw_clip_preview(&mut self) -> Result<()> {
        self.preview.Children()?.RemoveAll()?;
        let pad = self.px(PREVIEW_PAD);
        let width = (self.px(PREVIEW_W) - pad * 2.0).max(1.0);
        let target = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index))
            .and_then(|row| match &row.kind {
                RowKind::Item(Hit::Clip(position)) => Some(*position),
                _ => None,
            });
        let Some(index) = target else {
            return Ok(());
        };
        let Some(item) = self.clips.get(index).cloned() else {
            return Ok(());
        };
        let (text, files) = self.clip_detail_of(index);

        // The action row is the pane's last line, the AI capsule row (when a
        // text entry is selected) above it, facts above that, content at top.
        let action_h = self.px(CLIP_ACTION_H);
        let facts_height = self.px(18.0);
        let ai_extra = if self.clip_ai_enabled_for_selected() {
            self.px(AI_CLIP_H + 8.0)
        } else {
            0.0
        };
        let actions_top = (self.body_h - pad - action_h).max(pad);
        let facts_bottom = (actions_top - self.px(9.0) - ai_extra).max(pad);
        let body_bottom = (facts_bottom - facts_height).max(pad);
        let mut top = pad;

        if let Some(image) = item.image {
            let box_h = image.height.max(1) as f32;
            let box_w = image.width.max(1) as f32;
            let fit_w = width;
            let fit_h = (body_bottom - pad - self.px(30.0)).max(1.0);
            let scale = (fit_w / box_w).min(fit_h / box_h);
            let draw_w = (box_w * scale).round().max(1.0);
            let draw_h = (box_h * scale).round().max(1.0);
            let draw_x = ((self.px(PREVIEW_W) - draw_w) / 2.0).round();
            let draw_y = (top + ((body_bottom - top - draw_h) / 2.0)).round();
            match self.clip_picture(index, &item, draw_w, draw_h) {
                Some(brush) => {
                    let picture = self.sprite_at(&brush, draw_x, draw_y)?;
                    self.preview.Children()?.InsertAtTop(&picture)?;
                }
                None => {
                    let mat = rounded(
                        &self.compositor,
                        draw_w,
                        draw_h,
                        self.px(8.0),
                        self.palette.files_tile,
                        Some(self.palette.stroke),
                    )?;
                    mat.SetOffset(Vector3::new(draw_x, draw_y, 0.0))?;
                    self.preview.Children()?.InsertAtTop(&mat)?;
                }
            }
            top = body_bottom;
        } else if !files.is_empty() {
            for path in files.iter().take(6) {
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                let brush = self.gfx.text_brush_colored_fitted(
                    &name,
                    self.scale,
                    BODY,
                    Weight::Regular,
                    self.palette.ink,
                    width,
                )?;
                let visual = self.sprite_at(&brush, pad, top)?;
                self.preview.Children()?.InsertAtTop(&visual)?;
                top += brush.height + self.px(7.0);
                if top > body_bottom {
                    break;
                }
            }
            if item.file_count > 6 {
                let rest = self.gfx.text_brush_colored(
                    &format!("还有 {} 个", item.file_count - 6),
                    self.scale,
                    CAPTION,
                    Weight::Regular,
                    self.palette.ink3,
                )?;
                let visual = self.sprite_at(&rest, pad, top)?;
                self.preview.Children()?.InsertAtTop(&visual)?;
            }
        } else {
            let body = text
                .or_else(|| Some(item.preview.clone()))
                .unwrap_or_default();
            // Twelve lines: enough to recognise an entry, short of turning the
            // pane into a reader. Anything longer is what "粘贴" is for.
            let brush = self.gfx.text_brush_clamped(
                &body,
                self.scale,
                BODY,
                Weight::Regular,
                self.palette.ink,
                width,
                12,
            )?;
            let visual = self.sprite_at(&brush, pad, top)?;
            self.preview.Children()?.InsertAtTop(&visual)?;
            top += brush.height;
        }

        let facts = format!(
            "{}  ·  {}  ·  {}",
            item.source.clone().unwrap_or_else(|| "未知来源".to_owned()),
            ago(item.at_ms),
            bytes_text(item.total_bytes),
        );
        let facts_brush = self.gfx.text_brush_colored_fitted(
            &facts,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink3,
            width,
        )?;
        let facts_y = (facts_bottom - facts_brush.height).round();
        let facts_visual = self.sprite_at(&facts_brush, pad, facts_y)?;
        self.preview.Children()?.InsertAtTop(&facts_visual)?;
        self.draw_clip_actions(pad, actions_top, &item)?;
        if self.clip_ai_enabled_for_selected() {
            self.draw_clip_ai_actions()?;
        }
        Ok(())
    }

    fn selected_clip_position(&self) -> Option<usize> {
        let ordinal = self.selected?;
        let &index = self.selectable.get(ordinal)?;
        let row = self.rows.get(index)?;
        match &row.kind {
            RowKind::Item(Hit::Clip(position)) => Some(*position),
            _ => None,
        }
    }

    /// AI capsule pills are offered only for text-like entries (no picture, no
    /// file drop list) while both the master AI switch and clipboard_ai are on.
    fn clip_ai_enabled_for_selected(&self) -> bool {
        if !(self.ai_flags.0 && self.ai_flags.1) {
            return false;
        }
        self.selected_clip_position()
            .and_then(|pos| self.clips.get(pos))
            .is_some_and(|item| item.image.is_none() && item.file_count == 0)
    }

    /// The 4 AI capsule rects in window pixels, directly above the pin/delete/
    /// clear row. Shared verbatim by painting and hit testing.
    fn clip_ai_rects(&self) -> [(f32, f32); 4] {
        let bottom = self.clip_action_rects()[0];
        let top_y = (bottom.1 - self.px(AI_CLIP_H + 8.0)).max(self.px(8.0));
        let left_x = self.left_width() + self.px(RULE) + self.px(PREVIEW_PAD);
        let inner_w = self.px(PREVIEW_W - PREVIEW_PAD * 2.0);
        let gap = self.px(AI_CLIP_GAP);
        let w = ((inner_w - gap * 3.0) / 4.0).max(self.px(40.0));
        [
            (left_x, top_y),
            (left_x + (w + gap), top_y),
            (left_x + (w + gap) * 2.0, top_y),
            (left_x + (w + gap) * 3.0, top_y),
        ]
    }

    fn clip_ai_rect_size(&self) -> (f32, f32) {
        let inner_w = self.px(PREVIEW_W - PREVIEW_PAD * 2.0);
        let gap = self.px(AI_CLIP_GAP);
        let w = ((inner_w - gap * 3.0) / 4.0).max(self.px(40.0));
        (w, self.px(AI_CLIP_H))
    }

    fn clip_ai_action_at(&self, x: f32, y: f32) -> Option<ClipAiAction> {
        if self.mode != Mode::Clipboard || !self.clip_ai_enabled_for_selected() {
            return None;
        }
        let (w, h) = self.clip_ai_rect_size();
        for (i, &(left, top)) in self.clip_ai_rects().iter().enumerate() {
            if x >= left && x <= left + w && y >= top && y <= top + h {
                return Some(match i {
                    0 => ClipAiAction::Translate,
                    1 => ClipAiAction::Summarize,
                    2 => ClipAiAction::Polish,
                    _ => ClipAiAction::Table,
                });
            }
        }
        None
    }

    fn draw_clip_ai_actions(&mut self) -> Result<()> {
        let (w, h) = self.clip_ai_rect_size();
        let radius = h / 2.0;
        for (i, action) in [
            ClipAiAction::Translate,
            ClipAiAction::Summarize,
            ClipAiAction::Polish,
            ClipAiAction::Table,
        ]
        .into_iter()
        .enumerate()
        {
            let (x, top) = self.clip_ai_rects()[i];
            let pill = rounded(
                &self.compositor,
                w,
                h,
                radius,
                self.palette.chip,
                Some(self.palette.accent),
            )?;
            pill.SetOffset(Vector3::new(x, top, 0.0))?;
            self.preview.Children()?.InsertAtTop(&pill)?;
            let brush = self.gfx.text_brush_colored_fitted(
                action.pill_label(),
                self.scale,
                CAPTION,
                Weight::Regular,
                self.palette.accent,
                w - self.px(8.0),
            )?;
            let text = self.sprite_at(
                &brush,
                (x + (w - brush.width) / 2.0).round(),
                (top + (h - brush.height) / 2.0).round(),
            )?;
            self.preview.Children()?.InsertAtTop(&text)?;
        }
        Ok(())
    }

    /// Writes the highlighted text to the system clipboard on a background
    /// thread, spawns `winova-ai.exe clipboard <action>` with `CREATE_NO_WINDOW`
    /// (only after the clipboard write completes), and closes the panel so the
    /// Dynamic Island owns progress + completion. Zero UI-thread clipboard or
    /// process IO blocking.
    fn run_clip_ai_action(&mut self, action: ClipAiAction) -> Result<()> {
        if !self.clip_ai_enabled_for_selected() {
            return Ok(());
        }
        let Some(pos) = self.selected_clip_position() else {
            return Ok(());
        };
        let Some(item) = self.clips.get(pos) else {
            return Ok(());
        };
        let seq = item.seq;
        let fallback = item.preview.clone();
        let sub = action.subcommand();
        self.hide();
        worker("clip-ai", move || {
            let text = clipboard::by_seq(seq)
                .and_then(|e| e.text)
                .unwrap_or(fallback);
            if text.trim().is_empty() {
                return;
            }
            if winova_island_ipc::copy_text_to_clipboard(&text, false).is_err() {
                crate::island::push_toast(
                    winova_island_ipc::ToastKind::Info,
                    "AI 剪贴板处理失败",
                    "无法写入系统剪贴板",
                    2600,
                );
                return;
            }
            let Some(exe) = find_winova_ai_exe() else {
                crate::island::push_toast(
                    winova_island_ipc::ToastKind::Info,
                    "未找到 winova-ai.exe",
                    "请确认 AI 办公助手子进程与 winova.exe 在同一目录",
                    3200,
                );
                return;
            };
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("clipboard")
                .arg(sub)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            if let Err(e) = cmd.spawn() {
                crate::island::push_toast(
                    winova_island_ipc::ToastKind::Info,
                    "AI 剪贴板处理失败",
                    format!("启动失败：{e}"),
                    3000,
                );
            }
        });
        Ok(())
    }

    /// The pane's last line: pin, delete, clear.
    ///
    /// They live here rather than on the cards because a card is a shelf label
    /// — two 26 px buttons on a 76 px row would be the loudest thing in the
    /// list, and the list has 500 of them.
    fn draw_clip_actions(&mut self, pad: f32, top: f32, item: &Summary) -> Result<()> {
        let w = self.px(CLIP_ACTION_W);
        let h = self.px(CLIP_ACTION_H);
        let gap = self.px(CLIP_ACTION_GAP);
        let radius = h / 2.0;
        let pin = if item.pinned {
            ("已钉住", self.palette.accent, self.palette.chip)
        } else {
            ("钉住", self.palette.ink2, self.palette.chip)
        };
        let clear = if self.clear_armed {
            ("确认清空", self.palette.danger, self.palette.chip)
        } else {
            ("清空", self.palette.ink2, self.palette.chip)
        };
        for (index, (label, ink, fill)) in
            [pin, ("删除", self.palette.ink2, self.palette.chip), clear]
                .into_iter()
                .enumerate()
        {
            let x = pad + (w + gap) * index as f32;
            let pill = rounded(
                &self.compositor,
                w,
                h,
                radius,
                fill,
                Some(self.palette.stroke),
            )?;
            pill.SetOffset(Vector3::new(x, top, 0.0))?;
            self.preview.Children()?.InsertAtTop(&pill)?;
            let brush = self.gfx.text_brush_colored_fitted(
                label,
                self.scale,
                LABEL,
                Weight::Regular,
                ink,
                w - self.px(10.0),
            )?;
            let text = self.sprite_at(
                &brush,
                (x + (w - brush.width) / 2.0).round(),
                (top + (h - brush.height) / 2.0).round(),
            )?;
            self.preview.Children()?.InsertAtTop(&text)?;
        }
        Ok(())
    }

    /// Where the three action pills are, in window pixels: pin, delete, clear.
    ///
    /// One function, so the paint and the hit test cannot drift: a button that
    /// draws in one place and reacts in another is worse than no button.
    fn clip_action_rects(&self) -> [(f32, f32); 3] {
        let x = self.left_width() + self.px(RULE) + self.px(PREVIEW_PAD);
        let y = self.body_top()
            + (self.body_h - self.px(PREVIEW_PAD) - self.px(CLIP_ACTION_H))
                .max(self.px(PREVIEW_PAD));
        let step = self.px(CLIP_ACTION_W) + self.px(CLIP_ACTION_GAP);
        [(x, y), (x + step, y), (x + step * 2.0, y)]
    }

    fn clip_action_at(&self, x: f32, y: f32) -> Option<ClipAction> {
        if self.mode != Mode::Clipboard || self.clips.is_empty() {
            return None;
        }
        let (w, h) = (self.px(CLIP_ACTION_W), self.px(CLIP_ACTION_H));
        for (index, &(left, top)) in self.clip_action_rects().iter().enumerate() {
            if x >= left && x <= left + w && y >= top && y <= top + h {
                return Some(match index {
                    0 => ClipAction::Pin,
                    1 => ClipAction::Delete,
                    _ => ClipAction::Clear,
                });
            }
        }
        None
    }

    fn draw_preview(&mut self) -> Result<()> {
        if self.mode == Mode::Clipboard {
            return self.draw_clip_preview();
        }
        self.preview.Children()?.RemoveAll()?;
        let pad = self.px(PREVIEW_PAD);
        let width = self.px(PREVIEW_W);
        // Copied out: painting the icon below needs the panel mutably.
        let hit = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index))
            .map(|row| row.kind.clone())
            .and_then(|kind| match kind {
                RowKind::Item(hit) => Some(hit),
                RowKind::Head(_) | RowKind::Note(_) => None,
            });
        let Some(hit) = hit else {
            return Ok(());
        };
        if let Hit::Calc {
            expression,
            display,
            subtitle,
            ..
        } = &hit
        {
            let big = self.gfx.text_brush_colored(
                display,
                self.scale,
                HERO_ART,
                Weight::Semibold,
                self.palette.accent,
            )?;
            let visual = self.sprite_at(&big, pad, pad)?;
            self.preview.Children()?.InsertAtTop(&visual)?;
            let expr = self.gfx.text_brush_colored_fitted(
                &format!("= {expression}  ({subtitle})"),
                self.scale,
                LABEL,
                Weight::Regular,
                self.palette.ink3,
                width - pad * 2.0,
            )?;
            let expr_visual = self.sprite_at(&expr, pad, pad + big.height + self.px(8.0))?;
            self.preview.Children()?.InsertAtTop(&expr_visual)?;
            let rule_y = pad + big.height + expr.height + self.px(20.0);
            let rule = self.rule_at(pad, rule_y, width - pad * 2.0)?;
            self.preview.Children()?.InsertAtTop(&rule)?;
            let mut y = rule_y + self.px(16.0);
            for (key, what) in [("Enter", "复制结果"), ("Esc", "关闭")] {
                let line = self.gfx.text_brush_colored(
                    &format!("{key}  {what}"),
                    self.scale,
                    LABEL,
                    Weight::Regular,
                    self.palette.ink2,
                )?;
                let visual = self.sprite_at(&line, pad, y)?;
                self.preview.Children()?.InsertAtTop(&visual)?;
                y += self.px(26.0);
            }
            return Ok(());
        }
        let (name, kind, meta, actions, tile, badge) = self.preview_facts(&hit);
        let icon = self.px(60.0);
        if let Some(brush) = self.item_icon(&hit, icon as u32) {
            let visual = self.compositor.CreateSpriteVisual()?;
            visual.SetSize(Vector2::new(icon, icon))?;
            visual.SetBrush(&brush)?;
            visual.SetOffset(Vector3::new(pad, pad, 0.0))?;
            self.preview.Children()?.InsertAtTop(&visual)?;
        } else {
            let card = rounded(&self.compositor, icon, icon, self.px(14.0), tile, None)?;
            card.SetOffset(Vector3::new(pad, pad, 0.0))?;
            self.preview.Children()?.InsertAtTop(&card)?;
            let badge_brush = self.gfx.text_brush_colored(
                &badge,
                self.scale,
                HERO_NUMBER,
                Weight::Semibold,
                self.palette.tile_ink,
            )?;
            let badge_visual = self.sprite_at(
                &badge_brush,
                pad + ((icon - badge_brush.width) / 2.0).round(),
                pad + ((icon - badge_brush.height) / 2.0).round(),
            )?;
            self.preview.Children()?.InsertAtTop(&badge_visual)?;
        }

        let text_x = pad + icon + self.px(14.0);
        let text_max = width - text_x - pad;
        let title = self.gfx.text_brush_colored_fitted(
            &name,
            self.scale,
            16.5,
            Weight::Semibold,
            self.palette.ink,
            text_max,
        )?;
        let title_visual = self.sprite_at(&title, text_x, pad + self.px(6.0))?;
        self.preview.Children()?.InsertAtTop(&title_visual)?;
        let kind_brush = self.gfx.text_brush_colored(
            &kind,
            self.scale,
            LABEL,
            Weight::Regular,
            self.palette.ink3,
        )?;
        let kind_visual = self.sprite_at(&kind_brush, text_x, pad + self.px(30.0))?;
        self.preview.Children()?.InsertAtTop(&kind_visual)?;

        let mut y = pad + icon + self.px(14.0);
        let rule = self.rule_at(pad, y, width - pad * 2.0)?;
        self.preview.Children()?.InsertAtTop(&rule)?;
        y += self.px(14.0);
        for (key, value) in meta {
            let dt = self.gfx.text_brush_colored(
                &key,
                self.scale,
                LABEL,
                Weight::Regular,
                self.palette.ink3,
            )?;
            let dt_visual = self.sprite_at(&dt, pad, y)?;
            self.preview.Children()?.InsertAtTop(&dt_visual)?;
            let room = (width - pad * 2.0 - dt.width - self.px(16.0)).max(1.0);
            let dd = self.gfx.text_brush_colored_fitted(
                &value,
                self.scale,
                LABEL,
                Weight::Regular,
                self.palette.ink2,
                room,
            )?;
            let dd_visual = self.sprite_at(&dd, width - pad - dd.width, y)?;
            self.preview.Children()?.InsertAtTop(&dd_visual)?;
            y += self.px(21.0);
        }
        let chips_y = self.body_h - pad - self.px(30.0);
        let mut x = pad;
        for (key, what) in actions {
            let text = if key.is_empty() {
                what.to_owned()
            } else {
                format!("{key} {what}")
            };
            let label = self.gfx.text_brush_colored(
                &text,
                self.scale,
                LABEL,
                Weight::Regular,
                self.palette.ink2,
            )?;
            let chip_w = label.width + self.px(20.0);
            let chip = rounded(
                &self.compositor,
                chip_w,
                self.px(30.0),
                self.px(8.0),
                self.palette.chip,
                None,
            )?;
            chip.SetOffset(Vector3::new(x, chips_y, 0.0))?;
            self.preview.Children()?.InsertAtTop(&chip)?;
            let label_visual = self.sprite_at(
                &label,
                x + self.px(10.0),
                chips_y + ((self.px(30.0) - label.height) / 2.0).round(),
            )?;
            self.preview.Children()?.InsertAtTop(&label_visual)?;
            x += chip_w + self.px(8.0);
        }
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    fn preview_facts(
        &self,
        hit: &Hit,
    ) -> (
        String,
        String,
        Vec<(String, String)>,
        Vec<(&'static str, &'static str)>,
        Color,
        String,
    ) {
        match hit {
            // Clipboard previews are painted by `draw_clip_preview`; this
            // function only serves the search list.
            Hit::Clip(_) => (
                String::new(),
                String::new(),
                Vec::new(),
                Vec::new(),
                self.palette.chip,
                String::new(),
            ),
            Hit::App(index) => {
                let name = self
                    .apps
                    .get(*index)
                    .map(|app| app.name.clone())
                    .unwrap_or_default();
                let id = self
                    .apps
                    .get(*index)
                    .map(|app| app.id.clone())
                    .unwrap_or_default();
                (
                    name.clone(),
                    "应用".to_owned(),
                    vec![("位置".to_owned(), id)],
                    vec![("Enter", "打开"), ("Ctrl+Enter", "以管理员运行")],
                    tile_color(&name),
                    initial(&name),
                )
            }
            Hit::Window(index) => {
                let window = self.windows.get(*index);
                let name = window
                    .map(|window| window.title.clone())
                    .unwrap_or_default();
                let process = window
                    .map(|window| window.process.clone())
                    .unwrap_or_default();
                let mut meta = Vec::new();
                if !process.is_empty() {
                    meta.push(("进程".to_owned(), process));
                }
                let badge = initial(&name);
                (
                    name,
                    "窗口".to_owned(),
                    meta,
                    vec![("Enter", "切换")],
                    self.palette.windows_tile,
                    badge,
                )
            }
            Hit::File(index) => {
                let file = self.files.get(*index);
                let name = file.map(|file| file.name().to_owned()).unwrap_or_default();
                let path = file.map(|file| file.path.clone()).unwrap_or_default();
                let kind = match file {
                    Some(file) if file.is_dir => "文件夹",
                    _ => "文件",
                };
                let badge = initial(&name);
                (
                    name,
                    "文件".to_owned(),
                    vec![
                        ("位置".to_owned(), path),
                        ("类型".to_owned(), kind.to_owned()),
                    ],
                    vec![("Enter", "打开")],
                    self.palette.files_tile,
                    badge,
                )
            }
            Hit::Setting { name, uri } => {
                let display_uri = uri
                    .strip_prefix("cmd:")
                    .map(|rest| rest.replace('|', " "))
                    .unwrap_or_else(|| uri.clone());
                (
                    name.clone(),
                    "设置 / 系统工具".to_owned(),
                    vec![("入口".to_owned(), display_uri)],
                    vec![("Enter", "打开")],
                    self.palette.settings_tile,
                    initial(name),
                )
            }
            Hit::DirectPath { path, is_dir } => (
                path.clone(),
                if *is_dir { "文件夹路径" } else { "文件路径" }.to_owned(),
                vec![("路径".to_owned(), path.clone())],
                vec![("Enter", "打开")],
                self.palette.files_tile,
                "路径".to_owned(),
            ),
            Hit::EnvVar { name, value } => (
                format!("%{name}%"),
                "环境变量".to_owned(),
                vec![("值".to_owned(), value.clone())],
                vec![("Enter", "复制变量值")],
                self.palette.settings_tile,
                "EV".to_owned(),
            ),
            Hit::RecentDoc(index) => {
                let (name, path_str, is_dir) = self.recent_docs.get(*index).map_or_else(
                    || (String::new(), String::new(), false),
                    |doc| (doc.name.clone(), doc.path.to_string_lossy().into_owned(), doc.is_dir),
                );
                let badge = initial(&name);
                (
                    name,
                    if is_dir { "最近文件夹" } else { "最近文档" }.to_owned(),
                    vec![("路径".to_owned(), path_str)],
                    vec![("Enter", "打开")],
                    self.palette.files_tile,
                    badge,
                )
            }
            Hit::Action(action, name) => {
                let armed = self.pending_action == Some(*action);
                (
                    name.clone(),
                    if armed {
                        "再按一次 Enter 执行，Esc 取消"
                    } else {
                        "操作"
                    }
                    .to_owned(),
                    Vec::new(),
                    vec![("Enter", if armed { "确认执行" } else { "执行" })],
                    self.palette.actions_tile,
                    initial(name),
                )
            }
            Hit::Calc { .. } => (
                String::new(),
                String::new(),
                Vec::new(),
                Vec::new(),
                self.palette.accent,
                String::new(),
            ),
            Hit::Control(hit) => {
                // The preview reads the same value the row draws, including
                // the one the pointer is holding mid-drag.
                let held = self
                    .drag
                    .as_ref()
                    .filter(|drag| drag.hit.control == hit.control && drag.hit.app == hit.app)
                    .map(|drag| drag.value);
                let (value_text, actions) = match control_view(&hit.control, &hit.app) {
                    ControlView::Slider {
                        value, available, ..
                    } => {
                        let value = held.unwrap_or(value);
                        let text = if available {
                            format!("{}%", (value.clamp(0.0, 1.0) * 100.0).round() as i32)
                        } else {
                            "—".to_owned()
                        };
                        (
                            text,
                            vec![("←→", "调节"), ("Shift", "加速"), ("滚轮", "微调")],
                        )
                    }
                    ControlView::Toggle { on, .. } => (
                        if on { "开" } else { "关" }.to_owned(),
                        vec![("Enter", "切换"), ("←→", "切换")],
                    ),
                    ControlView::Device => (String::new(), Vec::new()),
                };
                (
                    hit.name.clone(),
                    "行内控件".to_owned(),
                    vec![
                        ("当前值".to_owned(), value_text),
                        (
                            "影响范围".to_owned(),
                            control_scope(&hit.control).to_owned(),
                        ),
                    ],
                    actions,
                    self.palette.settings_tile,
                    initial(&hit.name),
                )
            }
            Hit::Device { name, active, .. } => (
                name.clone(),
                "输出设备".to_owned(),
                vec![(
                    "状态".to_owned(),
                    if *active { "默认设备" } else { "可选" }.to_owned(),
                )],
                vec![("Enter", "设为默认")],
                self.palette.windows_tile,
                initial(name),
            ),
            Hit::ShellAction(action, name) => (
                name.clone(),
                "Winova 系统动作".to_owned(),
                vec![(
                    "说明".to_owned(),
                    match action {
                        ShellAction::ToggleFocus => "开启或关闭专注（勿扰）模式".to_owned(),
                        ShellAction::OpenDrop => "打开手机闪传扫码网页".to_owned(),
                    },
                )],
                vec![("Enter", "执行")],
                self.palette.actions_tile,
                initial(name),
            ),
            Hit::ExtCommand {
                ext_id,
                title,
                subtitle,
                ..
            } => (
                title.clone(),
                "社区扩展命令".to_owned(),
                vec![
                    ("扩展 ID".to_owned(), ext_id.clone()),
                    ("说明".to_owned(), subtitle.clone()),
                ],
                vec![("Enter", "运行扩展命令")],
                self.palette.actions_tile,
                initial(title),
            ),
        }
    }

    fn rule_at(&self, x: f32, y: f32, width: f32) -> Result<SpriteVisual> {
        let rule = self.compositor.CreateSpriteVisual()?;
        rule.SetSize(Vector2::new(width, 1.0))?;
        rule.SetBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.rule)?,
        )?;
        rule.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        Ok(rule)
    }

    fn place_selection(&self) -> Result<()> {
        let row = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index));
        let Some(row) = row else {
            self.selection.SetIsVisible(false)?;
            return Ok(());
        };
        let width = self.list_width() - self.px(LIST_PAD) * 2.0;
        self.selection.SetSize(Vector2::new(width, row.height))?;
        self.selection_geometry
            .SetSize(Vector2::new(width, row.height))?;
        self.selection.SetOffset(Vector3::new(
            self.px(LIST_PAD),
            (row.top - self.scroll).round(),
            0.0,
        ))?;
        self.selection.SetIsVisible(true)?;
        if self.mode == Mode::Clipboard {
            let inset = self.px(CLIP_BAR_INSET);
            let bar_height = (row.height - inset * 2.0).max(1.0);
            let bar_width = self.px(CLIP_BAR);
            self.clip_bar.SetSize(Vector2::new(bar_width, bar_height))?;
            self.clip_bar_geometry
                .SetSize(Vector2::new(bar_width, bar_height))?;
            self.clip_bar.SetOffset(Vector3::new(
                self.px(LIST_PAD) + self.px(1.0),
                (row.top - self.scroll + inset).round(),
                0.0,
            ))?;
            self.clip_bar.SetIsVisible(true)?;
        } else {
            self.clip_bar.SetIsVisible(false)?;
        }
        Ok(())
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.body_h).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Keeps the selected row inside the viewport.
    fn reveal_selection(&mut self) -> Result<()> {
        let row = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .and_then(|&index| self.rows.get(index));
        if let Some(row) = row {
            let top = row.top - self.scroll;
            let bottom = top + row.height;
            if top < 0.0 {
                self.scroll = (self.scroll + top - self.px(LIST_PAD)).max(0.0);
            } else if bottom > self.body_h {
                self.scroll += bottom - self.body_h + self.px(LIST_PAD);
            }
            self.clamp_scroll();
        }
        self.draw_rows()?;
        self.place_selection()?;
        Ok(())
    }

    fn place(&mut self) {
        let w = self.width as i32;
        let h = self.height as i32;
        let screen_w = self.screen.right - self.screen.left;
        let screen_h = self.screen.bottom - self.screen.top;
        let x = self.screen.left + ((screen_w - w) as f32 / 2.0).round() as i32;
        let y = match self.anchor {
            Some(y) => y,
            None => {
                let centered = self.screen.top + ((screen_h - h) as f32 / 2.0).round() as i32;
                self.anchor = Some(centered);
                centered
            }
        };
        // SAFETY: Our own window; topmost so it floats over the apps it
        // searches, and no activation change on this call.
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
    }

    /// Builds the visuals the first search would build, while the dock is still
    /// starting and nobody is waiting.
    ///
    /// The first open costs this process about 140 ms: D2D glyph runs for the
    /// whole type scale and the shell icon behind every application row are
    /// both created on first touch, and the first keystroke pays for the icons
    /// the empty state never drew (measured: 184/109/17/147 ms for the first
    /// `w-i-n-o-v`, 6/10/8/9/5 ms for the same word afterwards). Warming them
    /// here moves that pause to start-up, where `launchpad::prepare` already
    /// pays the same kind of cost, and leaves the open at ~8 ms.
    fn prime(&mut self) -> Result<()> {
        self.place();
        self.rebuild()?;
        // An empty query draws only the verbs, so the application group — and
        // it is the group with icons — is never touched. One letter covers it.
        self.query = "a".to_owned();
        self.caret_index = 1;
        self.rebuild()?;
        self.query.clear();
        self.caret_index = 0;
        self.files_query.clear();
        self.rebuild()?;
        Ok(())
    }

    fn show(&mut self, mode: Mode) -> Result<()> {
        self.mode = mode;
        // The rail exists only in clipboard mode, so the body's columns move
        // with it: one layout pass, before anything is drawn into them.
        self.layout()?;
        self.rail_key = None;
        self.foot_key = None;
        self.ai_flags = load_ai_flags();
        if mode == Mode::Clipboard {
            // One snapshot, taken once. The ring can change while the panel is
            // up (something copies in the background); re-reading it on every
            // rebuild would slide the rows under the pointer mid-scroll.
            self.clips = clipboard::summaries();
            self.clip_detail = None;
            // Open on everything: a filter left over from last time would hide
            // the paste that was just made, and the panel cannot explain that.
            self.clip_filter = ClipFilter::All;
            // The queue outlives the panel on purpose (Alt+V pastes while it
            // is closed), but an entry evicted since then has nothing to paste.
            self.queue
                .retain(|seq| self.clips.iter().any(|item| item.seq == *seq));
        }
        // Neither line enumerates anything. Both are snapshots a worker already
        // built, so opening the panel costs a pointer copy — the enumeration
        // itself is started at the end of this function, once the field is on
        // screen and can take a keystroke.
        self.apps = snapshot(&APP_SNAPSHOT);
        self.windows = snapshot(&WINDOW_SNAPSHOT);
        self.recent_docs = snapshot(&RECENT_DOCS_SNAPSHOT);
        // Last answer the probe got, not a fresh round-trip: the panel must not
        // wait on a pipe to decide whether the file group exists.
        self.files_ready = INDEX_READY.load(Ordering::Acquire);
        self.files.clear();
        self.content_snippets.clear();
        self.files_query.clear();
        self.query.clear();
        self.caret_index = 0;
        self.composing.clear();
        self.ime_active = false;
        self.pending_commit.clear();
        self.scroll = 0.0;
        self.selected = if mode == Mode::Clipboard && !self.clips.is_empty() {
            Some(0)
        } else {
            None
        };
        self.closing = false;
        self.open = true;
        self.anchor = None;
        self.shown_at = Instant::now();
        self.clock.restart_at(self.shown_at);
        // The size is fixed now, so nothing inside `rebuild` moves the window;
        // the panel is centred here, once, and stays exactly where it is until
        // it closes.
        self.place();
        self.rebuild()?;
        let built_at = Instant::now();
        self.root.SetIsVisible(true)?;
        self.root.SetOpacity(0.0)?;
        self.focused = true;
        self.caret_on = true;
        // SAFETY: Our own window; the previous foreground is restored on close.
        unsafe {
            self.previous = GetForegroundWindow();
            self.handed_off = false;
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            // Being created topmost is not the same as being topmost now:
            // another application that called `SetWindowPos(HWND_TOPMOST)`
            // since the last time we opened would still cover the panel, even
            // though `IsWindowVisible` says it is on screen.
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            force_foreground(self.hwnd);
            SetTimer(Some(self.hwnd), CARET_TIMER, CARET_BLINK, None);
            SetTimer(Some(self.hwnd), ANIM_TIMER, ANIM_MS, None);
        }
        let raised_at = Instant::now();
        self.caret.SetIsVisible(true)?;
        self.move_composition();
        // The panel is up and focused, so the slow reads can start now. Their
        // answers arrive as posted messages and redraw the rows when they do;
        // until then the user types against the previous snapshots, which is
        // stale by seconds at worst and never by a frame of the open.
        let hwnd = self.hwnd.0 as isize;
        if self.mode == Mode::Search {
            // Clipboard mode has nothing to enumerate: the entries are already
            // in hand, and the window list would only cost a probe.
            refresh_windows(hwnd);
            refresh_recent_docs(hwnd);
            if APP_REVISION.load(Ordering::Acquire) != apps::apps_version() {
                warm_apps(hwnd);
            }
            probe_index(hwnd);
        }
        if std::env::var_os("WINOVA_SEARCH_PROBE").is_some() {
            let mut r = RECT::default();
            // SAFETY: our own window.
            unsafe {
                let _ =
                    windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &raw mut r);
            }
            eprintln!(
                "[search] shown {}x{} rect=({},{},{},{}) body={} content={} rows={} apps={} win={} files={} open={:.1}ms",
                self.width,
                self.height,
                r.left,
                r.top,
                r.right,
                r.bottom,
                self.body_h,
                self.content_h,
                self.rows.len(),
                self.apps.len(),
                self.windows.len(),
                self.files.len(),
                self.shown_at.elapsed().as_secs_f64() * 1000.0
            );
            eprintln!(
                "[search] phases build={:.1}ms raise={:.1}ms tail={:.1}ms",
                (built_at - self.shown_at).as_secs_f64() * 1000.0,
                (raised_at - built_at).as_secs_f64() * 1000.0,
                raised_at.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(())
    }

    /// Gives the keyboard to whatever the last hit opened, now that this panel
    /// is off the screen.
    ///
    /// Hiding the active window hands the foreground to the next window in the
    /// z-order, and that happens *after* the folder was told to open. A browser
    /// that took the foreground on its first frame has therefore already had it
    /// taken away by the time it finishes painting: it sits in front and dead,
    /// with no arrow keys and nothing typed into it arriving. Repeating the
    /// hand-over here — once the panel is gone and nothing can steal it back —
    /// is what makes "打开这个文件夹" mean the folder actually has the keyboard.
    fn hand_off_foreground(&mut self) {
        let target = match self.handed_to {
            HandedTo::Window(window) => Some(window),
            // The window the hit started, not any browser: a cold start creates
            // its window a few hundred milliseconds later, and when it is still
            // missing the browser's own takeover runs after this and races
            // nothing.
            HandedTo::Fileman => fileman_windows()
                .into_iter()
                .find(|window| !self.fileman_before.contains(window)),
            HandedTo::Nobody => None,
        };
        if let Some(target) = target {
            force_foreground(target);
        }
        self.handed_to = HandedTo::Nobody;
        self.fileman_before.clear();
    }

    fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.closing = true;
        // A closed panel carries no armed question into the next opening.
        self.pending_action = None;
        self.clear_armed = false;
        self.clock.hide();
        self.focused = false;
        self.composing.clear();
        self.ime_active = false;
        self.pending_commit.clear();        // A panel that closes mid-drag must hand the pointer back, or the
        // capture dies with the hidden window and the next click is eaten.
        if self.drag.take().is_some() {
            // SAFETY: releases a capture this panel took on its own window.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        // SAFETY: Our own timers and window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), CARET_TIMER);
            let _ = SetTimer(Some(self.hwnd), ANIM_TIMER, ANIM_MS, None);
        }
        let _ = self.caret.SetIsVisible(false);
    }

    fn animate(&mut self) -> Result<()> {
        let value = self.clock.advance();
        let scale = 0.97 + 0.03 * value;
        self.root.SetOpacity(value)?;
        self.root.SetScale(Vector3::new(scale, scale, 1.0))?;
        if self.closing && value < 0.04 {
            // SAFETY: Our own window and timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            // Only a panel that leaves the user where it found them gives the
            // old foreground back: a hit that opened a folder or started an
            // app has already put that window in front, and pulling the
            // keyboard back here would leave it unresponsive to its own keys.
            if !self.previous.is_invalid() && !self.handed_off {
                // SAFETY: A live window handle captured on open.
                unsafe {
                    let _ = SetForegroundWindow(self.previous);
                }
            }
            if self.handed_off {
                self.hand_off_foreground();
            }
            self.previous = HWND::default();
            self.handed_off = false;
        } else if self.clock.settled() && !self.closing {
            // SAFETY: Our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            }
        }
        Ok(())
    }

    fn row_at(&self, y: f32) -> Option<usize> {
        let body_top = self.field_h() + self.px(RULE);
        if y < body_top || y > body_top + self.body_h {
            return None;
        }
        let content_y = y - body_top + self.scroll;
        for (index, row) in self.rows.iter().enumerate() {
            if content_y >= row.top && content_y < row.top + row.height {
                if let RowKind::Item(_) = row.kind {
                    return self.selectable.iter().position(|&slot| slot == index);
                }
                return None;
            }
        }
        None
    }

    fn select(&mut self, ordinal: Option<usize>) -> Result<()> {
        if self.selected == ordinal {
            return Ok(());
        }
        // Moving off the armed row means "not that one": the question goes
        // away rather than following the highlight.
        if self.pending_action.take().is_some() {
            self.draw_rows()?;
        }
        self.selected = ordinal;
        self.place_selection()?;
        self.draw_preview()
    }

    fn step(&mut self, forward: bool) -> Result<()> {
        if self.selectable.is_empty() {
            return Ok(());
        }
        let next = match (self.selected, forward) {
            (None, _) => 0,
            (Some(current), true) => (current + 1).min(self.selectable.len() - 1),
            (Some(current), false) => current.saturating_sub(1),
        };
        if self.selected == Some(next) {
            return Ok(());
        }
        if self.pending_action.take().is_some() {
            self.draw_rows()?;
        }
        self.selected = Some(next);
        self.reveal_selection()?;
        self.draw_preview()
    }

    /// Runs the highlighted row. `admin` only changes how an app is started.
    /// Puts the entry back on the clipboard and closes.
    ///
    /// Deliberately not a paste: synthesising Ctrl+V would take `SendInput`,
    /// which this shell forbids. The value is on the clipboard, the panel is
    /// gone and the previous window has the foreground, so the user's own
    /// Ctrl+V lands where they were. `restore` marks the write so our own
    /// capture does not record it again.
    fn paste_clip(&mut self, index: usize) {
        let Some(entry) = clipboard::entry(index) else {
            return;
        };
        match clipboard::restore(&entry) {
            Ok(()) => self.hide(),
            Err(error) => eprintln!("winova: 剪贴板：放回失败：{error}"),
        }
    }

    fn activate(&mut self, admin: bool) -> Result<()> {
        let Some(index) = self
            .selected
            .and_then(|ordinal| self.selectable.get(ordinal))
            .copied()
        else {
            return Ok(());
        };
        let Some(RowKind::Item(hit)) = self.rows.get(index).map(|row| row.kind.clone()) else {
            return Ok(());
        };
        if let Hit::Clip(index) = hit {
            self.paste_clip(index);
            return Ok(());
        }
        // Recorded before running, so a shutdown still shows up next time.
        self.remember(&hit);
        // Anything that opens a window or starts a program owns the screen
        // next; the rows that only copy text or flip a switch leave the user
        // where they were, so those still get the old foreground back.
        self.handed_off = matches!(
            hit,
            Hit::App(_)
                | Hit::Window(_)
                | Hit::File(_)
                | Hit::RecentDoc(_)
                | Hit::DirectPath { .. }
                | Hit::Setting { .. }
                | Hit::Action(..)
                | Hit::ShellAction(..)
                | Hit::ExtCommand { .. }
            );
        // Where the keyboard has to land once this panel has left the screen.
        // A program that starts its own window owns it from the first frame; a
        // folder opens in the browser, which does not.
        self.handed_to = match &hit {
            Hit::Window(index) => self.windows.get(*index).map_or(HandedTo::Nobody, |window| {
                HandedTo::Window(HWND(window.handle as *mut core::ffi::c_void))
            }),
            Hit::File(index) => match self.files.get(*index) {
                Some(file) if file.is_dir => {
                    // Recorded before the browser starts, so the window it
                    // creates can be told apart from one that was already up.
                    self.fileman_before = fileman_windows();
                    HandedTo::Fileman
                }
                _ => HandedTo::Nobody,
            },
            _ => HandedTo::Nobody,
        };
        if !matches!(self.handed_to, HandedTo::Fileman) {
            self.fileman_before.clear();
        }
        match &hit {
            // Unreachable: clipboard rows go through `paste_clip` above. Kept
            // so the match stays exhaustive.
            Hit::Clip(_) => {}
            Hit::App(index) => {
                let Some(app) = self.apps.get(*index) else {
                    return Ok(());
                };
                let id = app.id.clone();
                if admin {
                    worker("elevar", move || {
                        if let Err(error) = launcher::open_as_admin(&id) {
                            eprintln!("winova: 搜索：{error}");
                        }
                    });
                } else {
                    worker("abrir", move || {
                        if let Err(error) = launcher::open(&id) {
                            eprintln!("winova: 搜索：{error}");
                        }
                    });
                }
            }
            Hit::Window(index) => {
                if let Some(window) = self.windows.get(*index) {
                    let handle = window.handle;
                    worker("activar", move || launcher::activate(&[handle]));
                }
            }
            Hit::File(index) => {
                if let Some(file) = self.files.get(*index) {
                    // A path opens through the same verb as a settings URI:
                    // the shell decides whether that means launching an
                    // executable or handing the file to its default program.
                    let path = file.path.clone();
                    worker("archivo", move || {
                        if let Err(error) = verbs::open_uri(&path) {
                            eprintln!("winova: 搜索：{error:#}");
                        }
                    });
                }
            }
            Hit::Setting { uri, .. } => {
                let uri = uri.clone();
                worker("ajustes", move || {
                    if let Err(error) = verbs::open_uri(&uri) {
                        eprintln!("winova: 搜索：{error:#}");
                    }
                });
            }
            Hit::Action(action, _) => {
                let action = *action;
                // Explicit NL command rows (e.g. user typed 「锁屏」/「清空回收站」)
                // carry their intent in the query: Enter executes on the spot.
                let nl_direct = self.current_nl_action_hit().is_some();
                // First press arms a power verb; the row itself turns into the
                // question. A second press on the same row (or Enter) is the
                // answer. Nothing else in this panel needs that: opening an app
                // or a file is cheap to undo, restarting the machine is not.
                if !nl_direct && power_verb(action) && self.pending_action != Some(action) {
                    self.pending_action = Some(action);
                    self.draw_rows()?;
                    self.draw_preview()?;
                    return Ok(());
                }
                self.pending_action = None;
                let owner = self.hwnd.0 as isize;
                worker("accion", move || {
                    // SAFETY: Rebuilt from the raw handle of our own window;
                    // only the empty-trash dialog uses it as an owner.
                    let owner = HWND(owner as *mut core::ffi::c_void);
                    if let Err(error) = verbs::run(action, owner) {
                        eprintln!("winova: 搜索：{error:#}");
                    }
                });
            }
            Hit::ExtCommand {
                ext_id, command, ..
            } => {
                self.handed_off = false;
                let ext_id = ext_id.clone();
                let command = command.clone();
                worker("ext-cmd", move || {
                    crate::ext_runtime::dispatch_command(&ext_id, &command, "");
                });
            }
            Hit::ShellAction(action, _) => match action {
                ShellAction::ToggleFocus => {
                    self.handed_off = false;
                    worker("focus", || crate::control_center::toggle_focus_external());
                }
                ShellAction::OpenDrop => {
                    worker("open-drop", move || {
                        let cfg = muelle_config::load(&muelle_config::default_path())
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                        if cfg.phone_sync.enabled {
                            let url = format!("http://127.0.0.1:{}/drop", cfg.phone_sync.port);
                            let _ = verbs::open_uri(&url);
                        } else {
                            crate::island::push_toast(
                                winova_island_ipc::ToastKind::Info,
                                "手机轻互通未开启",
                                "请在「设置 → 智能与互通」打开开关后使用",
                                3200,
                            );
                        }
                    });
                }
            },
            Hit::Calc { copy_value, .. } => {
                let text = copy_value.clone();
                worker("copiar", move || set_clipboard(&text));
            }
            Hit::EnvVar { value, .. } => {
                let text = value.clone();
                worker("copiar", move || set_clipboard(&text));
            }
            Hit::DirectPath { path, .. } => {
                let path = path.clone();
                worker("directo", move || {
                    if let Err(error) = verbs::open_uri(&path) {
                        eprintln!("winova: 搜索：{error:#}");
                    }
                });
            }
            Hit::RecentDoc(index) => {
                if let Some(doc) = self.recent_docs.get(*index) {
                    let path = doc.path.to_string_lossy().into_owned();
                    worker("reciente", move || {
                        if let Err(error) = verbs::open_uri(&path) {
                            eprintln!("winova: 搜索：{error:#}");
                        }
                    });
                }
            }
            Hit::Control(hit) => {
                // 深浅模式要同步换掉本面板的材质：THEME_ASKS 是异步消息，
                // 排队期间面板仍会是旧配色，看起来像联动没生效。
                let next_dark =
                    (hit.control == search::Control::DarkMode).then(|| !controls::dark_mode().on);
                match control_view(&hit.control, &hit.app) {
                    ControlView::Toggle { .. } => {
                        self.flip_control(&hit.control);
                        if let Some(dark) = next_dark {
                            self.apply_theme(dark)?;
                        }
                    }
                    ControlView::Slider { available, .. } => {
                        if hit.control == search::Control::MasterVolume {
                            // 主音量行 Enter 切换静音。
                            let on = controls::mute().on;
                            if let Err(error) = controls::set_mute(!on) {
                                eprintln!("winova: 搜索：切换静音失败：{error:#}");
                            }
                        } else if hit.control == search::Control::AppVolume && !available {
                            // 应用未在播放：app 是查询原文本，尝试启动它。
                            let app = hit.app.clone();
                            worker("abrir", move || {
                                if let Err(error) = launcher::open(&app) {
                                    eprintln!("winova: 搜索：启动应用失败：{error}");
                                }
                            });
                        }
                    }
                    ControlView::Device => {}
                }
                // 调节操作不关闭面板，也不 rebuild（否则 selected 跳回第一行）。
                self.refresh_controls()?;
                return Ok(());
            }
            Hit::Device { id, available, .. } => {
                if *available && !id.is_empty() {
                    // 重新枚举：outputs() 默认设备优先排序，切换默认后旧
                    // index 会整体错位，必须按稳定 id 查当前下标。
                    let devices = controls::output_devices();
                    if let Some(index) = devices
                        .ids
                        .iter()
                        .position(|candidate| candidate.as_str() == id.as_str())
                    {
                        if let Err(error) = controls::set_output_device(index) {
                            eprintln!("winova: 搜索：设置默认输出设备失败：{error:#}");
                        }
                    }
                    // 用新的 names/active 就地刷新设备行，selected 不跳走（绝不 rebuild）。
                    self.refresh_devices()?;
                }
                return Ok(());
            }
        }
        self.hide();
        Ok(())
    }

    /// Reads what the IME is composing and commits a finished candidate.
    fn read_composition(&mut self, flags: u32) {
        // SAFETY: The IME context belongs to this window and is released here.
        unsafe {
            let context = ImmGetContext(self.hwnd);
            if context.is_invalid() {
                return;
            }
            if flags & GCS_RESULTSTR.0 != 0 {
                let text = composition_string(context, GCS_RESULTSTR);
                if !text.is_empty() {
                    self.pending_commit.push_str(&text);
                    self.insert_text(&text);
                }
                self.composing.clear();
            } else if flags & GCS_COMPSTR.0 != 0 {
                self.composing = composition_string(context, GCS_COMPSTR);
            } else if flags == 0 {
                self.composing.clear();
            }
            let _ = ImmReleaseContext(self.hwnd, context);
        }
        self.focused = true;
        let _ = self.rebuild();
        self.move_composition();
    }

    fn move_composition(&self) {
        let (x, y) = self.caret_at;
        // SAFETY: The IME context belongs to this window and is released here.
        unsafe {
            let context = ImmGetContext(self.hwnd);
            if context.is_invalid() {
                return;
            }
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT {
                    x: x.round() as i32,
                    y: y.round() as i32,
                },
                rcArea: RECT::default(),
            };
            let _ = ImmSetCompositionWindow(context, &raw const form);
            let _ = ImmReleaseContext(self.hwnd, context);
        }
    }

    fn apply_theme(&mut self, dark: bool) -> Result<()> {
        self.dark = dark;
        self.palette = Palette::of(!dark);
        let _ = window_frame::card_backdrop(self.hwnd, dark);
        self.rebuild_rail_icons()?;
        self.foot_key = None;
        self.queue_chip_shape.SetFillBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.chip)?,
        )?;
        if let Ok(shape) = only_shape(&self.queue_dot) {
            shape.SetFillBrush(
                &self
                    .compositor
                    .CreateColorBrushWithColor(self.palette.accent)?,
            )?;
        }
        self.tint.SetBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.tint)?,
        )?;
        self.frame_shape.SetStrokeBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.stroke)?,
        )?;
        self.esc_chip_shape.SetStrokeBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.stroke)?,
        )?;
        self.divider.SetBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.rule)?,
        )?;
        self.field_rule.SetBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.rule)?,
        )?;
        self.selection_shape.SetFillBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.sel)?,
        )?;
        self.caret.SetBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(self.palette.accent)?,
        )?;
        let glyph = self.gfx.glyph_brush(
            &[('\u{E721}', 1.0)],
            self.scale,
            if dark { Ink::Light } else { Ink::Dark },
        )?;
        self.magnifier.SetBrush(&glyph.brush)?;
        if self.open {
            self.rebuild()?;
        } else {
            self.draw_field()?;
        }
        Ok(())
    }
}

/// One row the panel remembers between runs.
#[derive(Clone, Serialize, Deserialize)]
struct RecentEntry {
    /// `app`, `setting` or `action`.
    kind: String,
    /// The stable identity: a shortcut path, a `ms-settings:` uri, or an
    /// `Action::tag`. Never the label, which is UI text and may change.
    id: String,
    /// The label shown last, so a setting or a verb still reads right before
    /// its catalog entry is found again.
    name: String,
}

/// How much of a row's width a path may claim.
///
/// The estimator averages 0.55 em per Latin character, which runs short for a
/// name in capitals or digits. Trimming the budget keeps the renderer's own
/// end-trim from firing, because that would remove the part worth keeping.
const PATH_BUDGET: f32 = 0.96;

/// A path that fits one line, with its middle removed.
///
/// A row has room for one line of secondary text, and a path trimmed at the end
/// hides the folder and the name. Cutting the middle keeps the volume and its
/// first folder on the left and the trailing folders on the right, which is
/// enough to tell the copy under `D:\ProgramData` from the one under
/// `D:\Program Files`.
#[must_use]
/// "3 分钟前", from a clipboard timestamp in Unix milliseconds.
fn ago(at_ms: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    let secs = now.saturating_sub(at_ms) / 1000;
    match secs {
        0..=4 => "刚刚".to_owned(),
        5..=59 => format!("{secs} 秒前"),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86_399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86_400),
    }
}

/// A byte count at the size a person reads: one decimal, never "0.0 KB".
fn bytes_text(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{:.1} MB", value / (KB * KB))
    }
}

/// Verbs that end the session, the machine, or the display. They share one
/// property the other verbs do not: running one by accident costs the user
/// whatever was open. So they are never remembered, and they never fire on a
/// single press.
fn power_verb(action: search::Action) -> bool {
    matches!(
        action,
        search::Action::Lock
            | search::Action::Sleep
            | search::Action::Hibernate
            | search::Action::SignOut
            | search::Action::Restart
            | search::Action::Shutdown
    )
}

fn fit_path(path: &str, max_width: f32, font: f32) -> String {
    let budget = max_width * PATH_BUDGET;
    if text_width(path, font) <= budget {
        return path.to_owned();
    }

    // Empty parts come from a doubled separator, which a drive-letter path
    // never has; dropping them keeps the head and the tail well formed.
    let parts: Vec<&str> = path.split('\\').filter(|part| !part.is_empty()).collect();
    let gap = "\\\u{2026}\\";

    // The head carries the volume and, when it fits, its first folder: two
    // components is as much context as a row can afford on the left.
    for keep in (1..=2.min(parts.len())).rev() {
        let head = parts[..keep].join("\\");
        let mut tail: Vec<&str> = Vec::new();
        for part in parts[keep..].iter().rev() {
            tail.insert(0, part);
            if text_width(&format!("{head}{gap}{}", tail.join("\\")), font) > budget {
                tail.remove(0);
                break;
            }
        }
        if !tail.is_empty() {
            return format!("{head}{gap}{}", tail.join("\\"));
        }
    }

    // Nothing fits beside the volume: leave the rest to the renderer.
    path.to_owned()
}

/// Files an entry at the head of the list, one per identity, capped.
fn push_recent(list: &mut Vec<RecentEntry>, entry: RecentEntry) {
    list.retain(|old| !(old.kind == entry.kind && old.id == entry.id));
    list.insert(0, entry);
    list.truncate(RECENT_LIMIT);
}

/// `%LOCALAPPDATA%\Winova\search-recent.json`.
fn state_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("search-recent.json"),
    )
}

fn load_recent() -> Vec<RecentEntry> {
    state_path()
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<RecentEntry>>(&bytes).ok())
        .map(|mut list| {
            list.retain(|entry| !entry.id.is_empty() && !entry.kind.is_empty());
            list.truncate(RECENT_LIMIT);
            list
        })
        .unwrap_or_default()
}

fn save_recent(list: &[RecentEntry]) {
    let Some(path) = state_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    match serde_json::to_vec(list) {
        Ok(bytes) => {
            if let Err(error) = fs::write(&path, bytes) {
                eprintln!("winova: 搜索：最近使用未能保存：{error}");
            }
        }
        Err(error) => eprintln!("winova: 搜索：最近使用未能序列化：{error}"),
    }
}

/// Turns data-layer items into panel rows, keeping only the kinds M1 shows.
fn hits_from(items: Vec<search::Item>) -> Vec<Hit> {
    items
        .into_iter()
        .filter_map(|item| match item {
            search::Item::Action { action, name } => Some(Hit::Action(action, name)),
            search::Item::Setting { uri, name } => Some(Hit::Setting { uri, name }),
            search::Item::Calc { expression, value } => {
                let formatted = search::format_value(value);
                Some(Hit::Calc {
                    expression,
                    display: formatted.clone(),
                    copy_value: formatted,
                    subtitle: "计算结果 · 回车复制".to_owned(),
                })
            }
            // Apps and windows are matched against the panel's own lists, so
            // the ids stay indices and no handle is passed through a string.
            search::Item::App { .. } | search::Item::Window { .. } => None,
        })
        .collect()
}

/// One worker per action. COM is initialized here because the mute path
/// creates an audio endpoint, and a bare thread has none.
fn worker(name: &'static str, action: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new().spawn(move || {
        // SAFETY: The apartment is initialized and torn down on this thread.
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        action();
        if initialized {
            // SAFETY: matches the successful initialization above.
            unsafe { CoUninitialize() };
        }
        if std::env::var_os("WINOVA_SEARCH_PROBE").is_some() {
            eprintln!("[search] {name} done");
        }
    });
    if let Err(error) = spawned {
        eprintln!("winova: 搜索动作未能启动：{error}");
    }
}

/// Pastes the next entry in the clipboard queue.
///
/// Called from the app loop in answer to `Alt+V`, never on its own.
pub fn paste_queue_next() {
    with_panel(Panel::paste_next);
}

/// Types one `Ctrl+V` into whatever holds the foreground.
///
/// This is the only synthetic input in the shell, and it exists for one
/// gesture: the user pressed `Alt+V` on an entry they queued themselves, one
/// second ago. Everything else here observes the machine and never drives it.
///
/// Without it there is no queue. Restoring the entry and then waiting for a
/// `Ctrl+V` the user has to remember to press is not "paste the next one" — it
/// is "paste the first one and then guess", because the panel has already
/// closed and the list of what was queued with it.
fn send_paste() {
    // SAFETY: Four key events, described in full; the array outlives the call.
    unsafe {
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        Default::default()
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let events = [
            key(VK_CONTROL, false),
            key(VK_V, false),
            key(VK_V, true),
            key(VK_CONTROL, true),
        ];
        let sent = SendInput(&events, size_of::<INPUT>() as i32);
        crate::trace::trace!("queue: SendInput={sent}");
    }
}

fn set_clipboard(text: &str) {
    // SAFETY: The clipboard is opened by this thread, filled with one string
    // and closed on every path; the block becomes the system's from then on.
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * 2;
        if let Ok(block) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let pointer = GlobalLock(block);
            if !pointer.is_null() {
                std::ptr::copy_nonoverlapping(
                    utf16.as_ptr().cast::<u8>(),
                    pointer.cast::<u8>(),
                    bytes,
                );
                let _ = GlobalUnlock(block);
                let _ = SetClipboardData(13, Some(HANDLE(block.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Inserts `insert` at `caret`, counted in characters.
///
/// The caret is a character index while `String` indexes bytes, and a Chinese
/// query makes those disagree — the conversion happens here once instead of at
/// every call site. Returns whether anything changed; a query already at `max`
/// characters is left alone.
fn insert_at(text: &mut String, caret: &mut usize, insert: &str, max: usize) -> bool {
    if insert.is_empty() {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    let added = insert.chars().count();
    if chars.len() + added > max {
        return false;
    }
    let at = (*caret).min(chars.len());
    let mut merged: String = chars[..at].iter().collect();
    merged.push_str(insert);
    merged.extend(chars[at..].iter());
    *text = merged;
    *caret = at + added;
    true
}

/// Backspace: removes the character before the caret.
fn delete_before(text: &mut String, caret: &mut usize) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if *caret == 0 || *caret > chars.len() {
        return false;
    }
    let mut merged: String = chars[..*caret - 1].iter().collect();
    merged.extend(chars[*caret..].iter());
    *text = merged;
    *caret -= 1;
    true
}

/// Delete: removes the character after the caret.
fn delete_after(text: &mut String, caret: &mut usize) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if *caret >= chars.len() {
        return false;
    }
    let mut merged: String = chars[..*caret].iter().collect();
    merged.extend(chars[*caret + 1..].iter());
    *text = merged;
    true
}

fn clipboard_text(window: HWND) -> Option<String> {
    // SAFETY: The clipboard is opened by this thread and closed on every path.
    // The handle stays the system's; only its contents are read, under a lock
    // that is released before the clipboard is closed.
    unsafe {
        if OpenClipboard(Some(window)).is_err() {
            return None;
        }
        let text = GetClipboardData(13).ok().and_then(|handle| {
            if handle.is_invalid() {
                return None;
            }
            let block = HGLOBAL(handle.0);
            let pointer = GlobalLock(block);
            if pointer.is_null() {
                return None;
            }
            let text = PCWSTR(pointer.cast()).to_string().ok();
            let _ = GlobalUnlock(block);
            text
        });
        let _ = CloseClipboard();
        text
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

fn composition_string(context: HIMC, kind: IME_COMPOSITION_STRING) -> String {
    // SAFETY: `context` is a live IME context; the IME reports the byte length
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

/// Every file-browser window that is up right now, in z-order.
///
/// The hit that opens a folder starts a *new* browser window, so the one to
/// hand the keyboard to is the one that was not in this list a moment ago.
/// Taking whichever browser is on top instead would put an older window in
/// front while a cold start has not created the new one yet.
fn fileman_windows() -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: the callback only reads a class name and pushes into `found`,
    // which outlives the enumeration.
    unsafe {
        let _ = EnumWindows(Some(collect_fileman), LPARAM((&raw mut found) as isize));
    }
    found
}

unsafe extern "system" fn collect_fileman(window: HWND, param: LPARAM) -> BOOL {
    let mut name = [0u16; 96];
    // SAFETY: the buffer is a local the call fills, and the returned length is
    // what it wrote.
    let length = unsafe { GetClassNameW(window, &mut name) };
    if length > 0 && String::from_utf16_lossy(&name[..length as usize]) == "MuelleFileman" {
        // SAFETY: `param` is the vector `fileman_windows` keeps alive across the
        // enumeration, and this callback only runs inside that call.
        unsafe { (*(param.0 as *mut Vec<HWND>)).push(window) };
    }
    BOOL(1)
}

/// The dock is a background process; Windows only lets it take the foreground
/// while it owns the input focus or was started by the user. Joining the
/// foreground thread's queue for the one call is what menus do.
fn force_foreground(hwnd: HWND) {
    // SAFETY: Handles are queried and the queues are detached in every case.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == hwnd {
            return;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let this_thread = GetCurrentThreadId();
        let attached = foreground_thread != this_thread
            && AttachThreadInput(this_thread, foreground_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        // A process that is not already the foreground one is refused by the
        // shell. When that happened the panel was on screen but the keyboard
        // still belonged to the window underneath, and the user had to click
        // the field before one character arrived. `SwitchToThisWindow` is the
        // shell's own way in and needs no simulated input, which this project
        // forbids.
        if GetForegroundWindow() != hwnd {
            SwitchToThisWindow(hwnd, true);
        }
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(this_thread, foreground_thread, false);
        }
    }
}

/// 一个行内控件当前要显示的状态，从底层实时读回（不缓存、不进 rows）。
enum ControlView {
    Slider {
        value: f32,
        available: bool,
        reason: &'static str,
    },
    Toggle {
        on: bool,
        available: bool,
        reason: &'static str,
    },
    /// `OutputDevice` 在 `gather()` 里已展开成 `Hit::Device`，不会作为控件行绘制。
    Device,
}

/// 点击落在控件交互矩形里时要做的事。
enum ControlClick {
    /// 按 x 比例定位的新值（0.0..=1.0）。
    Slider { hit: search::ControlHit, value: f32 },
    /// 翻转开关。
    Toggle { hit: search::ControlHit },
    /// 命中不可用控件：吞掉点击，不激活也不关闭。
    Disabled,
}

/// 读回一个控件的真实状态。纯函数：面板重画时随用随读，值永不缓存。
fn control_view(control: &search::Control, app: &str) -> ControlView {
    match control {
        search::Control::MasterVolume => slider(controls::master_volume()),
        search::Control::AppVolume => slider(controls::app_volume(app)),
        search::Control::Mute => toggle_view(controls::mute()),
        search::Control::OutputDevice => ControlView::Device,
        search::Control::Brightness => slider(controls::brightness()),
        search::Control::DarkMode => toggle_view(controls::dark_mode()),
        search::Control::SystemAnimation => toggle_view(controls::system_animation()),
        // Winova 毛玻璃不经过 controls：直接读写 app 的配置。
        search::Control::WinovaGlass => ControlView::Toggle {
            on: crate::app::glass_blur(),
            available: true,
            reason: "",
        },
        search::Control::WindowsTransparency => toggle_view(controls::windows_transparency()),
        search::Control::MicMute => toggle_view(controls::mic_mute()),
    }
}

fn slider(state: controls::Slider) -> ControlView {
    ControlView::Slider {
        value: state.value,
        available: state.available,
        reason: state.reason,
    }
}

fn toggle_view(state: controls::Toggle) -> ControlView {
    ControlView::Toggle {
        on: state.on,
        available: state.available,
        reason: state.reason,
    }
}

/// 「影响范围」副标题。用户点名的几条要消除与 Winova 自身开关的歧义。
fn control_scope(control: &search::Control) -> &'static str {
    match control {
        search::Control::MasterVolume => "系统主音量",
        search::Control::AppVolume => "应用音量",
        search::Control::Mute => "系统静音",
        search::Control::OutputDevice => "输出设备",
        search::Control::Brightness => "屏幕亮度",
        search::Control::DarkMode => "系统 + Winova 跟随",
        search::Control::SystemAnimation => "Windows 系统动画效果",
        search::Control::WinovaGlass => "仅 Winova",
        search::Control::WindowsTransparency => "Windows 透明效果",
        search::Control::MicMute => "麦克风（默认设备）",
    }
}

fn shift_down() -> bool {
    // SAFETY: Reads the state of a key; no handles involved.
    unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0 }
}

/// Whether Alt is held, for the queue's own `Alt+V`.
fn alt_down() -> bool {
    // SAFETY: Reads the state of a key; no handles involved.
    unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 }
}

fn control_down() -> bool {
    // SAFETY: Reads the state of a key; no handles involved.
    unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0 }
}

/// Runs `action` with the panel. A message that arrives while the panel is
/// already borrowed — a synchronous `SetWindowPos` re-entering the window
/// procedure, say — is dropped rather than panicking.
fn with_panel(action: impl FnOnce(&mut Panel) -> Result<()>) {
    PANEL.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let Some(panel) = slot.as_mut()
            && let Err(error) = action(panel)
        {
            eprintln!("winova: 搜索面板：{error:#}");
        }
    });
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_APP_FILES => {
            // SAFETY: the pointer was allocated by `request_files` and handed
            // over exactly once; taking it here frees it exactly once.
            let (seq, found, snips) =
                *unsafe { Box::from_raw(l.0 as *mut FileSearchPayload) };
            with_panel(|panel| {
                // An older tag means a later keystroke already asked again;
                // its answer is on the way and this one would only flash.
                if seq == panel.file_seq {
                    panel.files = found;
                    panel.content_snippets = snips.into_iter().collect();
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_APP_NL_AI => {
            // SAFETY: pointer allocated by `nl_ai_tx` and reclaimed once here.
            let (seq, nlq) = *unsafe {
                Box::from_raw(l.0 as *mut (u64, crate::search_nl::NlQuery))
            };
            with_panel(|panel| {
                if seq == panel.nl_ai_seq && panel.query.trim().starts_with('?') {
                    if panel.nl_ai_results.len() >= 32 {
                        panel.nl_ai_results.clear();
                    }
                    panel
                        .nl_ai_results
                        .insert(panel.query.trim().to_owned(), nlq);
                    // Force a fresh index pass with the AI-structured filter.
                    panel.files_query.clear();
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
        WM_APP_APPS => {
            with_panel(|panel| {
                panel.apps = snapshot(&APP_SNAPSHOT);
                // Only an open panel with rows on screen needs the redraw; a
                // closed one picks the snapshot up at the next `show`.
                if panel.open {
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_APP_WINDOWS => {
            with_panel(|panel| {
                panel.windows = snapshot(&WINDOW_SNAPSHOT);
                if panel.open {
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_APP_RECENT_DOCS => {
            with_panel(|panel| {
                panel.recent_docs = snapshot(&RECENT_DOCS_SNAPSHOT);
                if panel.open && !panel.query.trim().is_empty() {
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_APP_INDEX => {
            with_panel(|panel| {
                panel.files_ready = INDEX_READY.load(Ordering::Acquire);
                // The query was typed while the probe was in flight and the
                // file group was skipped; ask again now that it has an answer.
                if panel.open && panel.files_ready && !panel.query.trim().is_empty() {
                    panel.files_query.clear();
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_APP_ICON => {
            // SAFETY: allocated by `icon_load_tx` and delivered exactly once.
            let (key, side, image) =
                *unsafe { Box::from_raw(l.0 as *mut (String, u32, Option<IconImage>)) };
            with_panel(|panel| {
                panel.icon_pending.remove(&key);
                if panel.icons.len() >= ICON_KEEP {
                    panel.icons.clear();
                }
                let brush = image.and_then(|img| panel.gfx.icon_brush(&img, side).ok());
                let had_icon = brush.is_some();
                panel.icons.insert(key, brush);
                if panel.open && had_icon {
                    panel.draw_rows()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (w.0 & 0xFFFF) as u32 == WA_INACTIVE {
                with_panel(|panel| {
                    // The IME's candidate window momentarily deactivates us;
                    // the guard keeps that from closing the panel mid-word.
                    if panel.open && panel.shown_at.elapsed() > ARM && panel.composing.is_empty() {
                        panel.hide();
                    }
                    Ok(())
                });
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => LRESULT(0),
        WM_CLOSE => {
            with_panel(|panel| {
                panel.hide();
                Ok(())
            });
            LRESULT(0)
        }
        CLOSE_ASKS => {
            with_panel(|panel| {
                panel.hide();
                Ok(())
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == CARET_TIMER => {
            with_panel(|panel| {
                panel.caret_on = !panel.caret_on;
                panel
                    .caret
                    .SetIsVisible(panel.caret_on && panel.focused && panel.open)?;
                Ok(())
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == ANIM_TIMER => {
            with_panel(Panel::animate);
            LRESULT(0)
        }
        WM_TIMER if w.0 == QUEUE_TIMER => {
            // SAFETY: Our own window and timer id; one-shot by construction.
            unsafe {
                let _ = KillTimer(Some(hwnd), QUEUE_TIMER);
            }
            // The panel is gone (or was never up), the entry is on the
            // clipboard, and the application that had the foreground has it
            // back: now the keystroke means what it says.
            send_paste();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point_of(l);
            with_panel(|panel| {
                if let Some(filter) = panel.rail_hit(x, y) {
                    panel.set_filter(filter)?;
                    return Ok(());
                }
                // The action pills answer before the rows do: they sit inside
                // the preview, and a press on one must not re-select a card.
                if let Some(ai_action) = panel.clip_ai_action_at(x, y) {
                    return panel.run_clip_ai_action(ai_action);
                }
                if let Some(action) = panel.clip_action_at(x, y) {
                    return panel.run_clip_action(action);
                }
                match panel.control_click(x, y) {
                    Some(ControlClick::Slider { hit, value }) => {
                        panel.press_slider(hit, value);
                        panel.refresh_controls()?;
                    }
                    Some(ControlClick::Toggle { hit }) => {
                        panel.flip_control(&hit.control);
                        panel.refresh_controls()?;
                    }
                    Some(ControlClick::Disabled) => {
                        // 命中不可用控件：吞掉点击，不激活也不关闭。
                    }
                    None => {
                        // A click anywhere in the field parks the caret at the
                        // character it landed on. The caret used to be pinned
                        // to the end, so a typo in the middle could only be
                        // fixed by retyping everything after it.
                        if y < panel.field_h() {
                            panel.caret_index = panel.caret_from_x(x);
                            panel.caret_on = true;
                            panel.focused = true;
                            panel.draw_field()?;
                            panel.move_composition();
                            return Ok(());
                        }
                        if let Some(ordinal) = panel.row_at(y) {
                            panel.selected = Some(ordinal);
                            panel.place_selection()?;
                            panel.activate(false)?;
                        }
                    }
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_of(l);
            with_panel(|panel| {
                // A drag owns the pointer: the thumb follows it even when it
                // strays off the row, and the list must not re-select under it.
                if panel.drag.is_some() {
                    return panel.drag_to(x);
                }
                // Only a row takes the selection. Moving across the field or
                // the gap under the last row must not clear it: the keyboard
                // highlight and the preview would vanish under the pointer.
                if let Some(ordinal) = panel.row_at(y) {
                    panel.select(Some(ordinal))?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_panel(|panel| {
                // SAFETY: balances the capture taken by `press_slider`; with
                // no drag armed this is a no-op pair.
                unsafe {
                    let _ = ReleaseCapture();
                }
                panel.release_slider()
            });
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_panel(|panel| {
                // The capture went somewhere else (a popup, another window):
                // the gesture is over, and the value the pointer reached is
                // still the one the user chose, so it is written now.
                if panel.drag.is_some() {
                    panel.release_slider()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16;
            // lParam 是屏幕坐标：先换算成客户区，再判是否落在滑块矩形内。
            let (sx, sy) = point_of(l);
            with_panel(|panel| {
                let (cx, cy) = panel.client_point(sx, sy);
                if let Some(hit) = panel.slider_hit(cx, cy) {
                    // 方案 A：指针在滑块矩形内 → 调值（上 +2% / 下 -2%），
                    // 列表不滚；不可用滑块也只是空操作，同样不滚列表。
                    if let ControlView::Slider {
                        value,
                        available: true,
                        ..
                    } = control_view(&hit.control, &hit.app)
                    {
                        let step = if delta > 0 { 0.02 } else { -0.02 };
                        panel.set_control_value(&hit, value + step);
                        panel.refresh_controls()?;
                    }
                    return Ok(());
                }
                panel.scroll -= f32::from(delta) / 120.0 * panel.px(ROW_H);
                panel.clamp_scroll();
                panel.draw_rows()?;
                panel.place_selection()?;
                Ok(())
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = w.0 as u16;
            let mut handled = true;
            with_panel(|panel| {
                const VK_PROCESSKEY: u16 = 0xE5;
                if key == VK_PROCESSKEY {
                    handled = false;
                    return Ok(());
                }
                if panel.ime_active || !panel.composing.is_empty() {
                    if (key == VK_BACK.0 || key == VK_ESCAPE.0 || key == VK_RETURN.0)
                        && !has_active_os_composition(panel.hwnd)
                    {
                        panel.ime_active = false;
                        panel.composing.clear();
                        let _ = panel.rebuild();
                    } else {
                        // Let Windows IME/TSF handle keys during composition.
                        handled = false;
                        return Ok(());
                    }
                }
                match key {
                    k if k == VK_ESCAPE.0 => {
                        // Esc answers the armed question first; only an
                        // unarmed panel closes on it.
                        let armed = panel.pending_action.take().is_some()
                            | std::mem::replace(&mut panel.clear_armed, false);
                        if armed {
                            panel.draw_rows()?;
                            panel.draw_preview()?;
                        } else {
                            panel.hide();
                        }
                    }
                    k if k == VK_RETURN.0 => panel.activate(control_down())?,
                    // Ctrl+V: the field is drawn, so nothing hands it the
                    // clipboard on its own. Without this a pasted query went
                    // nowhere at all.
                    // Alt+V: the queue's own paste. The system normally eats
                    // it through `RegisterHotKey`, which is why this arm exists
                    // for the run where that registration was refused.
                    k if k == VK_V.0 && alt_down() => panel.paste_next()?,
                    k if k == VK_V.0 && control_down() => {
                        if let Some(text) = clipboard_text(hwnd) {
                            let cleaned: String = text
                                .chars()
                                .filter(|c| *c >= ' ' && *c != '\u{7f}')
                                .collect();
                            if panel.insert_text(&cleaned) {
                                panel.rebuild()?;
                                panel.move_composition();
                            }
                        }
                    }
                    k if k == VK_UP.0 => panel.step(false)?,
                    k if k == VK_DOWN.0 => panel.step(true)?,
                    k if k == VK_HOME.0 => {
                        panel.selected = (!panel.selectable.is_empty()).then_some(0);
                        panel.scroll = 0.0;
                        panel.draw_rows()?;
                        panel.place_selection()?;
                        panel.draw_preview()?;
                    }
                    k if k == VK_END.0 => {
                        panel.selected = panel.selectable.len().checked_sub(1);
                        panel.reveal_selection()?;
                        panel.draw_preview()?;
                    }
                    k if k == VK_BACK.0 => {
                        if panel.query.is_empty() {
                            panel.hide();
                        } else if panel.backspace_char() {
                            panel.rebuild()?;
                            panel.move_composition();
                        }
                    }
                    // Ctrl+Delete and Ctrl+P are the keyboard's way to the two
                    // per-entry actions. Plain Delete still edits the query:
                    // the field is focused on open, and taking that key away
                    // from a text field is not a trade a list can make.
                    k if k == VK_DELETE.0 && control_down() && panel.mode == Mode::Clipboard => {
                        panel.delete_clip()?
                    }
                    k if k == VK_P.0 && control_down() && panel.mode == Mode::Clipboard => {
                        panel.toggle_pin_clip()?
                    }
                    // Alt+T/S/P/B fire the 4 clipboard AI pills without stealing
                    // plain letters away from the text filter field. WM_SYSKEYDOWN
                    // arrives through this same arm while Alt is held.
                    k if alt_down() && panel.mode == Mode::Clipboard && matches!(k, 0x54 | 0x53 | 0x50 | 0x42) => {
                        let ai = match k {
                            0x54 => ClipAiAction::Translate,
                            0x53 => ClipAiAction::Summarize,
                            0x50 => ClipAiAction::Polish,
                            _ => ClipAiAction::Table,
                        };
                        panel.run_clip_ai_action(ai)?;
                    }
                    k if k == VK_DELETE.0 => {
                        if panel.delete_char() {
                            panel.rebuild()?;
                        }
                    }
                    // The arrows move the caret, which is what every text field
                    // does. Shift+arrow keeps the slider's coarse nudge, and Tab
                    // still reaches the next control, so the row controls did
                    // not lose their keyboard.
                    k if k == VK_LEFT.0 || k == VK_RIGHT.0 => {
                        if shift_down() {
                            panel.adjust_selected(key, true)?;
                        } else {
                            let delta = if k == VK_LEFT.0 { -1 } else { 1 };
                            if panel.move_caret(delta) {
                                panel.draw_field()?;
                                panel.move_composition();
                            }
                        }
                    }
                    k if k == VK_TAB.0 => {
                        if panel.mode == Mode::Clipboard {
                            // Tab numbers the selection. The row controls only
                            // exist in search mode, so the key has no double
                            // duty to juggle.
                            if panel.toggle_queue() {
                                panel.draw_rows()?;
                                panel.draw_foot()?;
                                panel.draw_queue_chip()?;
                            }
                        } else {
                            panel.adjust_selected(key, shift_down())?;
                        }
                    }
                    _ => handled = false,
                }
                Ok(())
            });
            if handled {
                LRESULT(0)
            } else {
                // Printable keys must reach `TranslateMessage`, or `WM_CHAR`
                // is never generated and Latin typing never arrives.
                unsafe { DefWindowProcW(hwnd, msg, w, l) }
            }
        }
        WM_CHAR => {
            let ch = char::from_u32(w.0 as u32 & 0xFFFF);
            let started = Instant::now();
            with_panel(|panel| {
                let Some(ch) = ch else { return Ok(()) };
                if let Some(rest) = panel.pending_commit.strip_prefix(ch) {
                    panel.pending_commit = rest.to_owned();
                    return Ok(());
                }
                if (panel.ime_active || !panel.composing.is_empty()) && ch.is_ascii() {
                    return Ok(());
                }
                if !ch.is_ascii() && !panel.composing.is_empty() {
                    panel.composing.clear();
                }
                if !panel.pending_commit.is_empty() {
                    panel.pending_commit.clear();
                }
                if ch >= ' ' && ch != '\u{7f}' && panel.insert_text(&ch.to_string()) {
                    panel.rebuild()?;
                    panel.move_composition();
                }
                Ok(())
            });
            if let Some(typed) = ch
                && typed >= ' '
                && std::env::var_os("WINOVA_SEARCH_PROBE").is_some()
            {
                eprintln!(
                    "[search] char '{typed}' {:.1}ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            with_panel(|panel| {
                panel.ime_active = true;
                panel.move_composition();
                Ok(())
            });
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            let flags = l.0 as u32;
            with_panel(|panel| {
                panel.read_composition(flags);
                Ok(())
            });
            LRESULT(0)
        }
        WM_IME_ENDCOMPOSITION => {
            with_panel(|panel| {
                panel.ime_active = false;
                if !panel.composing.is_empty() {
                    panel.composing.clear();
                    panel.rebuild()?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        SHOW_ASKS => {
            if std::env::var_os("WINOVA_SEARCH_PROBE").is_some() {
                eprintln!("[search] show asked");
            }
            let mode = if l.0 != 0 {
                Mode::Clipboard
            } else {
                Mode::Search
            };
            with_panel(|panel| {
                // The same combination closes; the other one switches modes
                // without an intermediate fade, so `Win+V` from the search
                // list is one visible step, not two.
                if panel.open && panel.mode == mode {
                    panel.hide();
                } else {
                    panel.show(mode)?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        THEME_ASKS => {
            let dark = THEME.load(Ordering::Acquire) & 1 != 0;
            with_panel(|panel| panel.apply_theme(dark));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn point_of(l: LPARAM) -> (f32, f32) {
    let x = (l.0 & 0xFFFF) as i16 as f32;
    let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

/// Creates the panel. Called once, from the dock's UI thread.
pub fn start(gfx: &Gfx, owner: HWND, dark: bool) -> Result<()> {
    let mut panel = Panel::create(gfx, owner, dark)?;
    // The rail's line drawings are surfaces, not colours: twelve small ones,
    // built once here while the desktop is still coming up instead of on the
    // first keystroke.
    panel.rebuild_rail_icons()?;
    // Everything the first open would build is built now, while the desktop is
    // still coming up: the open then costs a show, not a cold cache.
    if let Err(error) = panel.prime() {
        eprintln!("winova: search panel: 预热失败：{error:#}");
    }
    THEME.store(u32::from(dark), Ordering::Release);
    let hwnd = panel.hwnd.0 as isize;
    WINDOW.store(hwnd, Ordering::Release);
    PANEL.with(|cell| *cell.borrow_mut() = Some(panel));
    // Every snapshot is taken here, on workers, so the first Win+S opens onto
    // an empty file group instead of an enumeration.
    warm_apps(hwnd);
    refresh_windows(hwnd);
    probe_index(hwnd);
    Ok(())
}

pub fn stop() {
    PANEL.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(panel) = slot.take() {
            // SAFETY: A window this module created.
            unsafe {
                let _ = DestroyWindow(panel.hwnd);
            }
        }
    });
    WINDOW.store(0, Ordering::Release);
}

/// Shows or hides the panel. Posted, never called: the keyboard hook and the
/// dock's own click handling must not open a panel inside their borrow.
pub fn toggle() {
    ask_show(Mode::Search);
}

/// `Win+V`.
pub fn toggle_clipboard() {
    ask_show(Mode::Clipboard);
}

fn ask_show(mode: Mode) {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    let flag = if mode == Mode::Clipboard { 1 } else { 0 };
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            SHOW_ASKS,
            WPARAM(0),
            LPARAM(flag),
        );
    }
}

/// The last snapshot a worker published. Cloning the `Arc` is what makes an
/// open cost nothing: the vector is shared, never copied.
fn snapshot<T>(slot: &Mutex<Option<Arc<Vec<T>>>>) -> Arc<Vec<T>> {
    slot.lock()
        .ok()
        .and_then(|held| held.as_ref().map(Arc::clone))
        .unwrap_or_default()
}

/// Reads the app catalog off the UI thread and publishes it as a snapshot.
fn warm_apps(hwnd: isize) {
    worker("apps", move || {
        // Answers from the shared cache, the on-disk list, or — on a machine
        // that has never run this — a scan. All three are fine here, because
        // this is not the UI thread.
        let list = apps::installed_apps();
        if let Ok(mut slot) = APP_SNAPSHOT.lock() {
            *slot = Some(Arc::new(list));
        }
        APP_REVISION.store(apps::apps_version(), Ordering::Release);
        // SAFETY: the panel window is parked rather than destroyed while the
        // shell runs, so posting to it is valid.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut core::ffi::c_void)),
                WM_APP_APPS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

/// Re-enumerates the windows off the UI thread, posting only when the list
/// actually moved — a redraw per open would blink the rows for nothing.
fn refresh_windows(hwnd: isize) {
    worker("windows", move || {
        let list = search::open_windows();
        let changed = match WINDOW_SNAPSHOT.lock() {
            Ok(mut slot) => {
                let moved = !slot.as_ref().is_some_and(|held| same_windows(held, &list));
                *slot = Some(Arc::new(list));
                moved
            }
            Err(_) => false,
        };
        if changed {
            // SAFETY: as above; the window outlives the worker.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_APP_WINDOWS,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
}

/// Refreshes Windows Recent documents off the UI thread so `Win+S` matches
/// recently opened files/folders with zero open-frame latency.
fn refresh_recent_docs(hwnd: isize) {
    worker("recent-docs", move || {
        let list = muelle_shell::recent::recent_files(50);
        if let Ok(mut slot) = RECENT_DOCS_SNAPSHOT.lock() {
            *slot = Some(Arc::new(list));
        }
        // SAFETY: `hwnd` is our own live search panel window.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut core::ffi::c_void)),
                WM_APP_RECENT_DOCS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

/// Whether two window snapshots would draw the same rows.
fn same_windows(a: &[OpenWindow], b: &[OpenWindow]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(left, right)| left.handle == right.handle && left.title == right.title)
}

/// Asks the index service whether it can answer, off the UI thread.
///
/// One probe at a time: a fast typist against a cold index would otherwise
/// start a thread per keystroke.
fn probe_index(hwnd: isize) {
    if PROBING.swap(true, Ordering::AcqRel) {
        return;
    }
    worker("index-status", move || {
        let entries = index_client::status().entries();
        INDEX_READY.store(entries > 0, Ordering::Release);
        PROBING.store(false, Ordering::Release);
        // SAFETY: as above; the window outlives the worker.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut core::ffi::c_void)),
                WM_APP_INDEX,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

/// Closes the panel if it is open. Posted, never called: the shell's own
/// windows never take activation, so a click on the desktop or the dock reaches
/// them without ever deactivating the panel — they call this instead.
pub fn hide() {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            CLOSE_ASKS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub fn set_theme(dark: bool) {
    THEME.store(u32::from(dark), Ordering::Release);
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            THEME_ASKS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

#[allow(dead_code)]
pub fn is_open() -> bool {
    PANEL.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|slot| slot.as_ref().map(|panel| panel.open))
            .unwrap_or(false)
    })
}

fn rounded(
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

/// A one-pixel outline with no fill: the panel's own edge, and the Esc key's
/// box. Returns the shape so a theme change can recolour it in place.
fn outline(
    c: &Compositor,
    width: f32,
    height: f32,
    radius: f32,
    stroke: Color,
) -> Result<(
    ShapeVisual,
    windows::UI::Composition::CompositionSpriteShape,
    windows::UI::Composition::CompositionRoundedRectangleGeometry,
)> {
    let geometry = c.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2::new(width - 1.0, height - 1.0))?;
    geometry.SetCornerRadius(Vector2::new(radius, radius))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetStrokeThickness(1.0)?;
    shape.SetStrokeBrush(&c.CreateColorBrushWithColor(stroke)?)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(rgba(0, 0, 0, 0))?)?;
    let visual = c.CreateShapeVisual()?;
    visual.Shapes()?.Append(&shape)?;
    visual.SetSize(Vector2::new(width, height))?;
    visual.SetOffset(Vector3::new(0.5, 0.5, 0.0))?;
    Ok((visual, shape, geometry))
}

/// The single shape inside a `ShapeVisual`, for recolouring it in place.
fn only_shape(visual: &ShapeVisual) -> Result<windows::UI::Composition::CompositionSpriteShape> {
    Ok(visual.Shapes()?.GetAt(0)?.cast()?)
}

/// A stable colour for a name's letter tile: the same app always gets the same
/// hue, without a table to maintain.
fn tile_color(name: &str) -> Color {
    let mut hash: u32 = 2_166_136_261;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    let hue = (hash % 360) as f32;
    hsl(hue, 0.46, 0.62)
}

fn hsl(hue: f32, saturation: f32, lightness: f32) -> Color {
    let c = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let x = c * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let m = lightness - c / 2.0;
    let (r, g, b) = match hue as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    rgba(
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
        255,
    )
}

/// The letter on a tile: the first character of the name, upper-cased for
/// Latin.
fn initial(name: &str) -> String {
    let mut chars = name.chars().filter(|ch| !ch.is_whitespace());
    match chars.next() {
        Some(ch) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase().to_string(),
        Some(ch) => ch.to_string(),
        None => "·".to_owned(),
    }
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
    fn typing_lands_at_the_caret_instead_of_at_the_end() {
        let mut text = String::from("volumse");
        let mut caret = 5; // before the `s`
        assert!(insert_at(&mut text, &mut caret, "e", MAX_QUERY));
        assert_eq!(text, "volumese");
        assert_eq!(caret, 6);
    }

    #[test]
    fn a_chinese_query_edit_keeps_its_characters_together() {
        let mut text = String::from("搜索词");
        let mut caret = 2;
        assert!(insert_at(&mut text, &mut caret, "关键", MAX_QUERY));
        assert_eq!(text, "搜索关键词");
        assert_eq!(caret, 4);
        assert!(delete_before(&mut text, &mut caret));
        assert_eq!(text, "搜索关词");
        assert_eq!(caret, 3);
    }

    #[test]
    fn backspace_and_delete_work_on_either_side_of_the_caret() {
        let mut text = String::from("abc");
        let mut caret = 1;
        assert!(delete_before(&mut text, &mut caret));
        assert_eq!((text.as_str(), caret), ("bc", 0));
        assert!(!delete_before(&mut text, &mut caret));
        assert!(delete_after(&mut text, &mut caret));
        assert_eq!((text.as_str(), caret), ("c", 0));
        // Delete removes the character after the caret, so the last one goes
        // too; only then is there nothing left to remove.
        assert!(delete_after(&mut text, &mut caret));
        assert_eq!(text.as_str(), "");
        assert!(!delete_after(&mut text, &mut caret));
    }

    #[test]
    fn a_query_at_the_cap_is_not_grown_but_still_edits() {
        let mut text = "a".repeat(MAX_QUERY);
        let mut caret = MAX_QUERY;
        assert!(!insert_at(&mut text, &mut caret, "b", MAX_QUERY));
        assert_eq!(text.chars().count(), MAX_QUERY);
        assert!(delete_before(&mut text, &mut caret));
    }

    #[test]
    fn tiles_get_a_letter_and_a_stable_colour() {
        assert_eq!(initial("微信"), "微");
        assert_eq!(initial("visual studio code"), "V");
        assert_eq!(initial("   "), "·");
        let a = tile_color("微信");
        let b = tile_color("微信");
        assert_eq!((a.R, a.G, a.B), (b.R, b.G, b.B));
        assert_ne!((a.R, a.G, a.B), (0, 0, 0));
    }

    #[test]
    fn recent_keeps_one_entry_per_identity_in_order() {
        let entry = |kind: &str, id: &str| RecentEntry {
            kind: kind.to_owned(),
            id: id.to_owned(),
            name: id.to_owned(),
        };
        let mut list = Vec::new();
        for (kind, id) in [("app", "a"), ("app", "b"), ("app", "a"), ("action", "mute")] {
            push_recent(&mut list, entry(kind, id));
        }
        assert_eq!(
            list.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            ["mute", "a", "b"]
        );
        for index in 0..RECENT_LIMIT + 3 {
            push_recent(&mut list, entry("app", &format!("x{index}")));
        }
        assert_eq!(list.len(), RECENT_LIMIT);
        assert_eq!(list[0].id, format!("x{}", RECENT_LIMIT + 2));
    }

    #[test]
    fn hsl_covers_the_primaries() {
        let red = hsl(0.0, 1.0, 0.5);
        assert_eq!((red.R, red.G, red.B), (255, 0, 0));
        let green = hsl(120.0, 1.0, 0.5);
        assert_eq!((green.R, green.G, green.B), (0, 255, 0));
        let blue = hsl(240.0, 1.0, 0.5);
        assert_eq!((blue.R, blue.G, blue.B), (0, 0, 255));
    }

    #[test]
    fn a_path_that_fits_is_left_whole() {
        // The row's own numbers: 12 pt of second line, about 380 logical pixels.
        let path = r"D:\mingw64\lib\python3.9\config-3.9\config.c";
        assert_eq!(fit_path(path, 380.0, 12.0), path);
    }

    #[test]
    fn a_long_path_keeps_the_volume_and_the_deepest_folder() {
        // What a file row actually passes in: the folder chain, name excluded.
        let deep = r"D:\ProgramData\Ableton\Live 11 Suite_updated\Resources\Max\resources\packages\Node for Max\source";
        let other = r"D:\Program Files\Ableton\Live 12 Suite\Resources\Max\resources\packages\Node for Max\source";
        let fitted = fit_path(deep, 380.0, 12.0);
        assert!(
            fitted.starts_with("D:\\ProgramData\\\u{2026}\\"),
            "{fitted}"
        );
        assert!(fitted.ends_with("Node for Max\\source"), "{fitted}");
        assert!(text_width(&fitted, 12.0) <= 380.0, "{fitted}");
        // Two files with the same name stay apart: the difference is in the
        // head, which is exactly what an end-trim used to throw away.
        assert_ne!(fit_path(other, 380.0, 12.0), fitted);
    }

    #[test]
    fn content_search_prefixes_and_auto_eligibility() {
        assert_eq!(content_prefix_query("in:违约金"), Some("违约金"));
        assert_eq!(content_prefix_query("CONTENT: report "), Some("report"));
        assert_eq!(content_prefix_query("内容: 合同"), Some("合同"));
        assert_eq!(content_prefix_query("content:"), Some(""));
        assert_eq!(content_prefix_query("win:abc"), None);
        assert_eq!(content_prefix_query("plain 内容"), None);

        assert!(content_auto_eligible("违约金条款"));
        assert!(content_auto_eligible("AI")); // 2 chars is allowed
        assert!(content_auto_eligible("AI 助手"));
        assert!(!content_auto_eligible("a"));
        assert!(!content_auto_eligible("? 找上周文档"));
        assert!(!content_auto_eligible("> 深色模式"));
        assert!(!content_auto_eligible("@ 微信"));
        assert!(!content_auto_eligible("= 12 * 34"));
        assert!(!content_auto_eligible("12 * 34"));
        assert!(!content_auto_eligible("in:合同"));
    }
}
