//! Notification-area host: takes over `Shell_TrayWnd` while Explorer is gone.
//!
//! Applications add tray icons with `Shell_NotifyIconW`, which looks the
//! `Shell_TrayWnd` window up by class name and sends it a `WM_COPYDATA` whose
//! payload is **not** a bare `NOTIFYICONDATAW`. The real wire format is a
//! header followed by a `NOTIFYICONDATA` whose handles are **32-bit even from a
//! 64-bit sender**:
//!
//! ```text
//! i32 magic; u32 message;   // NIM_ADD / NIM_MODIFY / NIM_DELETE
//! struct { u32 cbSize; u32 hwnd; u32 uID; u32 uFlags; u32 uCallbackMessage;
//!          u32 hIcon; u16 szTip[128]; u32 dwState; u32 dwStateMask; … }
//! ```
//!
//! `dwData` is the message *kind*, not the verb: 1 = appbar, 2 = tray icon,
//! 3 = icon position request. Reading the verb from `dwData` (as this module
//! did until 2026-11-20) makes every field land four to eight bytes off, which
//! is why nothing ever parsed. Layout verified against `systray-util` 0.2.0
//! (MIT) and the reverse-engineering notes it cites.
//!
//! Safety rule from `HANDOFF.md` §8.1: the class is only registered when no
//! other `Shell_TrayWnd` exists. Creating it while Explorer runs would steal
//! every application's tray icons.

use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    sync::{
        OnceLock,
        atomic::{AtomicIsize, Ordering},
    },
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
            HGDIOBJ, ReleaseDC,
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentProcessId,
        },
        UI::{
            WindowsAndMessaging::{
                AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW,
                DefWindowProcW, DestroyWindow, FindWindowW, GetClassNameW, GetCursorPos,
                GetWindowThreadProcessId, ICONINFO, IsWindow, MSGFLT_ALLOW, PostMessageW,
                RegisterClassW, RegisterWindowMessageW, SendNotifyMessageW, WM_COPYDATA,
                WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::icons::{IconImage, from_pixels};

/// `Shell_NotifyIcon` verbs, in `dwData`.
/// Diagnostics for the tray wire protocol. Off unless `WINOVA_TRAY_DIAG` is
/// set: the hex dumps were what identified the real message layout, and they
/// are noise in normal use.
fn tray_diag() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINOVA_TRAY_DIAG").is_some())
}

macro_rules! diag {
    ($($arg:tt)*) => {
        if tray_diag() {
            eprintln!($($arg)*);
        }
    };
}

const NIM_ADD: usize = 0;
const NIM_MODIFY: usize = 1;
const NIM_DELETE: usize = 2;
const NIM_SETFOCUS: usize = 3;
const NIM_SETVERSION: usize = 4;

/// Clicks as an older (v3) icon sees them: the event *is* the callback message.
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
/// `NOTIFYICON_VERSION_4` replaced those two: a left click arrives as
/// `NIN_SELECT` and a right click as `WM_CONTEXTMENU`, and both travel in
/// `lParam` (`LOWORD` = event) while `wParam` carries the cursor.
const NIN_SELECT: u32 = 0x0400;
const WM_CONTEXTMENU: u32 = 0x007B;

/// The press that precedes a click the UI reports as `event`.
///
/// The distinction matters more than it looks. Explorer sends the whole mouse
/// sequence, and applications each pick the event they know:
///
/// * Electron (QQ, WeChat 4, WorkBuddy, VS Code) never calls
///   `NIM_SETVERSION` and its host window switches on `lParam` with cases for
///   `WM_LBUTTONDOWN` / `WM_RBUTTONDOWN` / `WM_CONTEXTMENU` only — **there is
///   no `…UP` case at all**, so a click sent as `WM_LBUTTONUP` falls into
///   `DefWindowProc` and the icon looks dead.
/// * Older Win32/WPF clients answer the `…UP` message, which is why Steam was
///   the only icon with a working context menu while everything else ignored
///   the click.
///
/// Sending both is what Explorer does and cannot double-fire: each client
/// handles exactly one of them.
#[must_use]
fn press_of(event: u32) -> u32 {
    match event {
        WM_LBUTTONUP => WM_LBUTTONDOWN,
        WM_RBUTTONUP => WM_RBUTTONDOWN,
        other => other,
    }
}

/// The version an icon actually asked for. A payload that did not carry one
/// reads as 0, which means the v3 callback layout — the safe default, because
/// v3 packing is what an application that never called `NIM_SETVERSION` expects.
#[must_use]
fn sane_version(version: u32) -> u32 {
    match version {
        3 | 4 => version,
        _ => 0,
    }
}

/// The event a v4 icon expects for a click the UI saw as `event`.
#[must_use]
fn v4_event(event: u32) -> u32 {
    match event {
        WM_LBUTTONUP => NIN_SELECT,
        WM_RBUTTONUP => WM_CONTEXTMENU,
        other => other,
    }
}

/// The callback messages `(event, v4_packing)` to post for a UI click `event`
/// on an icon negotiated at `version`.
///
/// For v4 right-clicks Explorer sends three packed messages in order —
/// `WM_RBUTTONDOWN` → `WM_RBUTTONUP` → `WM_CONTEXTMENU`. Qt 5 (e.g. MuMu
/// emulator) emits `QSystemTrayIcon::activated(Context)` from its
/// `WM_RBUTTONUP` handler and only uses `WM_CONTEXTMENU` for `QMenu::popup`,
/// so sending only `WM_CONTEXTMENU` left Qt 5 custom context menus deaf.
/// Left clicks keep the single `NIN_SELECT` mapping to avoid double-activating
/// v4 clients on a synthesised down+up+select burst.
#[must_use]
fn callback_sequence(version: u32, event: u32) -> Vec<(u32, bool)> {
    if version != 4 {
        return vec![(press_of(event), false), (event, false)];
    }
    if event == WM_RBUTTONUP {
        vec![
            (WM_RBUTTONDOWN, true),
            (WM_RBUTTONUP, true),
            (WM_CONTEXTMENU, true),
        ]
    } else {
        vec![(v4_event(event), true)]
    }
}

const NIF_ICON: u32 = 0x02;
const NIF_MESSAGE: u32 = 0x01;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;

/// A tray icon is identified by its owner window and id, or by a GUID in the
/// newer versions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Id { window: isize, id: u32 },
    Guid([u8; 16]),
}

/// One icon as the UI needs it: what to draw, what to say on hover, and how to
/// call the owner back.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayIcon {
    pub key: Key,
    pub tip: String,
    pub visible: bool,
    pub image: Option<IconImage>,
    pub callback: u32,
    pub version: u32,
    pub window: isize,
    pub id: u32,
}

/// One decoded `NOTIFYICONDATAW`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Notification {
    window: isize,
    id: u32,
    flags: u32,
    callback: u32,
    icon: isize,
    tip: String,
    version: u32,
    hidden: bool,
    state_mask: u32,
    guid: Option<[u8; 16]>,
}

impl Notification {
    fn key(&self) -> Key {
        match self.guid {
            Some(guid) if self.flags & NIF_GUID != 0 => Key::Guid(guid),
            _ => Key::Id {
                window: self.window,
                id: self.id,
            },
        }
    }
}

