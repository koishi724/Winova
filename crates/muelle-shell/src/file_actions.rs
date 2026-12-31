//! What a file menu does: the shell-handled actions behind each row.
//!
//! Everything here is a thin wrapper on documented Windows APIs — properties,
//! "open with", print, terminal, send-to, compress — so the file manager and
//! the desktop run the *same* code for the same row instead of each growing
//! its own copy. Third-party verbs are read from `IContextMenu` once and kept
//! as plain data (label + verb), which is what lets them be fetched on a
//! worker thread without dragging a COM object across apartments.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, anyhow};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile,
            },
            Registry::{
                HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
                RegGetValueW,
            },
        },
        UI::{
            Shell::{
                IShellLinkW, OPENASINFO, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, SHObjectProperties,
                SHOpenWithDialog, SHOP_FILEPATH, SHELLEXECUTEINFOW, ShellExecuteExW, ShellLink,
            },
            WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL},
        },
    },
    core::{HSTRING, Interface, PCWSTR},
};

use crate::icons::IconImage;

/// One third-party shell verb, as a menu row would show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    /// The row label, from the extension itself.
    pub label: String,
    /// The verb to hand back to `ShellExecuteEx`.
    pub verb: String,
    /// The program that installed the verb, as its icon.
    ///
    /// Extensions rarely draw a menu icon of their own; Explorer shows the
    /// program's instead. These rows are long and read alike ("convert to
    /// PDF", "open with X", "upload to Y"), so the picture is what tells them
    /// apart — loaded here, on the worker, because the menu must never ask the
    /// shell for a picture while the user waits for it to open.
    pub icon: Option<Arc<IconImage>>,
}

/// Verbs Windows itself puts in every file menu. Everything else came from a
/// shell extension, and that is what the "extensions" group is for.
const STOCK_VERBS: &[&str] = &[
    "open",
    "openas",
    "opennew",
    "openwith",
    "print",
    "printto",
    "edit",
    "find",
    "runas",
    "cut",
    "copy",
    "paste",
    "paste_link",
    "link",
    "delete",
    "rename",
    "properties",
    "pintohome",
    "pintostartscreen",
    "pin",
    "unpin",
    "Windows.Share",
    "Windows.ModernShare",
    "Windows.Delete",
    "Windows.Rename",
    "Windows.Copy",
    "Windows.Cut",
    "Windows.Paste",
    "Windows.Undo",
    "Windows.Properties",
    "Windows.OpenWith",
    "Windows.SendTo",
    "Windows.Edit",
    "Windows.Print",
];

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Runs one shell verb on one path through `ShellExecuteEx`.
fn execute(verb: &str, path: &Path, params: Option<&str>) -> Result<()> {
    let file = HSTRING::from(path.as_os_str());
    let verb = HSTRING::from(verb);
    let parameters = params.map(HSTRING::from);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: windows::Win32::UI::Shell::SEE_MASK_INVOKEIDLIST,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: parameters
            .as_ref()
            .map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // The program this starts is a new process, and Windows only lets one take
    // the foreground if the caller hands the right over. Without it the picker
    // a file with no association raises was composed under this window: the
    // process ran, the dock grew an icon, and no dialog was ever on screen.
    // SAFETY: no pointers, no handles; failure only means Windows keeps its
    // default, which is what the call was trying to avoid.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    // SAFETY: every pointer in `info` comes from an HSTRING that outlives the
    // call, and the structure carries its own size.
    unsafe { ShellExecuteExW(&raw mut info) }
        .map_err(|error| anyhow!("no se pudo ejecutar «{verb}»: {error}"))
}

/// Whether a file type has a print verb.
///
/// Explorer decides this from the registry, but the answer only changes when a
/// program is installed, and reading the registry while a menu is being built
/// would put a shell wait in front of every right-click. These are the types
/// that register one out of the box.
#[must_use]
pub fn printable(path: &Path) -> bool {
    const PRINTABLE: &[&str] = &[
        "txt", "pdf", "png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp", "doc", "docx",
        "xls", "xlsx", "ppt", "pptx", "rtf", "html", "htm", "csv", "md",
    ];
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| PRINTABLE.iter().any(|known| known.eq_ignore_ascii_case(ext)))
}

