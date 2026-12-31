//! Winova WPE Phase 0 host probe (standalone spike).
//!
//! Two modes:
//!   --selftest : register only unique class names (`WinovaWpeProbe`,
//!                `WinovaWpeProbeChild`), create a hidden top-level window and a
//!                child, pump messages, post 0x052C to ourselves, print the
//!                window tree / styles / message counts. Safe to run while
//!                Explorer and Wallpaper Engine are running.
//!   --host     : register the real `Progman` / `WorkerW` class names and create
//!                a top-level Progman with a child WorkerW. Refuses to start if
//!                `FindWindowW("Progman")` already finds a window, unless
//!                `--force` is given. DO NOT run without explicit approval.
//!
//! Hard constraints honoured here: no input simulation, no injection, no hooks,
//! no registry writes, no touching other processes' windows. Only window
//! creation, message sending to our own windows, and read-only enumeration.

use std::io::Write;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows, EnumWindows,
    FindWindowW, GetAncestor, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    PostQuitMessage, RegisterClassW, SetProcessDPIAware, SetTimer, ShowWindow, TranslateMessage,
    UnregisterClassW, CS_HREDRAW, CS_VREDRAW, GA_PARENT, GWL_EXSTYLE, GWL_STYLE, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOW, WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE, WINDOW_EX_STYLE,
    WINDOW_STYLE,
};

const CLASS_PROBE: &str = "WinovaWpeProbe";
const CLASS_PROBE_CHILD: &str = "WinovaWpeProbeChild";
const CLASS_PROGMAN: &str = "Progman";
const CLASS_WORKERW: &str = "WorkerW";

const WM_WPE_HOST: u32 = 0x052C;
const TIMER_EXIT_ID: usize = 1;
const TIMER_INTERVAL_MS: u32 = 200;

const DEFAULT_PROGMAN_EX: u32 = 0x0020_0080; // WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW (Explorer shape)
const DEFAULT_WORKERW_EX: u32 = 0x0000_0000;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static START: OnceLock<Instant> = OnceLock::new();
static EXIT_SECS: AtomicU64 = AtomicU64::new(0);
static EXIT_REASON: AtomicU64 = AtomicU64::new(0); // 1=timer 2=main WM_DESTROY 3=GetMessage 0

static COUNT_TOTAL: AtomicU64 = AtomicU64::new(0);
static COUNT_HOST_MSG: AtomicU64 = AtomicU64::new(0);
static COUNT_DEFPROC: AtomicU64 = AtomicU64::new(0);
static COUNT_DEFPROC_LOGGED: AtomicU64 = AtomicU64::new(0);
static COUNT_TIMER: AtomicU64 = AtomicU64::new(0);
static COUNT_PAINT: AtomicU64 = AtomicU64::new(0);
static COUNT_DESTROY: AtomicU64 = AtomicU64::new(0);

fn log_line(msg: impl AsRef<str>) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", msg.as_ref());
    let _ = out.flush();
}

fn die(code: i32, msg: impl AsRef<str>) -> ! {
    eprintln!("error: {}", msg.as_ref());
    std::process::exit(code);
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hwnd_str(hwnd: HWND) -> String {
    format!("0x{:08X}", hwnd.0 as usize)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Selftest,
    Host,
}

struct Args {
    mode: Mode,
    seconds: u64,
    visible: bool,
    force: bool,
    ex_progman: u32,
    ex_worker: u32,
}

fn usage() -> String {
    [
        "wpe-host — Winova WPE Phase 0 probe (standalone spike)",
        "",
        "Usage:",
        "  wpe-host --selftest [--seconds N] [--visible]",
        "  wpe-host --host [--force] [--seconds N] [--visible] [--ex-progman 0xHEX] [--ex-worker 0xHEX]",
        "",
        "Modes:",
        "  --selftest   Register only unique classes (WinovaWpeProbe / WinovaWpeProbeChild);",
        "               hidden top-level + child, message loop, self-posted 0x052C, tree dump.",
        "  --host       Register real Progman/WorkerW classes and create the host tree.",
        "               Refuses to start when FindWindowW(\"Progman\") already exists unless --force.",
        "               DO NOT run without an approved Phase 1 experiment plan.",
        "",
        "Options:",
        "  --seconds N       Auto-exit and print a summary after N seconds.",
        "  --visible         Show windows (default hidden).",
        "  --force           Allow --host even if a Progman already exists (dangerous).",
        "  --ex-progman HEX  Override Progman extended style (default 0x00200080).",
        "  --ex-worker HEX   Override WorkerW extended style (default 0x00000000).",
        "  -h, --help        Show this help.",
    ]
    .join("\n")
}

fn parse_u32(text: &str) -> Result<u32, String> {
    let t = text.trim();
    let (radix, body) = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        (16, h)
    } else {
        (10, t)
    };
    u32::from_str_radix(body, radix).map_err(|e| format!("invalid number {text:?}: {e}"))
}