/// Offsets of the fields this module reads, for the two pointer widths.
///
/// 64-bit: cbSize 0, hWnd 8, uID 16, uFlags 20, uCallbackMessage 24, hIcon 32,
/// szTip 40, dwState 296, dwStateMask 300, szInfo 304, uVersion 816,
/// szInfoTitle 820, dwInfoFlags 948, guidItem 952, hBalloonIcon 968 (976).
/// 32-bit: everything after the handle moves four bytes earlier (956 total).
struct Layout {
    window: usize,
    id: usize,
    flags: usize,
    callback: usize,
    icon: usize,
    tip: usize,
    state: usize,
    state_mask: usize,
    version: usize,
    guid: usize,
    minimum: usize,
}

const WIDE: Layout = Layout {
    window: 8,
    id: 16,
    flags: 20,
    callback: 24,
    icon: 32,
    tip: 40,
    state: 296,
    state_mask: 300,
    version: 816,
    guid: 952,
    minimum: 40,
};

const NARROW: Layout = Layout {
    window: 4,
    id: 8,
    flags: 12,
    callback: 16,
    icon: 20,
    tip: 24,
    state: 280,
    state_mask: 284,
    version: 800,
    guid: 936,
    minimum: 24,
};

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().unwrap_or([0; 4])))
}

/// The payload is little-endian; handles are pointer sized.
#[cfg(test)]
fn parse_at(bytes: &[u8], layout: &Layout, narrow: bool) -> Option<Notification> {
    parse_at_opts(bytes, layout, narrow, false)
}

fn parse_at_opts(
    bytes: &[u8],
    layout: &Layout,
    narrow: bool,
    allow_empty_flags: bool,
) -> Option<Notification> {
    let size = u32_at(bytes, 0)? as usize;
    // A real `NOTIFYICONDATAW` is ~956 bytes on the wire. Anything much
    // smaller is a different structure that happens to share the message:
    // appbar notifications (`dwData = 0`, 40–64 bytes) parse as a valid record
    // otherwise, which invented tray icons nobody had added.
    if size < MIN_RECORD || size > bytes.len() || size < layout.minimum {
        return None;
    }
    let window = if narrow {
        u32_at(bytes, layout.window)? as usize
    } else {
        usize::try_from(u64_at(bytes, layout.window)?).ok()?
    };
    let icon = if narrow {
        u32_at(bytes, layout.icon)? as usize
    } else {
        usize::try_from(u64_at(bytes, layout.icon)?).ok()?
    };
    let flags = u32_at(bytes, layout.flags)?;
    if flags == 0 && !allow_empty_flags {
        return None;
    }
    let mut tip = String::new();
    if flags & NIF_TIP != 0 {
        tip = utf16(bytes, layout.tip, 128);
    }
    let version = u32_at(bytes, layout.version).unwrap_or(0);
    let state = u32_at(bytes, layout.state).unwrap_or(0);
    let state_mask = u32_at(bytes, layout.state_mask).unwrap_or(0);
    let guid = bytes.get(layout.guid..layout.guid + 16).and_then(|slice| {
        // Some players pass a zero GUID while setting NIF_GUID; that is not an
        // identity, it is a bug, and treating it as one would merge icons.
        slice.iter().any(|&byte| byte != 0).then(|| {
            let mut guid = [0u8; 16];
            guid.copy_from_slice(slice);
            guid
        })
    });
    Some(Notification {
        window: window as isize,
        id: u32_at(bytes, layout.id)?,
        flags,
        callback: u32_at(bytes, layout.callback)?,
        icon: icon as isize,
        tip,
        version,
        hidden: state & NIS_HIDDEN != 0,
        state_mask,
        guid,
    })
}

/// `i32 magic; u32 message;` before the `NOTIFYICONDATA`.
const WIRE_HEADER: usize = 8;
/// Sentinel that starts every `Shell_NotifyIcon` payload. `WM_COPYDATA` to the
/// taskbar window carries several unrelated structures, and this is what tells
/// them apart. Observed value, stable across senders.
const WIRE_MAGIC: u32 = 0x3475_3423;
/// Smallest `cbSize` that can still be a `NOTIFYICONDATAW`. Used to reject the
/// unrelated structures that share the same message (appbar notifications are
/// 40–64 bytes and otherwise parse as a record with garbage fields).
const MIN_RECORD: usize = 900;

/// Parse the real `Shell_NotifyIcon` payload: header, then a `NOTIFYICONDATA`
/// with 32-bit handles.
///
/// The payload is *larger* than the record it describes (the sender's
/// `cbSize` says 956, `cbData` arrives as 1484), so only the prefix is read.
/// `NIM_SETVERSION` carries a short identifier instead of a full record and is
/// dropped: it only changes callback semantics, not what the icon looks like.
fn parse_message(bytes: &[u8]) -> Option<(usize, Notification)> {
    if u32_at(bytes, 0)? != WIRE_MAGIC {
        return None;
    }
    let message = u32_at(bytes, 4)? as usize;
    // `NIM_SETVERSION` carries the same prefix (cbSize, hwnd, uID) plus the
    // version in the union, so it parses like the rest and must reach `apply`.
    if message > NIM_SETVERSION {
        return None;
    }
    let body = bytes.get(WIRE_HEADER..)?;
    // `NIM_DELETE` and `NIM_SETVERSION` legitimately pass `uFlags == 0`.
    let allow_empty_flags = matches!(message, NIM_DELETE | NIM_SETVERSION);
    // The 32-bit-handle layout is the one `NOTIFYICONDATA` has on the wire,
    // regardless of the sender's bitness.
    let notification = parse_at_opts(body, &NARROW, true, allow_empty_flags)?;
    Some((message, notification))
}

fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
    bytes
        .get(offset..offset + 8)
        .map(|slice| u64::from_le_bytes(slice.try_into().unwrap_or([0; 8])))
}

