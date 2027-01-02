//! Central extension supervisor inside `winova.exe` (`docs/extensions.md` §8 首批实现).
//!
//! Coordinates:
//! - One isolated `ExtensionHost` process per installed extension (shared across
//!   its `widget`, `command`, `island`, `hotkey`, and `service` surfaces).
//! - Global hotkey registration via a dedicated Win32 message-only window so
//!   extensions never install global hooks.
//! - Zero-polling event fan-out (`clipboard.changed`, `theme.changed`).
//! - `Win + S` Smart Search command discovery & dispatch.

use std::{
    collections::HashMap,
    fs::File,
    os::windows::io::{AsRawHandle, FromRawHandle, RawHandle},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::channel,
    },
    thread,
    time::Duration,
};

use serde_json::json;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE,
            FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING, ReadDirectoryChangesW,
        },
        System::IO::CancelIoEx,
        System::LibraryLoader::GetModuleHandleW,
        UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
            RegisterHotKey, UnregisterHotKey,
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            HWND_MESSAGE, MSG, PostMessageW, RegisterClassW, TranslateMessage, WM_APP, WM_HOTKEY,
            WM_QUIT, WNDCLASSW,
        },
    },
    core::w,
};
use winova_ext::{ExtensionHost, InstalledExtension};

const WM_SYNC_HOTKEYS: u32 = WM_APP + 77;

#[derive(Clone, Debug)]
pub struct ExtCommandHit {
    pub ext_id: String,
    pub ext_name: String,
    pub command: String,
    pub title: String,
    pub subtitle: String,
}

#[derive(Clone)]
struct HotkeyBinding {
    ext_id: String,
    hotkey_id: String,
    mods: HOT_KEY_MODIFIERS,
    vk: u32,
}

struct RuntimeState {
    enabled: bool,
    dark: bool,
    hosts: HashMap<String, Arc<ExtensionHost>>,
    exts: Vec<InstalledExtension>,
    hotkeys: Vec<HotkeyBinding>,
    hotkey_hwnd: isize,
    watchers: HashMap<String, WatchHandle>,
}

struct WatchHandle {
    stop: Arc<AtomicBool>,
    dir: PathBuf,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            enabled: false,
            dark: true,
            hosts: HashMap::new(),
            exts: Vec::new(),
            hotkeys: Vec::new(),
            hotkey_hwnd: 0,
            watchers: HashMap::new(),
        }
    }
}

static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();

fn state() -> &'static Mutex<RuntimeState> {
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