fn parse_args() -> Args {
    let mut mode: Option<Mode> = None;
    let mut seconds: u64 = 0;
    let mut visible = false;
    let mut force = false;
    let mut ex_progman: Option<u32> = None;
    let mut ex_worker: Option<u32> = None;

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].as_str();
        match arg {
            "--selftest" => {
                if mode.is_some() {
                    die(1, format!("{}: choose exactly one of --selftest / --host", arg));
                }
                mode = Some(Mode::Selftest);
            }
            "--host" => {
                if mode.is_some() {
                    die(1, format!("{}: choose exactly one of --selftest / --host", arg));
                }
                mode = Some(Mode::Host);
            }
            "--seconds" => {
                i += 1;
                let raw = argv.get(i).unwrap_or_else(|| die(1, "--seconds requires a value"));
                seconds = raw
                    .parse::<u64>()
                    .unwrap_or_else(|e| die(1, format!("invalid --seconds {raw:?}: {e}")));
            }
            "--visible" => visible = true,
            "--force" => force = true,
            "--ex-progman" => {
                i += 1;
                let raw = argv.get(i).unwrap_or_else(|| die(1, "--ex-progman requires a value"));
                ex_progman = Some(parse_u32(raw).unwrap_or_else(|e| die(1, e)));
            }
            "--ex-worker" => {
                i += 1;
                let raw = argv.get(i).unwrap_or_else(|| die(1, "--ex-worker requires a value"));
                ex_worker = Some(parse_u32(raw).unwrap_or_else(|e| die(1, e)));
            }
            "-h" | "--help" => {
                log_line(usage());
                std::process::exit(0);
            }
            other => die(1, format!("unknown argument {other:?}\n\n{}", usage())),
        }
        i += 1;
    }

    let mode = mode.unwrap_or_else(|| die(1, format!("missing mode\n\n{}", usage())));
    Args {
        mode,
        seconds,
        visible,
        force,
        ex_progman: ex_progman.unwrap_or(DEFAULT_PROGMAN_EX),
        ex_worker: ex_worker.unwrap_or(DEFAULT_WORKERW_EX),
    }
}

fn decode_style(style: u32, ex: u32) -> String {
    let mut flags: Vec<&str> = Vec::new();
    if style & WS_POPUP.0 != 0 {
        flags.push("WS_POPUP");
    }
    if style & WS_CHILD.0 != 0 {
        flags.push("WS_CHILD");
    }
    if style & WS_VISIBLE.0 != 0 {
        flags.push("WS_VISIBLE");
    }
    if style & WS_CLIPSIBLINGS.0 != 0 {
        flags.push("WS_CLIPSIBLINGS");
    }
    if style & WS_CLIPCHILDREN.0 != 0 {
        flags.push("WS_CLIPCHILDREN");
    }
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        flags.push("WS_EX_TOOLWINDOW");
    }
    if ex & WS_EX_NOREDIRECTIONBITMAP.0 != 0 {
        flags.push("WS_EX_NOREDIRECTIONBITMAP");
    }
    if ex & WS_EX_LAYERED.0 != 0 {
        flags.push("WS_EX_LAYERED");
    }
    if ex & WS_EX_NOACTIVATE.0 != 0 {
        flags.push("WS_EX_NOACTIVATE");
    }
    flags.join("|")
}