fn utf16(bytes: &[u8], offset: usize, chars: usize) -> String {
    let mut units = Vec::with_capacity(chars);
    for index in 0..chars {
        let Some(slice) = bytes.get(offset + index * 2..offset + index * 2 + 2) else {
            break;
        };
        let unit = u16::from_le_bytes([slice[0], slice[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

/// Reads a payload of unknown pointer width. A 64-bit layout whose window
/// handle is not a window is the tell that the sender was 32-bit; two of the
/// `cbSize` values are otherwise identical.
fn parse(bytes: &[u8]) -> Option<Notification> {
    parse_with_verb(bytes, false)
}

fn parse_with_verb(bytes: &[u8], allow_empty_flags: bool) -> Option<Notification> {
    let wide = parse_at_opts(bytes, &WIDE, false, allow_empty_flags);
    if let Some(notification) = &wide
        // SAFETY: Read-only query about a handle that came from the sender.
        && unsafe { IsWindow(Some(HWND(notification.window as *mut _))) }.as_bool()
    {
        return wide;
    }
    let narrow = parse_at_opts(bytes, &NARROW, true, allow_empty_flags);
    if let Some(notification) = &narrow
        // SAFETY: As above.
        && unsafe { IsWindow(Some(HWND(notification.window as *mut _))) }.as_bool()
    {
        return narrow;
    }
    // Tests and message-only owners can fail the check; prefer the wide layout
    // because that is what this process and most senders use.
    wide.or(narrow)
}

struct Store {
    notify: HWND,
    message: u32,
    icons: Vec<TrayIcon>,
}

thread_local! {
    static STORE: RefCell<Option<Store>> = const { RefCell::new(None) };
    /// Screen rectangle each tray icon is currently drawn at (kept by the bar).
    static RECTS: RefCell<Vec<(Key, RECT)>> = const { RefCell::new(Vec::new()) };
    /// Where hidden icons live: the overflow button, or the right end of the
    /// tray strip when there is no overflow button.
    static FALLBACK_RECT: Cell<Option<RECT>> = const { Cell::new(None) };
}

/// Records the screen rectangles the bar draws the tray icons at.
///
/// `Shell_NotifyIconGetRect` answers from this table, and applications
/// (Electron, Qt, tauri/tray-icon) anchor their context menu on it; a hidden
/// icon maps to `fallback`.
pub fn set_icon_rects(rects: Vec<(Key, RECT)>, fallback: Option<RECT>) {
    RECTS.with(|cell| *cell.borrow_mut() = rects);
    FALLBACK_RECT.with(|cell| cell.set(fallback));
}

fn rect_for_key(key: &Key) -> Option<RECT> {
    let found = RECTS.with(|cell| {
        cell.borrow()
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, rect)| *rect)
    });
    found.or_else(|| FALLBACK_RECT.with(Cell::get))
}

/// Wire header magic that `shell32!Shell_NotifyIconGetRect` writes into
/// offset 0 of the `WM_COPYDATA` (`dwData == 3`) payload.
const GET_RECT_MAGIC: u32 = 0x3475_3423;

/// The screen rectangle of the icon `Shell_NotifyIconGetRect` asked for, or
/// `None` when no such icon is registered (the caller then gets a failure).
///
/// Matches by GUID first when provided, falling back to 32-bit-normalized
/// `(hwnd, uID)` so icons registered with `NIF_GUID` and queried by `(hwnd, uID)`
/// (or vice versa) still resolve cleanly.
fn query_rect(window: u32, id: u32, guid: Option<[u8; 16]>) -> Option<RECT> {
    let matched_key = STORE.with(|cell| {
        let borrow = cell.borrow();
        let store = borrow.as_ref()?;
        if let Some(g) = guid
            && let Some(icon) = store.icons.iter().find(|icon| icon.key == Key::Guid(g))
        {
            return Some(icon.key.clone());
        }
        if window != 0
            && let Some(icon) = store
                .icons
                .iter()
                .find(|icon| (icon.window as u32) == window && icon.id == id)
        {
            return Some(icon.key.clone());
        }
        None
    })?;
    rect_for_key(&matched_key)
}

/// Packs an `(x, y)` pair the way `MAKELPARAM` does in a message result.
fn pack_point(x: i32, y: i32) -> isize {
    (((x as u16) as usize) | (((y as u16) as usize) << 16)) as isize
}

/// `Shell_NotifyIconGetRect` reaches the tray host as `WM_COPYDATA` with
/// `dwData == 3`: a header (`magic`, `corner`) followed by a 32-bit-handle
/// `NOTIFYICONIDENTIFIER` (`cbSize`, padding, `hWnd`, `uID`, `guidItem`).
/// `corner` 1 asks for `(left, top)` and 2 for `(width, height)`, each packed
/// by `MAKELPARAM`; `0` means no such icon. Shell32 adds the second pair to
/// the first one to build the final `RECT`.
///
/// The default branch used to return `0` for everything, so the call failed
/// with `E_FAIL` for every icon. tauri/tray-icon (Clash Verge) queries the
/// rectangle before handling any click and drops the event when it is missing,
/// which is why its tray icon never opened a menu.
fn get_rect_answer(data: &COPYDATASTRUCT) -> isize {
    if data.cbData < 24 || data.lpData.is_null() {
        return 0;
    }
    // SAFETY: the sender guarantees `cbData` readable bytes at `lpData`.
    let bytes = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) };
    let magic = u32_at(bytes, 0).unwrap_or(0);
    let corner = u32_at(bytes, 4).unwrap_or(0);
    let size = u32_at(bytes, 8).unwrap_or(0);
    let window = u32_at(bytes, 16).unwrap_or(0);
    let id = u32_at(bytes, 20).unwrap_or(0);
    let guid = bytes
        .get(24..40)
        .filter(|slice| slice.iter().any(|&byte| byte != 0))
        .map(|slice| {
            let mut guid = [0u8; 16];
            guid.copy_from_slice(slice);
            guid
        });
    let rect = if magic == GET_RECT_MAGIC && matches!(corner, 1 | 2) {
        query_rect(window, id, guid)
    } else {
        None
    };
    diag!(
        "[tray] getrect magic=0x{:08x} corner={} cb={} cbData={} win=0x{:x} id={} guid={} rect={:?}",
        magic,
        corner,
        size,
        data.cbData,
        window,
        id,
        guid.is_some(),
        rect.map(|r| (r.left, r.top, r.right, r.bottom))
    );
    match (corner, rect) {
        (1, Some(rect)) => pack_point(rect.left, rect.top),
        // Shell32 adds the second pair to the first: it asks for the size
        // here, not the bottom-right corner (verified against its own
        // Shell_NotifyIconGetRect: returning right/bottom doubled the rect).
        (2, Some(rect)) => pack_point(rect.right - rect.left, rect.bottom - rect.top),
        _ => 0,
    }
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| {
        // SAFETY: Registers a broadcast message; no handles involved.
        unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
    })
}

/// Whether another process already owns the notification area.
#[must_use]
pub fn foreign_tray_present() -> bool {
    // SAFETY: Read-only window lookup by class name.
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None).is_ok() }
}

/// Starts the host, or returns `None` when Explorer's tray still exists.
///
/// `notify` receives `message` (a `WM_APP` range id) whenever the icon list
/// changes; the UI then reads [`TrayHost::icons`].
pub fn start(notify: HWND, message: u32) -> Option<TrayHost> {
    if foreign_tray_present() {
        return None;
    }
    start_with(w!("Shell_TrayWnd"), notify, message)
}

/// Same host under another class name. Only tests use it: the real protocol
/// requires `Shell_TrayWnd`, and registering that while Explorer runs would
/// steal its icons.
#[doc(hidden)]
pub fn start_with(class: PCWSTR, notify: HWND, message: u32) -> Option<TrayHost> {
    // SAFETY: The class and window are created on the UI thread; the window is
    // never shown, it exists so `Shell_NotifyIcon` can find it.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?
    };
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    // Allow lower-integrity processes to send `WM_COPYDATA` and `TaskbarCreated`
    // to our tray host (matches Explorer's UIPI exception).
    // SAFETY: Our own live window; message-filter calls are best-effort.
    unsafe {
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created(), MSGFLT_ALLOW, None);
    }
    STORE.with(|cell| {
        *cell.borrow_mut() = Some(Store {
            notify,
            message,
            icons: Vec::new(),
        });
    });
    diag!("[tray] host created hwnd={:?}", hwnd);
    Some(TrayHost { hwnd })
}

/// The live notification-area host.
pub struct TrayHost {
    hwnd: HWND,
}