/// The file's properties sheet, the same one Explorer opens.
pub fn properties(hwnd: HWND, path: &Path) -> Result<()> {    let name = wide(path);
    // SAFETY: `name` is a null-terminated wide string that outlives the call.
    let opened = unsafe {
        SHObjectProperties(
            Some(hwnd),
            SHOP_FILEPATH,
            PCWSTR(name.as_ptr()),
            PCWSTR::null(),
        )
    };
    if opened.as_bool() {
        Ok(())
    } else {
        Err(anyhow!("la hoja de propiedades no se abrió"))
    }
}

/// The "open with" picker.
///
/// `SHOpenWithDialog` is the documented way and what Explorer itself calls.
/// Measured on this machine, the picker host (`OpenWith.exe`) starts, parks its
/// dummy window at -32000 and never shows the chooser — from *any* caller: the
/// same happens when PowerShell opens the same file with `Invoke-Item`, and the
/// classic `OpenAs_RunDLL` entry point ends in the very same host. So the host
/// is what is broken there, not this call, and the code stays on the API that
/// will work again once the host does.
pub fn open_with(hwnd: HWND, path: &Path) -> Result<()> {
    let name = wide(path);
    let info = OPENASINFO {
        pcszFile: PCWSTR(name.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
    };
    // The picker runs in its own process; it can only raise itself if the
    // foreground is handed over first.
    // SAFETY: no pointers or handles; failure only keeps Windows' default.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    // SAFETY: the structure and the string it points at outlive the call.
    unsafe { SHOpenWithDialog(Some(hwnd), &raw const info) }
        .map_err(|error| anyhow!("no se pudo abrir «abrir con»: {error}"))
}

/// Sends the file to the default printer.
pub fn print(_hwnd: HWND, path: &Path) -> Result<()> {
    execute("print", path, None)
}

/// Runs `path` with the shell's `runas` verb: the same UAC prompt Explorer
/// shows for "Run as administrator".
///
/// `SEE_MASK_FLAG_NO_UI` is deliberately absent — a request that suppresses its
/// own prompt can only fail, and the failure looks like a menu row that does
/// nothing.
pub fn run_as_admin(path: &Path) -> Result<()> {
    let file = HSTRING::from(path.as_os_str());
    let verb = HSTRING::from("runas");
    // A program that reads anything beside itself needs its own folder as the
    // working directory, or it inherits the file manager's and dies looking for
    // its data. Only a plain `.exe` gets this; a shortcut carries its own.
    let folder = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        .then(|| HSTRING::from(path.parent().unwrap_or(Path::new(".")).as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The caller's thread may move on before activation finishes.
        fMask: windows::Win32::UI::Shell::SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: folder
            .as_ref()
            .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every pointer in `info` comes from an HSTRING that outlives the
    // call, and the structure carries its own size.
    unsafe { ShellExecuteExW(&raw mut info) }
        .map_err(|error| anyhow!("no se pudo ejecutar como administrador: {error}"))
}

/// A terminal in `dir`: Windows Terminal when it is installed, PowerShell when
/// it is not.
pub fn open_terminal(dir: &Path) -> Result<()> {
    let raw = dir.display().to_string();
    // Trailing backslash before a closing quote escapes the quote in Windows
    // command-line parsing (e.g. `C:\` -> `C:\\`).
    let wt_dir = if raw.ends_with('\\') {
        format!("{raw}\\")
    } else {
        raw.clone()
    };
    if execute("open", Path::new("wt.exe"), Some(&format!("-d \"{wt_dir}\""))).is_ok() {
        return Ok(());
    }
    let ps_escaped = raw.replace('\'', "''");
    let script = format!("Set-Location -LiteralPath '{ps_escaped}'");
    execute(
        "open",
        Path::new("powershell.exe"),
        Some(&format!("-NoExit -Command {script}")),
    )
}

/// One entry of the user's SendTo folder.
#[derive(Clone, Debug)]
pub struct SendToTarget {
    pub label: String,
    pub path: PathBuf,
}

/// The user's SendTo targets, the list the classic menu's submenu shows.
#[must_use]
pub fn send_to_targets() -> Vec<SendToTarget> {
    let Some(folder) = std::env::var_os("APPDATA").map(|base| {
        PathBuf::from(base)
            .join("Microsoft")
            .join("Windows")
            .join("SendTo")
    }) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut targets: Vec<SendToTarget> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        })
        .map(|entry| SendToTarget {
            label: entry
                .path()
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: entry.path(),
        })
        .filter(|target| !target.label.is_empty())
        .collect();
    targets.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
    targets
}

/// Hands `files` to one SendTo target.
pub fn send_to(target: &Path, files: &[PathBuf]) -> Result<()> {
    let list = files
        .iter()
        .map(|file| format!("\"{}\"", file.display()))
        .collect::<Vec<_>>()
        .join(" ");
    execute("open", target, Some(&list))
}

/// Archives `files` with the first archiver found: 7-Zip, then WinRAR.
pub fn compress(files: &[PathBuf]) -> Result<()> {
    let Some(first) = files.first() else {
        return Err(anyhow!("nada que comprimir"));
    };
    let folder = first.parent().unwrap_or(Path::new("."));
    let stem = first
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archivo".into());
    let archive = folder.join(format!("{stem}.7z"));
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let candidates: Vec<(PathBuf, Vec<String>)> = vec![
        (
            program_files
                .as_ref()
                .map_or_else(|| PathBuf::from(r"C:\Program Files\7-Zip\7z.exe"), |base| {
                    base.join("7-Zip").join("7z.exe")
                }),
            {
                let mut args = vec!["a".to_string(), archive.display().to_string()];
                args.extend(files.iter().map(|file| file.display().to_string()));
                args
            },
        ),
        (
            program_files
                .as_ref()
                .map_or_else(|| PathBuf::from(r"C:\Program Files\WinRAR\WinRAR.exe"), |base| {
                    base.join("WinRAR").join("WinRAR.exe")
                }),
            {
                let mut args = vec!["a".to_string(), archive.display().to_string()];
                args.extend(files.iter().map(|file| file.display().to_string()));
                args
            },
        ),
    ];
    for (program, args) in candidates {
        if !program.exists() {
            continue;
        }
        let quoted = args
            .iter()
            .map(|arg| format!("\"{arg}\""))
            .collect::<Vec<_>>()
            .join(" ");
        return execute("open", &program, Some(&quoted));
    }
    Err(anyhow!(
        "no hay 7-Zip ni WinRAR instalados: no hay con qué comprimir"
    ))
}

/// The third-party verbs on one file, ready to be turned into menu rows.
///
/// This is the slow call (the shell initialises every handler: 60–900 ms), so
/// callers run it on a worker thread and cache the result by path.
pub fn extensions(path: &Path) -> Result<Vec<Extension>> {
    let _com = win_context_menu::init_com()?;
    let items = win_context_menu::ShellItems::from_paths(&[path])?;
    let live = win_context_menu::LiveMenu::open(items, false)?;
    let mut out = Vec::new();
    for item in live.items() {
        if item.is_separator || item.submenu.is_some() {
            continue;
        }
        let Some(verb) = item.command_string.as_deref() else {
            continue;
        };
        if verb.is_empty() || STOCK_VERBS.iter().any(|stock| stock.eq_ignore_ascii_case(verb)) {
            continue;
        }
        let label = item.label_raw.trim().to_string();
        if label.is_empty() {
            continue;
        }
        out.push(Extension {
            label: strip_accelerator(&label),
            verb: verb.to_string(),
            icon: None,
        });
    }
    out.truncate(EXTENSION_LIMIT);
    // The icons come from the programs that installed the verbs, so they are
    // read here with COM still up. Doing this when the menu opens would put a
    // shell round-trip per row in front of the user.
    for extension in &mut out {
        extension.icon = verb_source(path, &extension.verb)
            .and_then(|program| crate::icons::load_icon(&program.to_string_lossy(), EXTENSION_ICON_PX).ok())
            .map(Arc::new);
    }
    Ok(out)
}

/// How many third-party verbs a file menu shows. Beyond this the group stops
/// being a group and becomes a list to search.
const EXTENSION_LIMIT: usize = 8;

/// How big a row's icon is read, in physical pixels: the row is 16 logical
/// pixels tall, and this covers a 200% display without a second read.
const EXTENSION_ICON_PX: u32 = 32;

/// The program that registered `verb` for this file, if the registry names
/// one.
///
/// Explorer puts a program's icon on these rows for the same reason: the
/// labels run long and read alike, and the picture is what separates them.
/// A verb may name a program directly (`Icon`), or only spell out a command
/// line, in which case its first token is the program.
fn verb_source(path: &Path, verb: &str) -> Option<PathBuf> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let dot_ext = format!(".{ext}");
    let candidates = [
        format!("SystemFileAssociations\\{dot_ext}\\shell\\{verb}"),
        format!("*\\shell\\{verb}"),
        format!("{dot_ext}\\shell\\{verb}"),
    ];
    // The user's own classes win over the machine's, the order Windows uses.
    for root in [HKEY_CURRENT_USER, HKEY_CLASSES_ROOT] {
        for key in &candidates {
            let full = if root == HKEY_CURRENT_USER {
                format!("Software\\Classes\\{key}")
            } else {
                key.clone()
            };
            let program = registry_string(root, &full, Some("Icon"))
                .and_then(|value| executable_in(&value))
                .or_else(|| registry_string(root, &full, None).and_then(|cmd| executable_in(&cmd)));
            if let Some(program) = program.filter(|p| p.is_file()) {
                return Some(program);
            }
        }
    }
    None
}