unsafe fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn describe(hwnd: HWND, depth: i32) -> String {
    let cls = unsafe { class_name(hwnd) };
    let title = unsafe { window_text(hwnd) };
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    let mut pid = 0u32;
    let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32)) };
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    let indent = "  ".repeat(depth.max(0) as usize);
    format!(
        "{indent}hwnd={} class={cls:?} pid={pid} visible={visible} style={style:#010x} ex={ex:#010x} rect=({},{},{},{}) title={title:?} flags=[{}]",
        hwnd_str(hwnd),
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        decode_style(style, ex)
    )
}

unsafe fn depth_below(hwnd: HWND, root: HWND) -> i32 {
    let mut depth = 0i32;
    let mut cur = hwnd;
    while depth < 32 {
        let parent = unsafe { GetAncestor(cur, GA_PARENT) };
        if parent.0.is_null() {
            break;
        }
        depth += 1;
        if parent.0 == root.0 {
            return depth;
        }
        cur = parent;
    }
    depth
}

struct TopScan {
    lines: Vec<String>,
}

unsafe extern "system" fn enum_top_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let scan = unsafe { &mut *(lparam.0 as *mut TopScan) };
    if scan.lines.len() >= 120 {
        return BOOL(0); // stop only after enough matching windows
    }
    let cls = unsafe { class_name(hwnd) };
    if cls == CLASS_PROGMAN || cls == CLASS_WORKERW || cls == CLASS_PROBE || cls == CLASS_PROBE_CHILD
    {
        scan.lines.push(format!("  {}", unsafe { describe(hwnd, 0) }));
    }
    BOOL(1)
}

struct DescScan {
    root: HWND,
    lines: Vec<String>,
    count: usize,
}

unsafe extern "system" fn enum_desc_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let scan = unsafe { &mut *(lparam.0 as *mut DescScan) };
    if scan.count >= 64 {
        return BOOL(0);
    }
    scan.count += 1;
    let depth = unsafe { depth_below(hwnd, scan.root) };
    scan.lines.push(format!("  {}", unsafe { describe(hwnd, depth) }));
    BOOL(1)
}

unsafe fn collect_global_matches() -> Vec<String> {
    let mut scan = TopScan { lines: Vec::new() };
    let _ = unsafe {
        EnumWindows(
            Some(enum_top_cb),
            LPARAM((&mut scan as *mut TopScan) as isize),
        )
    };
    scan.lines
}

unsafe fn collect_descendants(root: HWND) -> Vec<String> {
    let mut scan = DescScan {
        root,
        lines: Vec::new(),
        count: 0,
    };
    let _ = unsafe {
        EnumChildWindows(
            Some(root),
            Some(enum_desc_cb),
            LPARAM((&mut scan as *mut DescScan) as isize),
        )
    };
    scan.lines
}