impl TrayHost {
    /// A snapshot for drawing. Cheap enough to call on every tray change.
    #[must_use]
    pub fn icons(&self) -> Vec<TrayIcon> {
        STORE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|store| store.icons.clone())
                .unwrap_or_default()
        })
    }

    /// Returns the owning process id for a registered tray icon, if live.
    #[must_use]
    pub fn owner_pid(&self, key: &Key) -> Option<u32> {
        let window = STORE.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|store| store.icons.iter().find(|icon| &icon.key == key))
                .map(|icon| icon.window)
        })?;
        let mut pid = 0u32;
        // SAFETY: read-only query on a window handle from the tray table.
        unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
        (pid != 0).then_some(pid)
    }

    /// Sends a click back to the owning application, in the packing that
    /// matches the version the application asked for.
    ///
    /// v3: `wParam` = icon id, `lParam` = the mouse message itself. Explorer
    /// plays the whole mouse sequence (press *and* release) because clients
    /// disagree on which one they answer; see [`press_of`].
    /// v4 swaps both, and the documentation is not intuitive here: **the event
    /// goes in `lParam`** (`LOWORD` = event, `HIWORD` = icon id) while
    /// **`wParam` carries the cursor** (`GET_X_LPARAM` / `GET_Y_LPARAM`).
    /// Sending it the other way round — event in `wParam`, cursor in `lParam` —
    /// makes every v4 application read a coordinate pair as the event and
    /// ignore the click, which is exactly what was happening.
    pub fn activate(&self, key: &Key, event: u32) {
        let Some(icon) = STORE.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|store| store.icons.iter().find(|icon| &icon.key == key).cloned())
        }) else {
            return;
        };
        if icon.callback == 0 {
            return;
        }
        let target = HWND(icon.window as *mut _);
        let point = if let Some(rect) = rect_for_key(key) {
            let class = window_class_name(target);
            v4_anchor(rect, event, &class)
        } else {
            let mut cursor = windows::Win32::Foundation::POINT::default();
            // SAFETY: `cursor` is a valid output parameter.
            let _ = unsafe { GetCursorPos(&mut cursor) };
            cursor
        };
        let version = icon.version;
        // Explorer parity: the application calls `SetForegroundWindow` on its
        // own window while handling the click, and it can only do that with the
        // foreground right. Our bar is `WS_EX_NOACTIVATE`, so it never holds
        // that right itself; handing it to the owning process is what lets the
        // window actually come forward instead of the click looking like a
        // no-op. ManagedShell does the same with the owner's process id.
        let mut pid = 0u32;
        // SAFETY: read-only query about a live window from the protocol.
        unsafe { GetWindowThreadProcessId(target, Some(&mut pid)) };
        // SAFETY: grants the foreground right to the process the user clicked.
        let granted = unsafe { AllowSetForegroundWindow(pid) };

        // One message to the owner, in one of the two packings. Which events
        // and which packing to use is decided by the caller.
        let post = |raw_event: u32, v4: bool| {
            let (wparam, lparam) = if v4 {
                // MAKELPARAM(event, id): event low, id high.
                // `raw_event` is already the exact message for this packet —
                // do NOT pass it through `v4_event` again, which used to turn
                // `WM_RBUTTONDOWN`/`WM_RBUTTONUP` into `WM_CONTEXTMENU`.
                let packed_event = u32::from(raw_event as u16) | ((icon.id & 0xFFFF) << 16);
                let packed_point = (point.x as u32 & 0xFFFF) | ((point.y as u32 & 0xFFFF) << 16);
                (WPARAM(packed_point as usize), LPARAM(packed_event as isize))
            } else {
                (WPARAM(icon.id as usize), LPARAM(raw_event as isize))
            };
            // SAFETY: posts to the owning application's window, which the
            // protocol requires; no synthetic input is generated.
            let sent = unsafe { PostMessageW(Some(target), icon.callback, wparam, lparam) };
            diag!(
                "[tray] activate v{} id={} v4={} event=0x{:04x} callback=0x{:x} wparam=0x{:08x} lparam=0x{:08x} sent={} fg_grant={} target={:?}",
                version,
                icon.id,
                v4,
                raw_event,
                icon.callback,
                wparam.0,
                lparam.0,
                sent.is_ok(),
                granted.is_ok(),
                target
            );
        };

        // A v4 client only understands v4 packing: legacy messages would be
        // read as a cursor position and an icon id of 0. v3 / unversioned
        // icons take legacy packing with both press and release, which is
        // what keeps Electron icons (QQ, WorkBuddy) answering clicks.
        for (raw_event, v4) in callback_sequence(version, event) {
            post(raw_event, v4);
        }
    }
}

/// Computes the `wParam` anchor point for a v4 tray callback.
///
/// * Non-context clicks (left/middle/double) use the icon center.
/// * Standard v4 context menus (OBS / Qt 6 / WinUI / Electron v4) treat the
///   anchor as their menu origin, so `(center_x, rect.bottom)` places the menu
///   flush below the top menu bar.
/// * Qt 5 tray icons (e.g. WeChat `Qt51514WxTrayIconMessageWindowClass`) open
///   their `QMenu` *above* the anchor (assuming a bottom taskbar) and clip to
///   the bottom of the desktop if `y` is near the top edge; compensating by a
///   DPI-scaled headroom keeps them right beneath the bar without pushing other
///   v4 apps 66 px into mid-air.
fn v4_anchor(rect: RECT, event: u32, target_class: &str) -> windows::Win32::Foundation::POINT {
    let cx = (rect.left + rect.right) / 2;
    let cy = (rect.top + rect.bottom) / 2;
    if event != WM_RBUTTONUP {
        return windows::Win32::Foundation::POINT { x: cx, y: cy };
    }
    if target_class.starts_with("Qt5") {
        let icon_h = (rect.bottom - rect.top).max(16) as f32;
        let scale = (icon_h / 16.0).clamp(1.0, 3.0);
        let headroom = (66.0 * scale).round() as i32;
        let inset = (24.0 * scale).round() as i32;
        return windows::Win32::Foundation::POINT {
            x: cx + inset,
            y: rect.bottom + headroom,
        };
    }
    windows::Win32::Foundation::POINT {
        x: cx,
        y: rect.bottom,
    }
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    // SAFETY: `buf` is a local writable UTF-16 buffer of its reported length.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

impl Drop for TrayHost {
    fn drop(&mut self) {
        WINDOW.store(0, Ordering::Release);
        STORE.with(|cell| {
            cell.borrow_mut().take();
        });
        // SAFETY: Our own window, destroyed once.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == taskbar_created() {
        // `announce()` broadcasts this very message; our own host receives a
        // copy of our own post. Counting them keeps our broadcast from being
        // mistaken for Explorer coming back (which made the dock tear its own
        // desktop down the moment it appeared).
        if handle_taskbar_created(
            &SELF_ANNOUNCE,
            crate::shell_startup::explorer_running(),
            is_ours(),
        ) {
            EXPLORER_RETURNED.store(true, Ordering::Release);
            notify();
        }
        return LRESULT(0);
    }
    if msg == WM_COPYDATA {
        // SAFETY: For WM_COPYDATA the lParam is a live COPYDATASTRUCT whose
        // lpData points to cbData readable bytes for the duration of the call.
        let data = unsafe { &*(l.0 as *const COPYDATASTRUCT) };
        if data.dwData == 3 {
            return LRESULT(get_rect_answer(data));
        }
        if data.cbData > 0 && !data.lpData.is_null() {
            // SAFETY: The sender guarantees `cbData` bytes at `lpData`.
            let bytes =
                unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) };
            let changed = apply(data.dwData, bytes);
            if tray_diag() {
                let parsed = parse(bytes);
                let summary = parsed.as_ref().map_or_else(
                    || "none".to_string(),
                    |n| format!("flags=0x{:x} icon={} win={}", n.flags, n.icon, n.window),
                );
                let total = STORE.with(|cell| cell.borrow().as_ref().map_or(0, |s| s.icons.len()));
                let head: String = bytes
                    .iter()
                    .take(72)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                diag!(
                    "[tray] copy verb={} cb={} size={} flags64=0x{:x} head={} parsed={} changed={} total={}",
                    data.dwData,
                    data.cbData,
                    u32_at(bytes, 0).unwrap_or(0),
                    u32_at(bytes, 20).unwrap_or(0),
                    head,
                    summary,
                    changed,
                    total
                );
            }
            if changed {
                notify();
            }
        } else {
            diag!("[tray] copy empty dwData={} cb={}", data.dwData, data.cbData);
        }
        // Explorer answers `TRUE` to every `Shell_NotifyIcon` copy; the caller
        // treats anything else as a failure and stops sending the icon at all.
        // Returning 0 here is why apps added a placeholder with `hIcon = 0` and
        // never came back with the artwork.
        return LRESULT(1);
    }
    if msg == 0x0084 {
        // WM_NCHITTEST: a 0×0 hidden window; nothing to hit.
        return LRESULT(0);
    }
    let _ = hwnd;
    let _ = w;
    // SAFETY: Default handling for every other message.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn notify() {
    let Some((hwnd, message)) = STORE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|store| (store.notify, store.message))
    }) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: Posts a value-only notification to our own UI window.
    unsafe {
        let _ = PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0));
    }
}