/// Synchronizes running extension hosts with `extensions_enabled` & current theme.
pub fn sync(enabled: bool, dark: bool) {
    ensure_hotkey_thread();
    let old_hosts: Vec<Arc<ExtensionHost>>;
    let hotkey_hwnd: isize;
    {
        let Ok(mut guard) = state().lock() else {
            return;
        };
        guard.dark = dark;
        if !enabled {
            guard.enabled = false;
            old_hosts = guard.hosts.drain().map(|(_, h)| h).collect();
            guard.exts.clear();
            guard.hotkeys.clear();
            hotkey_hwnd = guard.hotkey_hwnd;
        } else {
            guard.enabled = true;
            // Skip extensions explicitly disabled in `extensions-state.json`.
            let installed: Vec<InstalledExtension> =
                winova_ext::registry::list(env!("CARGO_PKG_VERSION"))
                    .into_iter()
                    .filter(|ext| winova_ext::registry::is_enabled(&ext.manifest.id))
                    .collect();
            let mut next_hosts = HashMap::new();
            let mut next_hotkeys = Vec::new();
            for ext in &installed {
                let id = ext.manifest.id.clone();
                if let Some(existing) = guard.hosts.remove(&id) {
                    existing.set_theme(dark);
                    next_hosts.insert(id.clone(), existing);
                } else {
                    let host = Arc::new(ExtensionHost::spawn(ext.clone(), 1.0, dark));
                    next_hosts.insert(id.clone(), host);
                }
                if ext.manifest.has_permission("hotkey") {
                    for hk in &ext.manifest.hotkeys {
                        if let Some((mods, vk)) = parse_hotkey_combo(&hk.combo) {
                            next_hotkeys.push(HotkeyBinding {
                                ext_id: id.clone(),
                                hotkey_id: hk.id.clone(),
                                mods,
                                vk,
                            });
                        }
                    }
                }
            }
            old_hosts = guard.hosts.drain().map(|(_, h)| h).collect();
            guard.hosts = next_hosts;
            guard.exts = installed;
            guard.hotkeys = next_hotkeys;
            hotkey_hwnd = guard.hotkey_hwnd;
        }
    }
    for h in old_hosts {
        h.shutdown();
    }
    if let Ok(mut guard) = state().lock() {
        sync_dev_watchers(&mut guard);
    }
    if hotkey_hwnd != 0 {
        // SAFETY: Message-only window owned by our hotkey thread.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hotkey_hwnd as *mut core::ffi::c_void)),
                WM_SYNC_HOTKEYS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn stop_all() {
    sync(false, true);
    if let Ok(guard) = state().lock()
        && guard.hotkey_hwnd != 0
    {
        // SAFETY: Signal our message-only hotkey window to exit.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(guard.hotkey_hwnd as *mut core::ffi::c_void)),
                WM_QUIT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn host_for(ext_id: &str) -> Option<Arc<ExtensionHost>> {
    state().lock().ok()?.hosts.get(ext_id).cloned()
}

/// Gracefully restarts only extension `id` and refreshes widget rendering.
/// Also used by the `dev_watch` hot-reload directory monitor.
pub fn reload_extension(id: &str) {
    if !winova_ext::registry::is_enabled(id) {
        let old = state().lock().ok().and_then(|mut g| {
            g.exts.retain(|e| e.manifest.id != id);
            g.hotkeys.retain(|h| h.ext_id != id);
            g.hosts.remove(id)
        });
        if let Some(host) = old {
            host.shutdown();
        }
        crate::widgets::refresh_all();
        return;
    }

    let existing = state().lock().ok().and_then(|g| g.hosts.get(id).cloned());
    if let Some(host) = existing {
        // In-place restart preserves the `Arc<ExtensionHost>` cached by widgets.
        let h = Arc::clone(&host);
        thread::spawn(move || {
            h.restart();
            crate::widgets::refresh_all();
        });
        return;
    }

    // Not currently hosted (e.g. just enabled): spawn if global runtime is on.
    let enabled_dark = state().lock().ok().map(|g| (g.enabled, g.dark));
    if let Some((true, dark)) = enabled_dark
        && let Some(ext) = winova_ext::registry::list(env!("CARGO_PKG_VERSION"))
            .into_iter()
            .find(|e| e.manifest.id == id)
    {
        let host = Arc::new(ExtensionHost::spawn(ext.clone(), 1.0, dark));
        if let Ok(mut g) = state().lock() {
            if !g.exts.iter().any(|e| e.manifest.id == id) {
                g.exts.push(ext);
            }
            g.hosts.insert(id.to_owned(), host);
        }
        crate::widgets::refresh_all();
    }
    if let Ok(mut g) = state().lock() {
        sync_dev_watchers(&mut g);
    }
}

/// Starts/stops per-extension `ReadDirectoryChangesW` monitors matching the
/// `registry::is_dev_watch` set among running hosts.
fn sync_dev_watchers(guard: &mut RuntimeState) {
    let mut wanted: HashMap<String, PathBuf> = HashMap::new();
    if guard.enabled {
        for ext in &guard.exts {
            if winova_ext::registry::is_dev_watch(&ext.manifest.id) {
                let dir = ext.root_dir.clone();
                wanted.insert(ext.manifest.id.clone(), dir);
            }
        }
    }

    guard.watchers.retain(|id, w| {
        let keep = wanted.get(id).is_some_and(|dir| *dir == w.dir)
            && winova_ext::registry::is_dev_watch(id);
        if !keep {
            w.stop.store(true, Ordering::Release);
        }
        keep
    });

    for (id, dir) in wanted {
        if guard.watchers.contains_key(&id) {
            continue;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let handle = WatchHandle {
            stop: Arc::clone(&stop),
            dir: dir.clone(),
        };
        guard.watchers.insert(id.clone(), handle);
        thread::Builder::new()
            .name(format!("winova-ext-watch-{id}"))
            .spawn(move || dev_watch_loop(&id, &dir, &stop))
            .ok();
    }
}

fn notify_filter() -> FILE_NOTIFY_CHANGE {
    FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_CREATION
}

fn open_watch_dir(dir: &Path) -> Option<File> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let h = unsafe {
        CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;
    // SAFETY: Ownership transfers to `File` (closes handle on drop).
    Some(unsafe { File::from_raw_handle(h.0 as RawHandle) })
}

/// Zero-polling directory watcher: a pump thread blocks inside
/// `ReadDirectoryChangesW`, and the coordinator waits on the channel with an
/// 800ms debounce timer. Idle CPU usage is 0%, and disabling `dev_watch` exits
/// within 800ms even with no further file changes.
fn dev_watch_loop(id: &str, dir: &Path, stop: &Arc<AtomicBool>) {
    let Some(root_file) = open_watch_dir(dir) else {
        crate::trace::line(format_args!("ext-watch: cannot open directory {dir:?}"));
        return;
    };
    let Ok(pump_file) = root_file.try_clone() else {
        return;
    };
    let (tx, rx) = channel::<()>();
    let pump_stop = Arc::clone(stop);
    thread::spawn(move || {
        // Own a duplicated handle for the lifetime of blocking directory reads.
        let raw = pump_file.as_raw_handle();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if pump_stop.load(Ordering::Acquire) {
                break;
            }
            let mut bytes = 0u32;
            let ok = unsafe {
                ReadDirectoryChangesW(
                    windows::Win32::Foundation::HANDLE(raw as *mut core::ffi::c_void),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    false,
                    notify_filter(),
                    Some(&raw mut bytes),
                    None,
                    None,
                )
            }
            .is_ok();
            if !ok || tx.send(()).is_err() {
                break;
            }
        }
    });

    const DEBOUNCE: Duration = Duration::from_millis(800);
    loop {
        if stop.load(Ordering::Acquire) || !winova_ext::registry::is_dev_watch(id) {
            break;
        }
        // Wait for first change; timeout with no events = nothing to do.
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(()) => {
                // Debounce: drain until quiet for 800ms.
                loop {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    match rx.recv_timeout(DEBOUNCE) {
                        Ok(()) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                if !winova_ext::registry::is_dev_watch(id) || stop.load(Ordering::Acquire) {
                    break;
                }
                crate::trace::line(format_args!("ext-watch: hot reload {id}"));
                reload_extension(id);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Cancel any in-flight blocking ReadDirectoryChangesW so pump thread exits now.
    unsafe {
        let _ = CancelIoEx(
            windows::Win32::Foundation::HANDLE(root_file.as_raw_handle() as *mut core::ffi::c_void),
            None,
        );
    }
}

pub fn installed_extensions() -> Vec<InstalledExtension> {
    let Ok(guard) = state().lock() else {
        return Vec::new();
    };
    if !guard.enabled {
        return Vec::new();
    }
    guard.exts.clone()
}

pub fn notify_theme_changed(dark: bool) {
    let hosts: Vec<Arc<ExtensionHost>> = {
        let Ok(mut guard) = state().lock() else {
            return;
        };
        guard.dark = dark;
        guard.hosts.values().cloned().collect()
    };
    for h in hosts {
        h.set_theme(dark);
    }
}

pub fn notify_clipboard_changed() {
    let watchers: Vec<Arc<ExtensionHost>> = {
        let Ok(guard) = state().lock() else {
            return;
        };
        if !guard.enabled {
            return;
        }
        guard
            .hosts
            .values()
            .filter(|h| h.manifest().has_permission("clipboard.watch"))
            .cloned()
            .collect()
    };
    if watchers.is_empty() {
        return;
    }
    thread::spawn(move || {
        let Some(text) = winova_island_ipc::read_clipboard_text() else {
            return;
        };
        let payload = json!({ "text": text });
        for h in watchers {
            h.send_event("clipboard.changed", payload.clone());
        }
    });
}

/// Searches active extensions' `command` surfaces for `Win + S` Smart Search.
pub fn search_commands(query: &str) -> Vec<ExtCommandHit> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let Ok(guard) = state().lock() else {
        return Vec::new();
    };
    if !guard.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    for ext in &guard.exts {
        for surf in ext.manifest.command_surfaces() {
            let cmd = if surf.command.is_empty() {
                surf.id.clone()
            } else {
                surf.command.clone()
            };
            let title = if surf.title.is_empty() {
                format!("{} · {}", ext.manifest.name, cmd)
            } else {
                surf.title.clone()
            };
            let subtitle = if surf.description.is_empty() {
                format!("扩展命令 · {}", ext.manifest.name)
            } else {
                format!("{} · {}", ext.manifest.name, surf.description)
            };
            let hay = format!(
                "{} {} {} {} {}",
                ext.manifest.name, ext.manifest.id, cmd, title, surf.description
            )
            .to_ascii_lowercase();
            if hay.contains(&q) {
                out.push(ExtCommandHit {
                    ext_id: ext.manifest.id.clone(),
                    ext_name: ext.manifest.name.clone(),
                    command: cmd,
                    title,
                    subtitle,
                });
            }
        }
    }
    out
}

pub fn dispatch_command(ext_id: &str, name: &str, args: &str) {
    if let Some(host) = host_for(ext_id) {
        host.send_command(name, args);
    }
}

/* ----------------------------------------------------- hotkey message loop */

fn ensure_hotkey_thread() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        thread::spawn(hotkey_thread_main);
    });
}

fn hotkey_thread_main() {
    // SAFETY: Dedicated message-only window owned exclusively by this thread.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = w!("WinovaExtHotkeyHost");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(hotkey_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        });
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            class_name,
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        if let Ok(mut guard) = state().lock() {
            guard.hotkey_hwnd = hwnd.0 as isize;
        }
        let _ = PostMessageW(Some(hwnd), WM_SYNC_HOTKEYS, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        unregister_all_hotkeys(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

thread_local! {
    static ACTIVE_HOTKEYS: std::cell::RefCell<Vec<(i32, String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn unregister_all_hotkeys(hwnd: HWND) {
    ACTIVE_HOTKEYS.with(|slot| {
        for (id, _, _) in slot.borrow_mut().drain(..) {
            // SAFETY: Unregisters hotkey previously registered on this `hwnd`.
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
    });
}

fn apply_hotkeys(hwnd: HWND) {
    unregister_all_hotkeys(hwnd);
    let list: Vec<HotkeyBinding> = state()
        .lock()
        .map(|g| g.hotkeys.clone())
        .unwrap_or_default();
    ACTIVE_HOTKEYS.with(|slot| {
        let mut active = slot.borrow_mut();
        for (idx, binding) in list.into_iter().enumerate() {
            let id = (idx as i32) + 1;
            // SAFETY: Registers hotkey on our dedicated message-only window.
            let ok = unsafe {
                RegisterHotKey(Some(hwnd), id, binding.mods | MOD_NOREPEAT, binding.vk)
            }
            .is_ok();
            if ok {
                active.push((id, binding.ext_id, binding.hotkey_id));
            } else {
                crate::trace::line(format_args!(
                    "ext-hotkey: conflict registering {}:{} vk=0x{:X}",
                    binding.ext_id, binding.hotkey_id, binding.vk
                ));
            }
        }
    });
}

unsafe extern "system" fn hotkey_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SYNC_HOTKEYS => {
            apply_hotkeys(hwnd);
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            let hit = ACTIVE_HOTKEYS.with(|slot| {
                slot.borrow()
                    .iter()
                    .find(|(k, _, _)| *k == id)
                    .map(|(_, ext_id, hk_id)| (ext_id.clone(), hk_id.clone()))
            });
            if let Some((ext_id, hk_id)) = hit
                && let Some(host) = host_for(&ext_id)
            {
                host.send_hotkey(&hk_id);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Parses `"Ctrl+Alt+H"` / `"Ctrl+Shift+F9"` into Win32 modifiers + virtual key.
pub fn parse_hotkey_combo(combo: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk: Option<u32> = None;
    for raw in combo.split('+') {
        let tok = raw.trim().to_ascii_uppercase();
        match tok.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" | "META" => mods |= MOD_WIN,
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_uppercase() || b.is_ascii_digit() {
                    vk = Some(b as u32);
                }
            }
            s if s.starts_with('F') => {
                if let Ok(n) = s[1..].parse::<u32>()
                    && (1..=12).contains(&n)
                {
                    vk = Some(0x70 + (n - 1));
                }
            }
            "SPACE" => vk = Some(0x20),
            _ => return None,
        }
    }
    if mods.0 == 0 {
        return None;
    }
    Some((mods, vk?))
}

#[cfg(test)]
mod tests {
    use super::parse_hotkey_combo;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT};

    #[test]
    fn parses_valid_hotkey_combos_and_rejects_unmodified_keys() {
        let (m, vk) = parse_hotkey_combo("Ctrl+Alt+H").expect("valid");
        assert_eq!(m, MOD_CONTROL | MOD_ALT);
        assert_eq!(vk, b'H' as u32);

        let (m2, vk2) = parse_hotkey_combo("Ctrl+Shift+F9").expect("valid");
        assert_eq!(m2, MOD_CONTROL | MOD_SHIFT);
        assert_eq!(vk2, 0x78);

        // Single bare keys must be rejected so extensions cannot hijack typing.
        assert!(parse_hotkey_combo("H").is_none());
    }
}