unsafe fn print_window_tree(label: &str, root: HWND) {
    log_line(format!("--- window tree ({label}) ---"));
    let matches = unsafe { collect_global_matches() };
    log_line("  [global, read-only] top-level windows whose class is Progman/WorkerW/WinovaWpeProbe*:");
    if matches.is_empty() {
        log_line("  (none)");
    } else {
        for line in matches {
            log_line(line);
        }
    }
    if !root.0.is_null() {
        log_line(format!(
            "  [probe] descendants of {} (class {}):",
            hwnd_str(root),
            unsafe { class_name(root) }
        ));
        let desc = unsafe { collect_descendants(root) };
        if desc.is_empty() {
            log_line("  (none)");
        } else {
            for line in desc {
                log_line(line);
            }
        }
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    COUNT_TOTAL.fetch_add(1, Ordering::Relaxed);

    match msg {
        WM_WPE_HOST => {
            COUNT_HOST_MSG.fetch_add(1, Ordering::Relaxed);
            log_line(format!(
                "[msg] 0x052C received hwnd={} wParam={:#x} lParam={:#x} -> returning 0",
                hwnd_str(hwnd),
                wparam.0,
                lparam.0
            ));
            return LRESULT(0);
        }
        WM_TIMER => {
            COUNT_TIMER.fetch_add(1, Ordering::Relaxed);
            let secs = EXIT_SECS.load(Ordering::Relaxed);
            if secs > 0 {
                if let Some(start) = START.get() {
                    if start.elapsed().as_secs() >= secs {
                        log_line(format!(
                            "[timer] --seconds {secs} elapsed (elapsed={:?}) -> PostQuitMessage",
                            start.elapsed()
                        ));
                        EXIT_REASON.store(1, Ordering::Relaxed);
                        unsafe { PostQuitMessage(0) };
                        return LRESULT(0);
                    }
                }
            }
        }
        WM_PAINT => {
            COUNT_PAINT.fetch_add(1, Ordering::Relaxed);
        }
        WM_DESTROY => {
            COUNT_DESTROY.fetch_add(1, Ordering::Relaxed);
            if hwnd.0 as isize == MAIN_HWND.load(Ordering::Relaxed) {
                log_line(format!(
                    "[msg] WM_DESTROY on main window {} -> PostQuitMessage",
                    hwnd_str(hwnd)
                ));
                // First cause wins: a timer-triggered quit is not overwritten by cleanup.
                let _ = EXIT_REASON.compare_exchange(
                    0,
                    2,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    let result = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    COUNT_DEFPROC.fetch_add(1, Ordering::Relaxed);
    let logged = COUNT_DEFPROC_LOGGED.fetch_add(1, Ordering::Relaxed);
    // WM_TIMER is excluded from line logging to avoid flooding; it is counted.
    if logged < 64 && msg != WM_TIMER {
        log_line(format!(
            "[defproc] hwnd={} msg={:#06x} wParam={:#x} lParam={:#x} -> ret={:#x}",
            hwnd_str(hwnd),
            msg,
            wparam.0,
            lparam.0,
            result.0
        ));
    } else if logged == 64 && msg != WM_TIMER {
        log_line("[defproc] per-message logging suppressed after 64 lines (counters continue)");
    }
    result
}

unsafe fn register_class(name: &str, hinst: HINSTANCE) -> bool {
    let wide = to_wide(name);
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        lpszClassName: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_CLASS_ALREADY_EXISTS {
            log_line(format!("[class] {name:?} already registered in this process"));
            return false;
        }
        return false;
    }
    log_line(format!(
        "[class] registered {name:?} atom={atom:#06x} hinst=0x{:X}",
        hinst.0 as usize
    ));
    true
}

unsafe fn unregister_class(name: &str, hinst: HINSTANCE) {
    let wide = to_wide(name);
    let _ = unsafe { UnregisterClassW(PCWSTR(wide.as_ptr()), Some(hinst)) };
}

unsafe fn pump_messages() -> i32 {
    let mut msg = MSG::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 == -1 {
            log_line("[loop] GetMessageW failed");
            return 1;
        }
        if r.0 == 0 {
            if EXIT_REASON.load(Ordering::Relaxed) == 0 {
                EXIT_REASON.store(3, Ordering::Relaxed);
            }
            return 0;
        }
        let _ = unsafe { TranslateMessage(&msg) };
        unsafe { DispatchMessageW(&msg) };
    }
}

unsafe fn start_exit_timer(hwnd: HWND, seconds: u64) {
    if seconds == 0 {
        log_line("[timer] no --seconds given; run until closed (Ctrl+C)");
        return;
    }
    let id = unsafe { SetTimer(Some(hwnd), TIMER_EXIT_ID, TIMER_INTERVAL_MS, None) };
    if id == 0 {
        log_line("[timer] SetTimer failed; --seconds will not auto-exit");
    } else {
        log_line(format!(
            "[timer] id={id} interval={TIMER_INTERVAL_MS}ms auto-exit after {seconds}s"
        ));
    }
}

fn print_summary(mode: &str) {
    log_line(format!(
        "[summary:{mode}] messages total={} 0x052C={} DefWindowProcW={} WM_TIMER={} WM_PAINT={} WM_DESTROY={} exit_reason={}",
        COUNT_TOTAL.load(Ordering::Relaxed),
        COUNT_HOST_MSG.load(Ordering::Relaxed),
        COUNT_DEFPROC.load(Ordering::Relaxed),
        COUNT_TIMER.load(Ordering::Relaxed),
        COUNT_PAINT.load(Ordering::Relaxed),
        COUNT_DESTROY.load(Ordering::Relaxed),
        EXIT_REASON.load(Ordering::Relaxed)
    ));
}

fn create_window(
    ex: u32,
    class: &str,
    title: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: Option<HWND>,
    hinst: HINSTANCE,
) -> HWND {
    let class_w = to_wide(class);
    let title_w = to_wide(title);
    match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(ex),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WINDOW_STYLE(style),
            x,
            y,
            w,
            h,
            parent,
            None,
            Some(hinst),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => die(
            1,
            format!("CreateWindowExW({class:?}) failed: {e} (GetLastError={:?})", unsafe {
                GetLastError()
            }),
        ),
    }
}

fn main() {
    let args = parse_args();
    unsafe { run(args) };
}

unsafe fn run(args: Args) {
    let _ = unsafe { SetProcessDPIAware() };
    let _ = START.set(Instant::now());
    EXIT_SECS.store(args.seconds, Ordering::Relaxed);

    let hinst = match unsafe { GetModuleHandleW(None) } {
        Ok(module) => HINSTANCE(module.0),
        Err(e) => die(1, format!("GetModuleHandleW failed: {e}")),
    };

    match args.mode {
        Mode::Selftest => unsafe { run_selftest(&args, hinst) },
        Mode::Host => unsafe { run_host(&args, hinst) },
    }
}

unsafe fn run_selftest(args: &Args, hinst: HINSTANCE) {
    log_line("=== wpe-host selftest (unique classes only; Explorer/WPE untouched) ===");
    log_line(format!(
        "config: visible={} seconds={} (host mode is NOT running)",
        args.visible, args.seconds
    ));

    // Baseline: show whether a real Progman currently exists. Read-only.
    match unsafe { FindWindowW(PCWSTR(to_wide(CLASS_PROGMAN).as_ptr()), PCWSTR::null()) } {
        Ok(existing) => log_line(format!(
            "[baseline] existing Progman found: {} (left untouched)",
            unsafe { describe(existing, 0) }
        )),
        Err(_) => log_line("[baseline] no existing Progman window"),
    }

    if unsafe { register_class(CLASS_PROBE, hinst) } == false {
        die(1, "failed to register WinovaWpeProbe class");
    }
    if unsafe { register_class(CLASS_PROBE_CHILD, hinst) } == false {
        die(1, "failed to register WinovaWpeProbeChild class");
    }

    let mut style = WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    if args.visible {
        style = style | WS_VISIBLE;
    }
    let top = create_window(
        0,
        CLASS_PROBE,
        "Winova WPE Probe",
        style.0,
        40,
        40,
        800,
        600,
        None,
        hinst,
    );
    MAIN_HWND.store(top.0 as isize, Ordering::Relaxed);

    let mut child_style = WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    if args.visible {
        child_style = child_style | WS_VISIBLE;
    }
    let child = create_window(
        0,
        CLASS_PROBE_CHILD,
        "Winova WPE Probe Child",
        child_style.0,
        20,
        20,
        400,
        300,
        Some(top),
        hinst,
    );

    log_line(format!(
        "[create] parent {} class={:?} style={:#010x} ex={:#010x}",
        hwnd_str(top),
        CLASS_PROBE,
        unsafe { GetWindowLongPtrW(top, GWL_STYLE) } as u32,
        unsafe { GetWindowLongPtrW(top, GWL_EXSTYLE) } as u32
    ));
    log_line(format!(
        "[create] child  {} class={:?} parent={} style={:#010x} ex={:#010x}",
        hwnd_str(child),
        CLASS_PROBE_CHILD,
        hwnd_str(unsafe { GetAncestor(child, GA_PARENT) }),
        unsafe { GetWindowLongPtrW(child, GWL_STYLE) } as u32,
        unsafe { GetWindowLongPtrW(child, GWL_EXSTYLE) } as u32
    ));

    if !args.visible {
        let _ = unsafe { ShowWindow(top, SW_HIDE) };
    } else {
        let _ = unsafe { ShowWindow(top, SW_SHOW) };
    }

    // Uniqueness check: FindWindowW must resolve to our own top-level window.
    let probe_wide = to_wide(CLASS_PROBE);
    let find_match = match unsafe { FindWindowW(PCWSTR(probe_wide.as_ptr()), PCWSTR::null()) } {
        Ok(found) if found.0 == top.0 => {
            log_line(format!(
                "[unique] FindWindowW(\"{CLASS_PROBE}\") -> {} MATCHES our parent",
                hwnd_str(found)
            ));
            true
        }
        Ok(found) => {
            log_line(format!(
                "[unique] FindWindowW(\"{CLASS_PROBE}\") -> {} DOES NOT match our parent {}",
                hwnd_str(found),
                hwnd_str(top)
            ));
            false
        }
        Err(e) => {
            log_line(format!(
                "[unique] FindWindowW(\"{CLASS_PROBE}\") failed: {e} (unexpected)"
            ));
            false
        }
    };

    unsafe { print_window_tree("selftest", top) };

    // Self-post only: proves the wndproc/handler path for 0x052C without any
    // interaction with Explorer, WPE, or other processes.
    match unsafe { PostMessageW(Some(top), WM_WPE_HOST, WPARAM(0xC0DE), LPARAM(0x1234)) } {
        Ok(()) => log_line(format!(
            "[post] self-posted 0x052C to {} (wParam=0xC0DE lParam=0x1234)",
            hwnd_str(top)
        )),
        Err(e) => log_line(format!("[post] PostMessageW(0x052C) failed: {e}")),
    }

    unsafe { start_exit_timer(top, args.seconds) };

    let loop_result = unsafe { pump_messages() };
    if loop_result != 0 {
        print_summary("selftest");
        die(3, "message loop failed");
    }

    unsafe {
        let _ = DestroyWindow(child);
        let _ = DestroyWindow(top);
    }
    unsafe { unregister_class(CLASS_PROBE_CHILD, hinst) };
    unsafe { unregister_class(CLASS_PROBE, hinst) };

    print_summary("selftest");
    let host_msg_count = COUNT_HOST_MSG.load(Ordering::Relaxed);
    let pass = find_match && host_msg_count >= 1;
    if pass {
        log_line(format!(
            "[result] SELFTEST PASS: parent={} child={} unique_class_match=true 0x052C_received={} exit_reason={}",
            hwnd_str(top),
            hwnd_str(child),
            host_msg_count,
            EXIT_REASON.load(Ordering::Relaxed)
        ));
        std::process::exit(0);
    } else {
        log_line(format!(
            "[result] SELFTEST FAIL: unique_class_match={find_match} 0x052C_received={host_msg_count}"
        ));
        std::process::exit(3);
    }
}

unsafe fn run_host(args: &Args, hinst: HINSTANCE) {
    log_line("=== wpe-host --host (Progman/WorkerW probe) ===");
    log_line(format!(
        "config: visible={} seconds={} force={} ex_progman={:#010x} ex_worker={:#010x}",
        args.visible, args.seconds, args.force, args.ex_progman, args.ex_worker
    ));
    log_line("WARNING: this mode creates real Progman/WorkerW class windows.");
    log_line("WARNING: success here does NOT prove WPE renders on this host.");

    let progman_wide = to_wide(CLASS_PROGMAN);
    match unsafe { FindWindowW(PCWSTR(progman_wide.as_ptr()), PCWSTR::null()) } {
        Ok(existing) => {
            log_line(format!(
                "[guard] existing Progman found: {}",
                unsafe { describe(existing, 0) }
            ));
            if !args.force {
                log_line("[guard] REFUSING to create a second Progman. Pass --force only for an approved Phase 1 run.");
                std::process::exit(2);
            }
            log_line("[guard] --force given: creating a second Progman anyway");
        }
        Err(_) => log_line("[guard] no existing Progman; proceeding"),
    }

    if unsafe { register_class(CLASS_PROGMAN, hinst) } == false {
        die(1, "failed to register Progman class");
    }
    if unsafe { register_class(CLASS_WORKERW, hinst) } == false {
        die(1, "failed to register WorkerW class");
    }

    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    log_line(format!("[screen] metrics {screen_w}x{screen_h}"));

    let mut progman_style = WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    if args.visible {
        progman_style = progman_style | WS_VISIBLE;
    }
    let progman = create_window(
        args.ex_progman,
        CLASS_PROGMAN,
        "Program Manager",
        progman_style.0,
        0,
        0,
        screen_w,
        screen_h,
        None,
        hinst,
    );
    MAIN_HWND.store(progman.0 as isize, Ordering::Relaxed);

    let mut worker_style = WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    if args.visible {
        worker_style = worker_style | WS_VISIBLE;
    }
    let worker = create_window(
        args.ex_worker,
        CLASS_WORKERW,
        "",
        worker_style.0,
        0,
        0,
        screen_w,
        screen_h,
        Some(progman),
        hinst,
    );

    log_line(format!(
        "[create] Progman {} style={:#010x} ex={:#010x}",
        hwnd_str(progman),
        unsafe { GetWindowLongPtrW(progman, GWL_STYLE) } as u32,
        unsafe { GetWindowLongPtrW(progman, GWL_EXSTYLE) } as u32
    ));
    log_line(format!(
        "[create] WorkerW {} parent={} style={:#010x} ex={:#010x}",
        hwnd_str(worker),
        hwnd_str(unsafe { GetAncestor(worker, GA_PARENT) }),
        unsafe { GetWindowLongPtrW(worker, GWL_STYLE) } as u32,
        unsafe { GetWindowLongPtrW(worker, GWL_EXSTYLE) } as u32
    ));

    // Read back the exact discovery path WPE uses on Win11.
    match unsafe { FindWindowW(PCWSTR(progman_wide.as_ptr()), PCWSTR::null()) } {
        Ok(found) if found.0 == progman.0 => log_line(format!(
            "[discovery] FindWindowW(\"Progman\") -> {} (our Progman)",
            hwnd_str(found)
        )),
        Ok(found) => log_line(format!(
            "[discovery] FindWindowW(\"Progman\") -> {} (NOT ours {}) — first hit is another process",
            hwnd_str(found),
            hwnd_str(progman)
        )),
        Err(e) => log_line(format!("[discovery] FindWindowW(\"Progman\") failed: {e}")),
    }
    let worker_wide = to_wide(CLASS_WORKERW);
    match unsafe {
        windows::Win32::UI::WindowsAndMessaging::FindWindowExW(
            Some(progman),
            None,
            PCWSTR(worker_wide.as_ptr()),
            PCWSTR::null(),
        )
    } {
        Ok(found) if found.0 == worker.0 => log_line(format!(
            "[discovery] FindWindowExW(progman, NULL, \"WorkerW\", NULL) -> {} (our WorkerW)",
            hwnd_str(found)
        )),
        Ok(found) => log_line(format!(
            "[discovery] FindWindowExW -> {} (NOT our WorkerW {})",
            hwnd_str(found),
            hwnd_str(worker)
        )),
        Err(e) => log_line(format!("[discovery] FindWindowExW(\"WorkerW\") failed: {e}")),
    }

    if !args.visible {
        log_line("[note] windows are hidden; WPE will very likely NOT attach until --visible is used");
    }

    unsafe { print_window_tree("host", progman) };
    unsafe { start_exit_timer(progman, args.seconds) };

    let loop_result = unsafe { pump_messages() };
    if loop_result != 0 {
        print_summary("host");
        die(3, "message loop failed");
    }

    unsafe {
        let _ = DestroyWindow(worker);
        let _ = DestroyWindow(progman);
    }
    unsafe { unregister_class(CLASS_WORKERW, hinst) };
    unsafe { unregister_class(CLASS_PROGMAN, hinst) };

    print_summary("host");
    log_line("[result] host probe exited cleanly; WPE compatibility is NOT verified by this run");
    std::process::exit(0);
}