/// Drops records whose notification window no longer exists.
///
/// An application that is closed — or that crashes — never sends
/// `NIM_DELETE`, so the icon it registered stays in the list for the life of
/// the session: it is drawn on every refresh, and a click on it goes to a
/// window that is gone. That is the report of the antivirus icon staying in
/// the bar after the program was quit. Wallpaper Engine does the same thing
/// on every wallpaper change, under a new window handle.
///
/// A handle from the protocol is only meaningful while its window lives, so
/// `IsWindow` is the whole test. A zero handle is never a window and always
/// means "this record cannot be clicked".
fn prune(icons: &mut Vec<TrayIcon>) {
    icons.retain(|icon| {
        if icon.window == 0 {
            return false;
        }
        // SAFETY: Read-only query about a handle that came from the protocol.
        unsafe { IsWindow(Some(HWND(icon.window as *mut _))) }.as_bool()
    });
}

/// Drops the icons of applications that are gone, whoever they are.
///
/// Cheap enough for a slow timer and callable from any thread. Returns whether
/// anything was removed, and posts the change notification itself so the bar
/// redraws without knowing about this at all.
pub fn sweep() -> bool {
    let removed = STORE.with(|cell| {
        let mut borrowed = cell.borrow_mut();
        let Some(store) = borrowed.as_mut() else {
            return false;
        };
        let before = store.icons.len();
        prune(&mut store.icons);
        if store.icons.len() != before {
            diag!(
                "[tray] sweep dropped {} icon(s) whose window is gone",
                before - store.icons.len()
            );
        }
        store.icons.len() != before
    });
    if removed {
        notify();
    }
    removed
}

/// Applies one `Shell_NotifyIcon` call. Returns whether the list changed.
fn apply(verb: usize, bytes: &[u8]) -> bool {
    // Prefer the real wire format: `dwData` is the message *kind*, not the
    // verb, and the verb only exists inside the payload. The fallback keeps
    // the bare-`NOTIFYICONDATAW` path working for the in-process probe.
    let (verb, notification) = match parse_message(bytes) {
        Some(parsed) => parsed,
        None => {
            let allow_empty_flags = matches!(verb, NIM_DELETE | NIM_SETVERSION);
            match parse_with_verb(bytes, allow_empty_flags) {
                Some(notification) => (verb, notification),
                None => return false,
            }
        }
    };
    STORE.with(|cell| {
        let mut borrowed = cell.borrow_mut();
        let Some(store) = borrowed.as_mut() else {
            return false;
        };
        let key = notification.key();
        match verb {
            NIM_ADD | NIM_MODIFY => {
                // An application that re-creates its notification window leaves
                // the icon it registered under the old handle behind: Wallpaper
                // Engine does this on every wallpaper change and never sends
                // `NIM_DELETE` for the previous handle, so the list keeps a
                // record whose window is already destroyed. It draws a second,
                // identical icon that can never answer a click. A destroyed
                // window can never be clicked again, so dropping the record is
                // always safe.
                prune(&mut store.icons);
                let image = if notification.flags & NIF_ICON != 0 && notification.icon != 0 {
                    icon_image(notification.icon)
                } else {
                    None
                };
                match store.icons.iter_mut().find(|icon| icon.key == key) {
                    Some(icon) => {
                        if notification.flags & NIF_TIP != 0 {
                            icon.tip = notification.tip;
                        }
                        if notification.flags & NIF_STATE != 0
                            && notification.state_mask & NIS_HIDDEN != 0
                        {
                            icon.visible = !notification.hidden;
                        }
                        if notification.flags & NIF_MESSAGE != 0 {
                            icon.callback = notification.callback;
                        }
                        if sane_version(notification.version) != 0 {
                            icon.version = sane_version(notification.version);
                        }
                        if image.is_some() {
                            icon.image = image;
                        }
                    }
                    None => store.icons.push(TrayIcon {
                        key,
                        tip: notification.tip,
                        visible: !(notification.flags & NIF_STATE != 0
                            && notification.state_mask & NIS_HIDDEN != 0
                            && notification.hidden),
                        image,
                        callback: notification.callback,
                        version: sane_version(notification.version),
                        window: notification.window,
                        id: notification.id,
                    }),
                }
                true
            }
            NIM_DELETE => {
                let before = store.icons.len();
                store.icons.retain(|icon| icon.key != key);
                store.icons.len() != before
            }
            NIM_SETVERSION => {
                // Only 3 and 4 are defined. Coercing an unparsed 0 to 4 packs
                // the callback for an icon that may have asked for v3, and
                // forcing 3 up to 4 breaks every application on current
                // Windows; both were live bugs.
                if matches!(notification.version, 3 | 4)
                    && let Some(icon) = store.icons.iter_mut().find(|icon| icon.key == key)
                {
                    icon.version = notification.version;
                    diag!("[tray] setversion icon={} v={}", icon.id, icon.version);
                }
                false
            }
            // NIM_SETFOCUS only asks the shell to keep keyboard focus in the
            // tray; there is nothing to change.
            NIM_SETFOCUS => false,
            _ => false,
        }
    })
}

/// Copies an icon into premultiplied BGRA. `hIcon` belongs to the sender, so
/// the pixels are read immediately and the handle is never kept.
fn icon_image(icon: isize) -> Option<IconImage> {
    use windows::Win32::UI::WindowsAndMessaging::GetIconInfo;
    use windows::Win32::Graphics::Gdi::BITMAP;

    let handle = windows::Win32::UI::WindowsAndMessaging::HICON(icon as *mut _);
    let mut info = ICONINFO::default();
    // SAFETY: `handle` came from the sender's NOTIFYICONDATA and is valid for
    // the duration of this call.
    if unsafe { GetIconInfo(handle, &mut info) }.is_err() {
        diag!("[tray] GetIconInfo failed icon={icon}");
        return None;
    }
    let cleanup = |info: &ICONINFO| {
        // SAFETY: The bitmaps are ours (GetIconInfo copies them).
        unsafe {
            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
        }
    };
    if info.hbmColor.is_invalid() {
        // A monochrome icon has only a mask; drawing it correctly needs the
        // system colours, and tray icons are colour in practice.
        cleanup(&info);
        diag!("[tray] monochrome icon={icon}");
        return None;
    }
    let mut bitmap = BITMAP::default();
    // SAFETY: `bitmap` has its size in the structure.
    let written = unsafe {
        windows::Win32::Graphics::Gdi::GetObjectW(
            info.hbmColor.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bitmap).cast()),
        )
    };
    if written == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        cleanup(&info);
        diag!("[tray] bad bitmap icon={icon} written={written}");
        return None;
    }
    let (width, height) = (bitmap.bmWidth as u32, bitmap.bmHeight as u32);
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bitmap.bmWidth,
            biHeight: -bitmap.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    // SAFETY: The buffer is `width * height * 4` bytes, what 32 bpp needs.
    let rows = unsafe {
        let dc = GetDC(None);
        let rows = GetDIBits(
            dc,
            info.hbmColor,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        rows
    };
    cleanup(&info);
    if rows == 0 {
        diag!("[tray] GetDIBits rows=0 icon={icon}");
        return None;
    }
    diag!("[tray] icon ok {width}x{height}");
    Some(from_pixels(width, height, bgra))
}