/// One string value from the registry. `None` for the key's default value.
fn registry_string(root: HKEY, key: &str, name: Option<&str>) -> Option<String> {
    let key = HSTRING::from(key);
    let name = name.map(HSTRING::from);
    let name_ptr = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    // The documented two-call shape: ask for the size, then read into it.
    let mut size = 0u32;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY: Both pointers are null, which asks only for the required size.
    let asked = unsafe { RegGetValueW(root, &key, name_ptr, flags, None, None, Some(&mut size)) };
    if asked.0 != 0 || size < 2 {
        return None;
    }
    let mut buffer = vec![0u16; size as usize / 2 + 1];
    let mut written = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` is sized from the previous call and stays alive here.
    let read = unsafe {
        RegGetValueW(
            root,
            &key,
            name_ptr,
            flags,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut written),
        )
    };
    if read.0 != 0 {
        return None;
    }
    let length = (written as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..length]);
    Some(text.trim_end_matches('\0').to_string()).filter(|text| !text.is_empty())
}

/// The program at the front of an `Icon` value or a command line.
///
/// `"C:\app\editor.exe",-2` and `"C:\app\editor.exe" "%1"` both start with a
/// quoted path; the unquoted form ends at the comma that introduces the icon
/// index, or at the first space.
fn executable_in(value: &str) -> Option<PathBuf> {
    let text = value.trim();
    let path = if let Some(rest) = text.strip_prefix('"') {
        rest.split('"').next()?
    } else if let Some(comma) = text.find(',') {
        text[..comma].trim()
    } else {
        text.split(' ').next()?
    };
    let path = PathBuf::from(path);
    path.extension()?.to_str()?;
    Some(path)
}

/// Runs one extension verb on one file.
pub fn invoke_extension(path: &Path, verb: &str) -> Result<()> {
    execute(verb, path, None)
}

/// Drops the `&` that marks a keyboard accelerator in a shell label.
fn strip_accelerator(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '&' && !matches!(chars.peek(), Some('&')) {
            continue;
        }
        out.push(character);
    }
    out
}

/// How long a worker may spend on the shell before the caller stops waiting.
pub const EXTENSIONS_BUDGET: Duration = Duration::from_millis(900);

/// Creates an empty `.txt` in `dir`, named the way Explorer names one.
pub fn new_text_file(dir: &Path) -> Result<PathBuf> {
    let existing: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let mut index = 1usize;
    loop {
        let name = if index == 1 {
            "新建文本文档.txt".to_string()
        } else {
            format!("新建文本文档 ({index}).txt")
        };
        if !existing.iter().any(|taken| taken.eq_ignore_ascii_case(&name)) {
            let path = dir.join(name);
            std::fs::write(&path, b"")?;
            return Ok(path);
        }
        index += 1;
    }
}

/// Puts `paths` on the clipboard as a file list, the way Explorer does.
///
/// A copy of files has to leave the process: the whole point of Ctrl+C is that
/// the next paste can happen in another window, another program, or after this
/// one is gone. Keeping the selection in a field is what made "paste into the
/// other window" answer "the clipboard is empty".
///
/// `cut` is written as the shell's own "Preferred DropEffect", so Explorer,
/// the desktop and our own paste all read back the same intent. Returns whether
/// the clipboard took the data; a failure leaves the old contents alone.
pub fn clipboard_put_files(paths: &[PathBuf], cut: bool) -> bool {
    crate::clipboard::with_clip_lock(|| clipboard_put_files_locked(paths, cut))
}

fn clipboard_put_files_locked(paths: &[PathBuf], cut: bool) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::{
        Foundation::HANDLE,
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE},
        },
        UI::Shell::DROPFILES,
    };

    if paths.is_empty() {
        return false;
    }
    // DROPFILES, then the paths as UTF-16 with a double NUL, all in one block:
    // that layout is what every `DragQueryFile` caller expects.
    let mut names: Vec<u16> = Vec::new();
    for path in paths {
        names.extend(path.as_os_str().encode_wide());
        names.push(0);
    }
    names.push(0);
    let header = std::mem::size_of::<DROPFILES>();
    let bytes = header + names.len() * 2;
    // SAFETY: a fresh global block is filled and handed to the clipboard, which
    // takes ownership on success; every failure path frees it.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes).ok();
        let Some(block) = block else {
            return false;
        };
        let locked = GlobalLock(block);
        if locked.is_null() {
            let _ = windows::Win32::Foundation::GlobalFree(Some(block));
            return false;
        }
        let drop = locked.cast::<DROPFILES>();
        (*drop).pFiles = header as u32;
        (*drop).fWide = true.into();
        std::ptr::copy_nonoverlapping(
            names.as_ptr().cast::<u8>(),
            locked.cast::<u8>().add(header),
            names.len() * 2,
        );
        let _ = GlobalUnlock(block);

        // The clipboard is a shared, single-owner resource: another program can
        // hold it for a few milliseconds, so opening is retried briefly instead
        // of reporting a copy that never happened.
        let mut opened = false;
        for _ in 0..8 {
            if windows::Win32::System::DataExchange::OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !opened {
            let _ = windows::Win32::Foundation::GlobalFree(Some(block));
            return false;
        }
        let ok = EmptyClipboard().is_ok()
            && SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(block.0))).is_ok();
        if ok {
            // "Preferred DropEffect": MOVE makes Explorer delete the source
            // after the drop, and tells our own paste that this was a cut.
            let name = windows::core::w!("Preferred DropEffect");
            let format = RegisterClipboardFormatW(name);
            if format != 0 {
                let effect = if cut {
                    DROPEFFECT_MOVE.0
                } else {
                    DROPEFFECT_COPY.0
                };
                if let Ok(marker) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) {
                    let cell = GlobalLock(marker);
                    if !cell.is_null() {
                        *cell.cast::<u32>() = effect;
                        let _ = GlobalUnlock(marker);
                        if SetClipboardData(format, Some(HANDLE(marker.0))).is_err() {
                            let _ = windows::Win32::Foundation::GlobalFree(Some(marker));
                        }
                    } else {
                        let _ = windows::Win32::Foundation::GlobalFree(Some(marker));
                    }
                }
            }
        } else {
            let _ = windows::Win32::Foundation::GlobalFree(Some(block));
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Whether the clipboard holds a file list right now.
///
/// Cheap enough for a menu that is about to open, and the only honest answer to
/// "should 粘贴 be enabled": the files could have been copied by any program.
#[must_use]
pub fn has_clipboard_files() -> bool {
    // SAFETY: a read-only query.
    unsafe {
        windows::Win32::System::DataExchange::IsClipboardFormatAvailable(
            windows::Win32::System::Ole::CF_HDROP.0 as u32,
        )
        .is_ok()
    }
}

/// The text on the clipboard, if it holds any. `None` when it holds files,
/// an image the shell has no use for, or nothing at all.
///
/// The clipboard is opened for the shortest time that works: another program
/// asking at the same moment gets `OpenClipboard` refused, and a retry loop
/// here would just hold it longer. A few attempts with no wait between them
/// ride out the transient case, which is one window closing its own read.
#[must_use]
pub fn clipboard_text() -> Option<String> {
    crate::clipboard::with_clip_lock(clipboard_text_locked)
}

fn clipboard_text_locked() -> Option<String> {
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{
                CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
    };
    // SAFETY: serialized via `CLIP_LOCK`; the clipboard is opened and closed
    // around the read, and reading is bounded by `GlobalSize`.
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
            return None;
        }
        let mut text = None;
        for _ in 0..4 {
            if OpenClipboard(None).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                    let memory = HGLOBAL(handle.0);
                    let max_units = (GlobalSize(memory) / size_of::<u16>()).min(1 << 20);
                    let pointer = GlobalLock(memory);
                    if !pointer.is_null() && max_units > 0 {
                        let units = std::slice::from_raw_parts(pointer.cast::<u16>(), max_units);
                        let length = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                        text = Some(String::from_utf16_lossy(&units[..length]));
                        let _ = GlobalUnlock(memory);
                    } else if !pointer.is_null() {
                        let _ = GlobalUnlock(memory);
                    }
                }
                let _ = CloseClipboard();
                break;
            }
        }
        text
    }
}

/// Puts `text` on the clipboard as Unicode text, replacing what was there.
///
/// The memory is handed to the clipboard, which owns it from then on: freeing
/// it here would leave the clipboard pointing at nothing.
#[must_use]
pub fn clipboard_put_text(text: &str) -> bool {
    crate::clipboard::with_clip_lock(|| clipboard_put_text_locked(text))
}

fn clipboard_put_text_locked(text: &str) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
    };
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let bytes = units.len() * size_of::<u16>();
    // SAFETY: the block is allocated, filled and then owned by the clipboard.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let pointer = GlobalLock(memory);
        if pointer.is_null() {
            let _ = GlobalFree(Some(memory));
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), pointer.cast::<u16>(), units.len());
        let _ = GlobalUnlock(memory);
        let mut put = false;
        if EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_ok() {
            put = true;
        } else {
            let _ = GlobalFree(Some(memory));
        }
        let _ = CloseClipboard();
        put
    }
}

/// Reads both the clipboard's file list (`CF_HDROP`) and whether it was a cut
/// (`Preferred DropEffect` containing `DROPEFFECT_MOVE`) in a single clipboard
/// lock and open, avoiding TOCTOU drift between two separate reads.
#[must_use]
pub fn clipboard_files_with_effect() -> (Vec<PathBuf>, bool) {
    crate::clipboard::with_clip_lock(clipboard_files_with_effect_locked)
}

fn clipboard_files_with_effect_locked() -> (Vec<PathBuf>, bool) {
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{
                CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_MOVE},
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };
    let mut files = Vec::new();
    let mut cut = false;
    // SAFETY: serialized via `CLIP_LOCK`; clipboard is opened once, read while
    // open with bounds checks, and closed before returning.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            return (files, false);
        }
        let mut opened = false;
        for _ in 0..4 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !opened {
            return (files, false);
        }
        if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
            let drop = HDROP(handle.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            for index in 0..count {
                let length = DragQueryFileW(drop, index, None) as usize;
                let mut buffer = vec![0u16; length + 1];
                if DragQueryFileW(drop, index, Some(&mut buffer)) > 0 {
                    let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
                    files.push(PathBuf::from(String::from_utf16_lossy(&buffer[..end])));
                }
            }
        }
        if !files.is_empty() {
            let read_effect = |label| -> u32 {
                let name = RegisterClipboardFormatW(label);
                if name == 0 {
                    return 0;
                }
                let Ok(handle) = GetClipboardData(name) else {
                    return 0;
                };
                let mem = HGLOBAL(handle.0);
                if GlobalSize(mem) < size_of::<u32>() {
                    return 0;
                }
                let cell = GlobalLock(mem);
                if cell.is_null() {
                    return 0;
                }
                let val = *cell.cast::<u32>();
                let _ = GlobalUnlock(mem);
                val
            };
            let preferred = read_effect(windows::core::w!("Preferred DropEffect"));
            let performed = read_effect(windows::core::w!("Performed DropEffect"));
            let logical = read_effect(windows::core::w!("Logical Performed DropEffect"));
            let already_moved = (performed | logical) & DROPEFFECT_MOVE.0 != 0;
            cut = (preferred & DROPEFFECT_MOVE.0 != 0) && !already_moved;
        }
        let _ = CloseClipboard();
    }
    (files, cut)
}

/// Clears the clipboard **only** if it currently holds cut files
/// (`CF_HDROP` with `Preferred DropEffect` containing `DROPEFFECT_MOVE`).
/// Never touches copied files, text, or images.
#[must_use]
pub fn clipboard_clear_if_cut() -> bool {
    crate::clipboard::with_clip_lock(clipboard_clear_if_cut_locked)
}

fn clipboard_clear_if_cut_locked() -> bool {
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_HDROP, DROPEFFECT_MOVE},
        },
    };
    // SAFETY: serialized via `CLIP_LOCK`; clipboard is opened once, inspected
    // with bounds checks, emptied only if marked cut, and always closed.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            return false;
        }
        let mut opened = false;
        for _ in 0..4 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !opened {
            return false;
        }
        let mut is_cut = false;
        let name = RegisterClipboardFormatW(windows::core::w!("Preferred DropEffect"));
        if name != 0
            && let Ok(handle) = GetClipboardData(name)
        {
            let mem = HGLOBAL(handle.0);
            if GlobalSize(mem) >= size_of::<u32>() {
                let cell = GlobalLock(mem);
                if !cell.is_null() {
                    is_cut = *cell.cast::<u32>() & DROPEFFECT_MOVE.0 != 0;
                    let _ = GlobalUnlock(mem);
                }
            }
        }
        let cleared = if is_cut {
            EmptyClipboard().is_ok()
        } else {
            false
        };
        let _ = CloseClipboard();
        cleared
    }
}

/// Whether the files on the clipboard were put there by a "cut".
///
/// The shell writes this as `Preferred DropEffect`; a copy from Explorer, from
/// another program, or from our own Ctrl+C all leave a well-defined answer
/// here — MOVE means "this was a cut".
#[must_use]
pub fn clipboard_files_are_cut() -> bool {
    clipboard_files_with_effect().1
}

/// The files on the clipboard, if it holds any. Empty when it holds text or
/// nothing at all.
#[must_use]
pub fn clipboard_files() -> Vec<PathBuf> {
    clipboard_files_with_effect().0
}

/// Shows the file in Explorer, selected.
pub fn reveal(path: &Path) -> Result<()> {
    let folder = path.parent().unwrap_or(path);
    execute(
        "open",
        Path::new("explorer.exe"),
        Some(&format!("/select,\"{}\"", path.display())),
    )
    .or_else(|_| execute("open", folder, None))
}

/// Opens one page of the Settings app: `display`, `personalization`, …
pub fn open_settings(page: &str) -> Result<()> {
    execute("open", Path::new(&format!("ms-settings:{page}")), None)
}

/// Creates a Windows `.lnk` shortcut pointing to `target` inside `dest_dir`,
/// picking a collision-free name (`<stem> - 快捷方式.lnk`, `(2)`, `(3)`, ...).
pub fn create_shortcut(target: &Path, dest_dir: &Path) -> Result<PathBuf> {
    let is_link = target
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
    let stem = if target.is_dir() || is_link {
        target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "快捷方式".into())
    } else {
        target
            .file_stem()
            .or_else(|| target.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "快捷方式".into())
    };
    // For a `.lnk` target `file_stem()` already strips `.lnk`, so use that
    // rather than the full `file_name()` (`foo.lnk`).
    let stem = if is_link && !target.is_dir() {
        target
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or(stem)
    } else {
        stem
    };

    let mut out_path = dest_dir.join(format!("{stem} - 快捷方式.lnk"));
    if out_path.exists() {
        for n in 2..=9999 {
            let candidate = dest_dir.join(format!("{stem} - 快捷方式 ({n}).lnk"));
            if !candidate.exists() {
                out_path = candidate;
                break;
            }
        }
    }

    // SAFETY: COM apartment init on this thread; balanced by CoUninitialize
    // below only when this call performed the initialization (S_OK/S_FALSE).
    let com_inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = (|| -> Result<PathBuf> {
        // SAFETY: ShellLink CLSID in-process COM server.
        let link: IShellLinkW =
            unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }?;
        let path_h = HSTRING::from(target.as_os_str());
        unsafe { link.SetPath(&path_h) }?;
        let work_dir = if target.is_dir() {
            Some(target)
        } else {
            target.parent()
        };
        if let Some(dir) = work_dir {
            unsafe { link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())) }?;
        }
        let persist: IPersistFile = link.cast()?;
        unsafe { persist.Save(&HSTRING::from(out_path.as_os_str()), true) }?;
        Ok(out_path.clone())
    })();
    if com_inited {
        unsafe { CoUninitialize() };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::create_shortcut;

    #[test]
    fn creates_shortcuts_with_collision_names_and_clean_lnk_stem() {
        let dir = std::env::temp_dir().join(format!(
            "winova-lnk-test-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("demo.exe");
        std::fs::write(&exe, b"MZ").unwrap();

        let first = create_shortcut(&exe, &dir).unwrap();
        assert_eq!(
            first.file_name().unwrap().to_string_lossy(),
            "demo - 快捷方式.lnk"
        );
        assert!(first.exists());
        assert!(std::fs::metadata(&first).unwrap().len() > 0);

        let second = create_shortcut(&exe, &dir).unwrap();
        assert_eq!(
            second.file_name().unwrap().to_string_lossy(),
            "demo - 快捷方式 (2).lnk"
        );
        assert!(second.exists());
        assert_ne!(first, second);

        // Re-shortcutting a `.lnk` must never produce `foo.lnk - 快捷方式.lnk`.
        let third = create_shortcut(&first, &dir).unwrap();
        let third_name = third.file_name().unwrap().to_string_lossy();
        assert_eq!(third_name, "demo - 快捷方式 - 快捷方式.lnk");
        assert!(!third_name.contains(".lnk - 快捷方式"));
        let text_target = dir.join("notes.txt");
        std::fs::write(&text_target, b"hi").unwrap();
        let from_txt = create_shortcut(&text_target, &dir).unwrap();
        assert_eq!(
            from_txt.file_name().unwrap().to_string_lossy(),
            "notes - 快捷方式.lnk"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