/// The process id that owns the tray window, if it is ours.
#[must_use]
pub fn tray_owner() -> Option<u32> {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid output; the handle is our own window.
    unsafe {
        GetWindowThreadProcessId(HWND(raw as *mut _), Some(&mut pid));
    }
    Some(pid)
}

/// Whether the tray window still belongs to this process.
#[must_use]
pub fn is_ours() -> bool {
    tray_owner().is_some_and(|pid| {
        // SAFETY: Read-only query about the current process.
        pid == unsafe { GetCurrentProcessId() }
    })
}

/// Watches for Explorer's notification area going away, so the host can take
/// over while Winova is already running. Out-of-context hook: Windows calls
/// back on this thread's message loop; nothing is injected.
pub struct Watcher {
    hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
}

impl Watcher {
    /// Asks to be notified through `message` on `notify` when a top-level
    /// `Shell_TrayWnd` is destroyed.
    pub fn explorer_gone(notify: HWND, message: u32) -> Option<Self> {
        use windows::Win32::UI::{
            Accessibility::SetWinEventHook,
            WindowsAndMessaging::{
                EVENT_OBJECT_DESTROY, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
            },
        };
        NOTIFY.store(notify.0 as isize, Ordering::Release);
        MESSAGE.store(message, Ordering::Release);
        // SAFETY: The callback lives for the whole process; the hook is
        // removed in `Drop`. Out-of-context hooks run on this thread's loop.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_DESTROY,
                None,
                Some(tray_destroyed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!hook.is_invalid()).then_some(Self { hook })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: The hook was installed by `explorer_gone` and is removed once.
        unsafe {
            let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(self.hook);
        }
    }
}

static NOTIFY: AtomicIsize = AtomicIsize::new(0);
static MESSAGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

unsafe extern "system" fn tray_destroyed(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    event: u32,
    window: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    const OBJID_WINDOW: i32 = 0;
    if event != windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_DESTROY
        || window.0.is_null()
        || id_object != OBJID_WINDOW
        || id_child != 0
    {
        return;
    }
    // Every window is destroyed eventually; only the tray matters.
    let name = {
        let mut buffer = [0u16; 32];
        // SAFETY: `buffer` is a valid output for at most 32 UTF-16 units.
        let length = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetClassNameW(window, &mut buffer)
        };
        String::from_utf16_lossy(&buffer[..length.max(0) as usize])
    };
    if name != "Shell_TrayWnd" {
        return;
    }
    let notify = NOTIFY.load(Ordering::Acquire);
    let message = MESSAGE.load(Ordering::Acquire);
    if notify != 0 && message != 0 {
        // SAFETY: Posts a value-only notification to our own UI window.
        unsafe {
            let _ = PostMessageW(Some(HWND(notify as *mut _)), message, WPARAM(0), LPARAM(0));
        }
    }
}

/// How many `announce()` broadcasts still have their copy queued in our own
/// tray window. Each copy is ignored once, so our broadcast is never read as
/// Explorer returning.
static SELF_ANNOUNCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Decides whether a received `TaskbarCreated` broadcast truly means
/// Explorer has returned.
///
/// Ignores our own `SELF_ANNOUNCE` echoes and ignores stray third-party
/// broadcasts while Explorer is not running and this process still owns
/// `Shell_TrayWnd`.
fn handle_taskbar_created(
    self_announce: &std::sync::atomic::AtomicU32,
    explorer_running: bool,
    owns_tray: bool,
) -> bool {
    if self_announce
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
            pending.checked_sub(1)
        })
        .is_ok()
    {
        return false;
    }
    explorer_running || !owns_tray
}

/// Broadcasts `TaskbarCreated` so applications that were already running add
/// their icons to this host. Explorer does the same when it starts.
pub fn announce() {
    let message = taskbar_created();
    if message == 0 {
        return;
    }
    SELF_ANNOUNCE.fetch_add(1, Ordering::AcqRel);
    diag!("[tray] announce msg={message}");
    // SAFETY: Non-blocking broadcast (matching Explorer); falls back to
    // `PostMessageW` if `SendNotifyMessageW` fails.
    unsafe {
        if SendNotifyMessageW(
            windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
            message,
            WPARAM(0),
            LPARAM(0),
        )
        .is_err()
        {
            let _ = PostMessageW(
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_BROADCAST),
                message,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

static EXPLORER_RETURNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a `TaskbarCreated` broadcast arrived while this host was running:
/// Explorer is back and owns the notification area again.
#[must_use]
pub fn explorer_returned() -> bool {
    EXPLORER_RETURNED.load(Ordering::Acquire)
}

/// Clears the flag after the dock has yielded.
pub fn clear_explorer_returned() {
    EXPLORER_RETURNED.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide_payload(flags: u32, id: u32, callback: u32, tip: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 976];
        bytes[0..4].copy_from_slice(&976u32.to_le_bytes());
        // A message-only window handle is not needed for parsing: the tests
        // call the layout directly.
        bytes[8..16].copy_from_slice(&0x1234usize.to_le_bytes());
        bytes[16..20].copy_from_slice(&id.to_le_bytes());
        bytes[20..24].copy_from_slice(&flags.to_le_bytes());
        bytes[24..28].copy_from_slice(&callback.to_le_bytes());
        for (index, unit) in tip.encode_utf16().take(127).enumerate() {
            let offset = 40 + index * 2;
            bytes[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    fn narrow_payload(flags: u32, id: u32, callback: u32, tip: &str) -> Vec<u8> {
        let mut bytes = vec![0u8; 956];
        bytes[0..4].copy_from_slice(&956u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&0x1234u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&id.to_le_bytes());
        bytes[12..16].copy_from_slice(&flags.to_le_bytes());
        bytes[16..20].copy_from_slice(&callback.to_le_bytes());
        for (index, unit) in tip.encode_utf16().take(127).enumerate() {
            let offset = 24 + index * 2;
            bytes[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_wide_notification_carries_id_tip_and_callback() {
        let bytes = wide_payload(NIF_MESSAGE | NIF_TIP, 7, 0x0400 + 1, "微信");
        let notification = parse_at(&bytes, &WIDE, false).expect("wide layout");
        assert_eq!(notification.id, 7);
        assert_eq!(notification.window, 0x1234);
        assert_eq!(notification.callback, 0x0401);
        assert_eq!(notification.tip, "微信");
    }

    #[test]
    fn a_narrow_notification_uses_four_byte_handles() {
        let bytes = narrow_payload(NIF_MESSAGE | NIF_TIP | NIF_STATE, 3, 0x0400 + 2, "QQ");
        let notification = parse_at(&bytes, &NARROW, true).expect("narrow layout");
        assert_eq!(notification.id, 3);
        assert_eq!(notification.callback, 0x0402);
        assert_eq!(notification.tip, "QQ");
        assert!(!notification.hidden);
    }

    #[test]
    fn hidden_state_is_read() {
        let mut bytes = wide_payload(NIF_STATE, 1, 0, "");
        bytes[296..300].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        let notification = parse_at(&bytes, &WIDE, false).expect("wide layout");
        assert!(notification.hidden);
    }

    #[test]
    fn a_zero_guid_is_not_an_identity() {
        let mut bytes = wide_payload(NIF_GUID, 9, 0, "");
        bytes[952..968].copy_from_slice(&[0u8; 16]);
        let notification = parse_at(&bytes, &WIDE, false).expect("wide layout");
        assert_eq!(
            notification.key(),
            Key::Id {
                window: 0x1234,
                id: 9
            }
        );
    }

    #[test]
    fn a_real_guid_is_the_identity() {
        let mut bytes = wide_payload(NIF_GUID, 9, 0, "");
        bytes[952..968].copy_from_slice(&[7u8; 16]);
        let notification = parse_at(&bytes, &WIDE, false).expect("wide layout");
        assert_eq!(notification.key(), Key::Guid([7u8; 16]));
    }

    #[test]
    fn a_truncated_payload_is_rejected() {
        let bytes = wide_payload(NIF_TIP, 1, 0, "x");
        assert!(parse_at(&bytes[..40], &WIDE, false).is_none());
    }

    #[test]
    fn an_appbar_payload_is_not_an_icon() {
        // Appbar notifications arrive on the same `WM_COPYDATA` and are 40–64
        // bytes; reading one as a record used to invent a tray icon.
        let mut bytes = vec![0u8; 64];
        bytes[0..4].copy_from_slice(&40u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert!(parse(&bytes).is_none());
    }

    /// End to end through the window procedure: a sender adds an icon with a
    /// real handle, the host decodes and stores it. Uses a private class name
    /// so Explorer's notification area is never involved.
    #[test]
    #[ignore = "creates windows; run manually"]
    fn copy_data_adds_and_removes_an_icon() {
        use windows::Win32::{
            Foundation::WPARAM,
            UI::WindowsAndMessaging::{
                CreateWindowExW, IDI_APPLICATION, LoadIconW, SendMessageW, WS_POPUP,
            },
        };
        // SAFETY: Windows are created and destroyed inside the test; the
        // payload outlives the synchronous SendMessage.
        unsafe {
            let instance = GetModuleHandleW(None).expect("module");
            let notify = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("probe"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("notify window");
            let class = w!("WinovaTrayProbe");
            let host = start_with(class, notify, 0x8000 + 29).expect("host");
            let icon = LoadIconW(None, IDI_APPLICATION).expect("stock icon");

            let mut bytes = wide_payload(NIF_MESSAGE | NIF_TIP | NIF_ICON, 42, 0x0400 + 9, "探针");
            bytes[8..16].copy_from_slice(&(notify.0 as usize).to_le_bytes());
            bytes[32..40].copy_from_slice(&(icon.0 as usize).to_le_bytes());
            let data = COPYDATASTRUCT {
                dwData: NIM_ADD,
                cbData: bytes.len() as u32,
                lpData: bytes.as_ptr().cast_mut().cast(),
            };
            let target = FindWindowW(class, None).expect("host window");
            SendMessageW(
                target,
                WM_COPYDATA,
                Some(WPARAM(notify.0 as usize)),
                Some(LPARAM((&raw const data) as isize)),
            );
            let icons = host.icons();
            assert_eq!(icons.len(), 1, "one icon after NIM_ADD");
            assert_eq!(icons[0].tip, "探针");
            assert!(icons[0].image.is_some(), "stock icon decoded");
            assert_eq!(icons[0].key, Key::Id { window: notify.0 as isize, id: 42 });

            data.dwData;
            let delete = COPYDATASTRUCT {
                dwData: NIM_DELETE,
                cbData: bytes.len() as u32,
                lpData: bytes.as_ptr().cast_mut().cast(),
            };
            SendMessageW(
                target,
                WM_COPYDATA,
                Some(WPARAM(notify.0 as usize)),
                Some(LPARAM((&raw const delete) as isize)),
            );
            assert!(host.icons().is_empty(), "gone after NIM_DELETE");
            drop(host);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(notify);
        }
    }

    /// The icon of an application that quit: no `NIM_DELETE` ever arrives, so
    /// the record has to be dropped by looking at the window it registered.
    /// That is the antivirus icon that stayed in the bar after being closed.
    #[test]
    #[ignore = "creates windows; run manually"]
    fn sweep_drops_the_icon_of_a_window_that_is_gone() {
        use windows::Win32::{
            Foundation::WPARAM,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, IDI_APPLICATION, LoadIconW, SendMessageW, WS_POPUP,
            },
        };
        // SAFETY: Windows are created and destroyed inside the test; the
        // payload outlives the synchronous `SendMessage`.
        unsafe {
            let instance = GetModuleHandleW(None).expect("module");
            let notify = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("probe"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("notify window");
            let class = w!("WinovaTraySweepProbe");
            let host = start_with(class, notify, 0x8000 + 31).expect("host");
            let icon = LoadIconW(None, IDI_APPLICATION).expect("stock icon");
            let mut bytes = wide_payload(NIF_MESSAGE | NIF_TIP | NIF_ICON, 7, 0x0400 + 3, "探针");
            bytes[8..16].copy_from_slice(&(notify.0 as usize).to_le_bytes());
            bytes[32..40].copy_from_slice(&(icon.0 as usize).to_le_bytes());
            let data = COPYDATASTRUCT {
                dwData: NIM_ADD,
                cbData: bytes.len() as u32,
                lpData: bytes.as_ptr().cast_mut().cast(),
            };
            let target = FindWindowW(class, None).expect("host window");
            SendMessageW(
                target,
                WM_COPYDATA,
                Some(WPARAM(notify.0 as usize)),
                Some(LPARAM((&raw const data) as isize)),
            );
            assert_eq!(host.icons().len(), 1, "one icon after NIM_ADD");

            // The application exits: its window goes with it, and nothing is
            // sent to the notification area.
            let _ = DestroyWindow(notify);
            assert!(host.icons().len() == 1, "still listed, as the sender never spoke again");
            assert!(sweep(), "the sweep removes it");
            assert!(host.icons().is_empty(), "gone once its window is gone");

            drop(host);
        }
    }

    #[test]
    fn version_four_packing_matches_the_documented_layout() {
        // LOWORD(lParam) = event, HIWORD(lParam) = id; wParam = x | y << 16.
        let id = 0x2Au32;
        let x = 0x1234u32;
        let y = 0x0567u32;
        let packed_event = u32::from(v4_event(WM_LBUTTONUP) as u16) | ((id & 0xFFFF) << 16);
        let packed_point = (x & 0xFFFF) | ((y & 0xFFFF) << 16);
        assert_eq!(packed_event & 0xFFFF, NIN_SELECT, "event in the low word");
        assert_eq!(packed_event >> 16, 0x2A, "id in the high word");
        assert_eq!(packed_point & 0xFFFF, 0x1234, "x in the low word");
        assert_eq!(packed_point >> 16, 0x0567, "y in the high word");
    }

    #[test]
    fn version_four_translates_both_buttons() {
        assert_eq!(v4_event(WM_LBUTTONUP), NIN_SELECT);
        assert_eq!(v4_event(WM_RBUTTONUP), WM_CONTEXTMENU);
        // Anything else (middle click, keyboard) passes through unchanged.
        assert_eq!(v4_event(0x0207), 0x0207);
    }

    #[test]
    fn v4_right_click_sequence_matches_explorer() {
        // Explorer's v4 right-click sequence: down → up → context menu, each
        // packed with the raw event in LOWORD(lParam) and id in HIWORD(lParam).
        let sequence = callback_sequence(4, WM_RBUTTONUP);
        let events: Vec<u32> = sequence.iter().map(|(event, _)| *event).collect();
        assert_eq!(events, vec![WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU]);
        assert!(sequence.iter().all(|(_, v4)| *v4), "every v4 packet uses v4 packing");

        let id = 0x1234u32;
        for (raw_event, _) in &sequence {
            let lparam = u32::from(*raw_event as u16) | ((id & 0xFFFF) << 16);
            assert_eq!((lparam >> 16) as u16 as u32, id, "HIWORD(lParam) == icon.id");
            assert_eq!((lparam & 0xFFFF), *raw_event as u16 as u32, "LOWORD(lParam) == raw event");
        }

        // Left clicks stay a single NIN_SELECT (no double-activation burst),
        // and v3 / unversioned keep legacy press + release.
        assert_eq!(callback_sequence(4, WM_LBUTTONUP), vec![(NIN_SELECT, true)]);
        assert_eq!(
            callback_sequence(0, WM_RBUTTONUP),
            vec![(WM_RBUTTONDOWN, false), (WM_RBUTTONUP, false)]
        );
    }

    #[test]
    fn a_legacy_click_plays_press_and_release() {
        // Electron's host window switches on `lParam` with cases for the press
        // events only, so sending just the release left every Electron tray
        // icon — QQ, WorkBuddy — deaf to clicks. Older clients answer the
        // release instead. Explorer sends both, and each client takes one.
        assert_eq!(press_of(WM_LBUTTONUP), WM_LBUTTONDOWN);
        assert_eq!(press_of(WM_RBUTTONUP), WM_RBUTTONDOWN);
        assert_eq!(press_of(WM_LBUTTONDOWN), WM_LBUTTONDOWN);
    }

    #[test]
    fn only_defined_versions_survive() {
        assert_eq!(sane_version(0), 0, "no version means the v3 layout");
        assert_eq!(sane_version(3), 3);
        assert_eq!(sane_version(4), 4);
        assert_eq!(sane_version(7), 0, "garbage must not be treated as v4");
    }

    #[test]
    fn v4_anchor_scopes_qt5_headroom_and_scales_with_dpi() {
        let icon_100 = RECT { left: 1538, top: 6, right: 1554, bottom: 22 };
        // Left click always hits the icon center, even for Qt5.
        let left = v4_anchor(icon_100, WM_LBUTTONUP, "Qt51514WxTrayIconMessageWindowClass");
        assert_eq!((left.x, left.y), (1546, 14));
        // Standard v4 right-click (OBS / Qt6 / WinUI) lands flush under the icon.
        let obs = v4_anchor(icon_100, WM_RBUTTONUP, "Qt672QWindowIcon");
        assert_eq!((obs.x, obs.y), (1546, 22));
        // Qt5 right-click gets DPI-scaled headroom (66, 24 at 100%; 99, 36 at 150%).
        let wx_100 = v4_anchor(icon_100, WM_RBUTTONUP, "Qt51514WxTrayIconMessageWindowClass");
        assert_eq!((wx_100.x, wx_100.y), (1546 + 24, 22 + 66));
        let icon_150 = RECT { left: 1530, top: 9, right: 1554, bottom: 33 };
        let wx_150 = v4_anchor(icon_150, WM_RBUTTONUP, "Qt51514WxTrayIconMessageWindowClass");
        assert_eq!((wx_150.x, wx_150.y), (1542 + 36, 33 + 99));
    }

    #[test]
    fn get_rect_answer_validates_magic_and_falls_back_across_guid_and_id() {
        let guid = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let key_guid = Key::Guid(guid);
        let hwnd_raw: u32 = 0x8001_2345;
        let id = 7u32;
        STORE.with(|cell| {
            *cell.borrow_mut() = Some(Store {
                notify: HWND::default(),
                message: 0,
                icons: vec![TrayIcon {
                    key: key_guid.clone(),
                    tip: String::new(),
                    image: None,
                    window: (hwnd_raw as i32) as isize, // sign-extended 64-bit HWND form
                    id,
                    callback: 0x8001,
                    version: 4,
                    visible: true,
                }],
            });
        });
        set_icon_rects(
            vec![(key_guid, RECT { left: 1442, top: 6, right: 1458, bottom: 22 })],
            None,
        );

        let make_payload = |magic: u32, corner: u32, with_guid: bool| -> [u8; 40] {
            let mut buf = [0u8; 40];
            buf[0..4].copy_from_slice(&magic.to_le_bytes());
            buf[4..8].copy_from_slice(&corner.to_le_bytes());
            buf[8..12].copy_from_slice(&32u32.to_le_bytes());
            buf[16..20].copy_from_slice(&hwnd_raw.to_le_bytes());
            buf[20..24].copy_from_slice(&id.to_le_bytes());
            if with_guid {
                buf[24..40].copy_from_slice(&guid);
            }
            buf
        };

        // Bad magic must return 0.
        let mut bad = make_payload(0x1111_2222, 1, true);
        let cds_bad = COPYDATASTRUCT {
            dwData: 3,
            cbData: bad.len() as u32,
            lpData: bad.as_mut_ptr().cast(),
        };
        assert_eq!(get_rect_answer(&cds_bad), 0);

        // Valid magic, queried by (hwnd, id) without GUID, must resolve the GUID-keyed icon
        // even when `icon.window` is sign-extended.
        let mut c1 = make_payload(GET_RECT_MAGIC, 1, false);
        let cds_1 = COPYDATASTRUCT {
            dwData: 3,
            cbData: c1.len() as u32,
            lpData: c1.as_mut_ptr().cast(),
        };
        assert_eq!(get_rect_answer(&cds_1), pack_point(1442, 6));

        let mut c2 = make_payload(GET_RECT_MAGIC, 2, true);
        let cds_2 = COPYDATASTRUCT {
            dwData: 3,
            cbData: c2.len() as u32,
            lpData: c2.as_mut_ptr().cast(),
        };
        assert_eq!(get_rect_answer(&cds_2), pack_point(16, 16));

        // Clean up thread-local test state.
        STORE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        set_icon_rects(Vec::new(), None);
    }

    #[test]
    fn taskbar_created_ignores_self_echo_and_stray_broadcasts() {
        let pending = std::sync::atomic::AtomicU32::new(1);
        // Self-announce echo is always swallowed even if Explorer were running.
        assert!(!handle_taskbar_created(&pending, true, true));
        assert_eq!(pending.load(Ordering::Acquire), 0);
        // Stray broadcast while Explorer is absent and we own the tray is ignored.
        assert!(!handle_taskbar_created(&pending, false, true));
        // Real Explorer return sets the flag.
        assert!(handle_taskbar_created(&pending, true, true));
        // Losing tray ownership also yields cleanly.
        assert!(handle_taskbar_created(&pending, false, false));
    }
}
