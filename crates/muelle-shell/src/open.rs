//! Opens a path with the handler registered for it, without asking Explorer.
//!
//! `ShellExecuteW` is four things in one coat: a registry lookup for the
//! extension, a call into the shell's verb dispatch, the launch itself, and a
//! fallback dialog when nothing is registered. Winova is meant to be the shell,
//! so the middle step is precisely what disappears from the machine: what is
//! left is a registry read plus `CreateProcessW` — or, for a packaged handler,
//! one call to the AppX activation manager. Neither path talks to Explorer, so
//! neither path breaks the day Explorer stops running.
//!
//! The resolution follows the order Windows documents:
//!
//! 1. `FileExts\.ext\UserChoice` in the per-user hive (what "set default" writes),
//! 2. the default value of `HKCR\.ext` (the user-then-machine merged view),
//! 3. `SystemFileAssociations\.ext` for types that only add a command.
//!
//! The command line is taken from `shell\open\command`, expanded
//! (`REG_EXPAND_SZ`), and the file is spliced in wherever `%1` (or `%L`, `%v`,
//! `%*`) sits, bare when the placeholder is already quoted. A `ProgId` whose
//! command only carries `DelegateExecute` is a package: it is started through
//! `IApplicationActivationManager` with the file as its argument, which is what
//! the delegate would have done.
//!
//! COM must already be initialized on the calling thread.

use std::path::Path;

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_INVALIDARG, ERROR_ELEVATION_REQUIRED, ERROR_SUCCESS},
        System::{
            Com::{
                CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, IBindCtx, IErrorLog,
                StructuredStorage::{IPropertyBag, IPropertyBag_Impl},
            },
            Registry::{
                HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD,
                REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
                RegQueryInfoKeyW, RegQueryValueExW,
            },
            Threading::{
                CreateProcessW, GetProcessId, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
                STARTF_USESHOWWINDOW, STARTUPINFOW,
            },
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                ACTIVATEOPTIONS, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR, ASSOCSTR_COMMAND,
                ASSOCSTR_PROGID, ApplicationActivationManager, AssocQueryStringW,
                IApplicationActivationManager, IExecuteCommand, IInitializeCommand,
                IObjectWithSelection, IShellItem, IShellItemArray, SEE_MASK_FLAG_NO_UI,
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHCreateItemFromParsingName,
                SHCreateShellItemArrayFromShellItem, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL},
        },
    },
    core::{BSTR, GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, Ref, implement, w},
};

/// Opens `path` with whatever is registered for it and returns the started
/// process id.
pub fn open(path: &Path) -> Result<u32> {
    // A link object is not a file type at all: `.lnk`, `.url` and
    // `.appref-ms` have no `open` verb anywhere in the registry (`lnkfile`
    // carries `IsShortcut` and nothing else), so resolving them as an
    // association walks straight past `*` and lands on `Unknown`, whose
    // command is `OpenWith.exe "%1"` — the "how do you want to open this file"
    // dialog. What such a file *is* lives inside it, and only the shell's link
    // reader knows how to get it out.
    if is_link(path) {
        return follow_link(path);
    }
    // A packaged handler cannot be activated until the immersive shell runtime
    // is up, and the shipped shell is the only thing that normally starts it.
    crate::shellapp::ready_without_explorer();
    // Hand foreground rights to the target app (important when launched from
    // non-activating surfaces like the Dock, Desktop, or Search Panel).
    // SAFETY: No pointers or handles; failure simply keeps Windows' default.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    if let Some(target) = resolve(path) {
        match target {
            Target::Command(command) => {
                if !is_open_with_command(&command) {
                    if let Ok(pid) = run(&command, path) {
                        return Ok(pid);
                    }
                }
            }
            Target::Delegate { prog_id, class } => {
                if let Ok(pid) = delegate(&prog_id, class, path) {
                    return Ok(pid);
                }
            }
            Target::Packaged(aumid) => {
                if let Ok(pid) = activate(&aumid, path) {
                    return Ok(pid);
                }
            }
        }
    }
    // Fallback across every other registered non-OpenWith command for this
    // extension (e.g. a packaged DelegateExecute that refused activation, or
    // a stale first ProgId whose exe vanished). Never launches OpenWith.exe.
    if !extension.is_empty() {
        for command in fallback_commands(&extension) {
            if let Ok(pid) = run(&command, path) {
                return Ok(pid);
            }
        }
    }
    bail!(
        "ningún programa está asociado a \"{}\"",
        path.display()
    )
}

fn is_explorer_command(command: &str) -> bool {
    let (program, _) = split(command);
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
}

fn fallback_commands(extension: &str) -> Vec<String> {
    // Container types claimed by Winova Fileman (e.g. `.zip` -> `CompressedFolder`)
    // must never fall back to `Explorer.exe /idlist,...`.
    if user_choice_prog_id(extension)
        .as_deref()
        .is_some_and(is_own_prog_id)
        || assoc_query(ASSOCSTR_PROGID, extension)
            .as_deref()
            .is_some_and(is_own_prog_id)
    {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |cmd: String| {
        let trimmed = cmd.trim();
        if !trimmed.is_empty()
            && !is_open_with_command(trimmed)
            && !is_explorer_command(trimmed)
            && !out.iter().any(|c| c.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    };
    if let Some(command) = assoc_query(ASSOCSTR_COMMAND, extension) {
        push(command);
    }
    for progid in open_with_progids(extension) {
        if !is_own_prog_id(&progid)
            && let Some(command) =
                read_string(HKEY_CLASSES_ROOT, &format!("{progid}\\shell\\open\\command"), "")
        {
            push(command);
        }
    }
    for app in open_with_mru_apps(extension) {
        if let Some(command) = read_string(
            HKEY_CLASSES_ROOT,
            &format!("Applications\\{app}\\shell\\open\\command"),
            "",
        ) {
            push(command);
        }
    }
    if let Some(command) = read_string(
        HKEY_CLASSES_ROOT,
        &format!("SystemFileAssociations\\{extension}\\shell\\open\\command"),
        "",
    ) {
        push(command);
    }
    out
}

/// Extensions whose payload is a link, not content: the shell stores the real
/// target, its arguments, its working directory and its elevation request
/// inside the file, and several of them can name a package instead of a path.
const LINK_EXTENSIONS: [&str; 3] = ["lnk", "url", "appref-ms"];

/// Whether `path` is one of those objects.
fn is_link(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| {
            LINK_EXTENSIONS
                .iter()
                .any(|link| extension.eq_ignore_ascii_case(link))
        })
}

/// Follows a shortcut with `ShellExecuteEx`, which reads it in this process.
///
/// This is the one place where the association lookup is not the right tool,
/// and it is not a step back towards Explorer: `ShellExecuteEx` parses the
/// link, resolves its relative target, expands its environment strings, honours
/// `RunAs` through a normal UAC consent, and — for a shortcut that names a
/// package — activates that package. Explorer is not involved in any of it.
///
/// `SEE_MASK_FLAG_NO_UI` matters as much as the verb: without it a link that
/// cannot be followed raises the shell's own error box, and the window that
/// puts it up is the one that is supposed to have no owner.
fn follow_link(path: &Path) -> Result<u32> {
    let file = HSTRING::from(path.as_os_str());
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // `NOASYNC`: this thread may exit right after, and the activation has
        // to finish before it does. `NOCLOSEPROCESS`: the id is the answer.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the string outlives the call and the out-parameters are locals.
    unsafe { ShellExecuteExW(&mut request) }
        .with_context(|| format!("el acceso directo \"{}\" no pudo seguirse", path.display()))?;
    // SAFETY: the handle was opened by the call above and is closed here. A
    // handler that activates a package in another container returns none.
    unsafe {
        if request.hProcess.is_invalid() {
            return Ok(0);
        }
        let pid = GetProcessId(request.hProcess);
        let _ = CloseHandle(request.hProcess);
        Ok(pid)
    }
}

/// What the registry says should happen with the file.
enum Target {
    /// A command line, exactly as stored in `shell\open\command`.
    Command(String),
    /// A `DelegateExecute` handler: a COM object that performs the verb, which
    /// is how every packaged association (Photos, Music, Settings) is wired.
    Delegate {
        /// The `ProgId` whose verb key holds the handler's properties.
        prog_id: String,
        /// The class id that implements `IExecuteCommand`.
        class: GUID,
    },
    /// A package, identified by its application user model id.
    Packaged(String),
}

/// The registered handler for `path`, or nothing when the type has none.
///
/// Never falls back to `Unknown`/`OpenWith.exe`: on a shell without Explorer,
/// that host parks without a window and leaves a ghost icon in the Dock.
fn resolve(path: &Path) -> Option<Target> {
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    if !extension.is_empty() {
        // 1. Explicit user choice (Win11 24H2 `UserChoiceLatest` or legacy `UserChoice`).
        if let Some(id) = user_choice_prog_id(&extension) {
            if is_own_prog_id(&id) {
                return None;
            }
            if let Some(target) = command_of(&id) {
                return Some(target);
            }
        }
        // 2. Windows' own in-process association resolver (Shlwapi.dll): honours
        // OpenWithProgids / capabilities that HKCR\.ext's stale ProgId misses.
        if let Some(id) = assoc_query(ASSOCSTR_PROGID, &extension)
            && !id.eq_ignore_ascii_case("Unknown")
        {
            if is_own_prog_id(&id) {
                return None;
            }
            if let Some(target) = command_of(&id) {
                return Some(target);
            }
        }
        // 3. Shell-resolved open command line, refusing OpenWith.
        if let Some(command) = assoc_query(ASSOCSTR_COMMAND, &extension)
            && !is_open_with_command(&command)
        {
            return Some(Target::Command(command));
        }
        // 4. Registry fallback chain.
        if let Some(id) = prog_id(&extension)
            && !is_own_prog_id(&id)
            && let Some(target) = command_of(&id)
            && !is_open_with_target(&target)
        {
            return Some(target);
        }
        for progid in open_with_progids(&extension) {
            if !is_own_prog_id(&progid)
                && let Some(target) = command_of(&progid)
                && !is_open_with_target(&target)
            {
                return Some(target);
            }
        }
        for app in open_with_mru_apps(&extension) {
            if let Some(command) = read_string(
                HKEY_CLASSES_ROOT,
                &format!("Applications\\{app}\\shell\\open\\command"),
                "",
            )
            .filter(|command| !command.trim().is_empty() && !is_open_with_command(command))
            {
                return Some(Target::Command(command));
            }
        }
        // Types that only carry a command, like `.zip` with its built-in
        // compressed-folder verb, live under `SystemFileAssociations`.
        if let Some(command) = read_string(
            HKEY_CLASSES_ROOT,
            &format!("SystemFileAssociations\\{extension}\\shell\\open\\command"),
            "",
        )
        .filter(|command| !command.trim().is_empty() && !is_open_with_command(command))
        {
            return Some(Target::Command(command));
        }
    }

    // A file without an extension (README, LICENSE) is covered by the `*`
    // class. `Unknown` is deliberately never consulted.
    if let Some(target) = command_of("*")
        && !is_open_with_target(&target)
    {
        return Some(target);
    }
    None
}

fn is_open_with_target(target: &Target) -> bool {
    match target {
        Target::Command(command) => is_open_with_command(command),
        _ => false,
    }
}

fn user_choice_prog_id(extension: &str) -> Option<String> {
    let base =
        format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{extension}");
    for (sub, value) in [
        ("UserChoiceLatest", "ProgId"),
        ("UserChoiceLatest\\ProgId", ""),
        ("UserChoice", "ProgId"),
    ] {
        let key = format!("{base}\\{sub}");
        if let Some(id) =
            read_string(HKEY_CURRENT_USER, &key, value).filter(|id| !id.trim().is_empty())
        {
            return Some(id);
        }
    }
    None
}

fn assoc_query(kind: ASSOCSTR, extension: &str) -> Option<String> {
    let assoc = wide(extension);
    let verb = wide("open");
    let mut len = 0u32;
    // SAFETY: first call queries required length in UTF-16 code units.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            kind,
            PCWSTR(assoc.as_ptr()),
            PCWSTR(verb.as_ptr()),
            None,
            &mut len,
        )
    };
    if hr.is_err() || len <= 1 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` is sized to `len` code units reported above.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            kind,
            PCWSTR(assoc.as_ptr()),
            PCWSTR(verb.as_ptr()),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if hr.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn is_open_with_command(command: &str) -> bool {
    command.to_ascii_lowercase().contains("openwith.exe")
}

fn open_with_progids(extension: &str) -> Vec<String> {
    let key = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{extension}\\OpenWithProgids"
    );
    value_names(HKEY_CURRENT_USER, &key)
        .into_iter()
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
        .collect()
}

fn open_with_mru_apps(extension: &str) -> Vec<String> {
    let key = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{extension}\\OpenWithList"
    );
    let mru = read_string(HKEY_CURRENT_USER, &key, "MRUList").unwrap_or_default();
    let mut apps = Vec::new();
    for letter in mru.chars() {
        let slot = letter.to_string();
        if let Some(app) = read_string(HKEY_CURRENT_USER, &key, &slot)
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty())
        {
            apps.push(app);
        }
    }
    // Append any remaining values not referenced by MRUList, in listed order.
    for name in value_names(HKEY_CURRENT_USER, &key) {
        if name != "MRUList" && !mru.contains(&name) {
            if let Some(app) = read_string(HKEY_CURRENT_USER, &key, &name)
                .map(|app| app.trim().to_string())
                .filter(|app| !app.is_empty())
            {
                apps.push(app);
            }
        }
    }
    apps
}

fn value_names(root: HKEY, key: &str) -> Vec<String> {
    let key_wide = wide(key);
    let mut handle = HKEY::default();
    // SAFETY: read-only key handle, closed before returning.
    if unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(key_wide.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    } != ERROR_SUCCESS
    {
        return Vec::new();
    }
    let mut max_len = 0u32;
    let _ = unsafe {
        RegQueryInfoKeyW(
            handle,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&mut max_len),
            None,
            None,
            None,
        )
    };
    let mut names = Vec::new();
    for index in 0..1024u32 {
        let mut buffer = vec![0u16; max_len as usize + 2];
        let mut len = buffer.len() as u32;
        let status = unsafe {
            RegEnumValueW(
                handle,
                index,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..len as usize]));
    }
    unsafe {
        let _ = RegCloseKey(handle);
    }
    names
}

/// Types whose registered "open" verb is Windows' own compressed-folder
/// handler, which is a zip reader written into this shell's own file manager
/// rather than an application.
///
/// `.zip` has no `Command` line at all on a stock machine: the whole verb is a
/// `DelegateExecute` to `{11dbb47c-a525-400b-9e80-a54615a090c0}`, whose payload
/// is `Explorer.exe /idlist,%I,%L` — Explorer told to open the archive as a
/// folder. Handing it to Explorer is the one thing this shell exists not to do,
/// and on a machine where explorer is hooked or gone, double-clicking a zip
/// opened nothing at all. The archive is a folder with extra steps, and the
/// file manager is the program that draws folders.
const CONTAINER_PROG_IDS: [&str; 1] = ["CompressedFolder"];

/// Whether [`resolve`] should skip this `ProgId` and let the file manager have
/// the file instead.
fn is_own_prog_id(id: &str) -> bool {
    CONTAINER_PROG_IDS
        .iter()
        .any(|container| id.eq_ignore_ascii_case(container))
}

/// The `ProgId` the extension resolves to, per-user choice first.
fn prog_id(extension: &str) -> Option<String> {
    if let Some(id) = user_choice_prog_id(extension) {
        return Some(id);
    }
    let choice = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{extension}\\UserChoice"
    );
    if let Some(id) = read_string(HKEY_CURRENT_USER, &choice, "ProgId").filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    read_string(HKEY_CLASSES_ROOT, extension, "").filter(|id| !id.is_empty())
}

/// The open handler of one `ProgId`: a delegated COM handler, a command line,
/// or a package.
fn command_of(id: &str) -> Option<Target> {
    let command_key = format!("{id}\\shell\\open\\command");
    // `DelegateExecute` outranks the stored command line, the same order the
    // shell uses: a handler that registers one wants to be called, not run.
    if let Some(class) = read_string(HKEY_CLASSES_ROOT, &command_key, "DelegateExecute")
        .and_then(|text| parse_class(&text))
    {
        return Some(Target::Delegate {
            prog_id: id.to_string(),
            class,
        });
    }
    if let Some(command) = read_string(HKEY_CLASSES_ROOT, &command_key, "")
        .filter(|command| !command.trim().is_empty() && !is_open_with_command(command))
    {
        return Some(Target::Command(command));
    }
    // A packaged handler with no delegate: the `Application` key names the
    // package to activate instead.
    let aumid = read_string(
        HKEY_CLASSES_ROOT,
        &format!("{id}\\Application"),
        "AppUserModelID",
    )?;
    (!aumid.is_empty()).then_some(Target::Packaged(aumid))
}

/// The class id written as `{BFEC0C93-0B7D-4F2C-B09C-AFFFC4BDAE78}`.
fn parse_class(text: &str) -> Option<GUID> {
    let digits: String = text
        .trim()
        .chars()
        .filter(|character| *character != '{' && *character != '}' && *character != '-')
        .collect();
    (digits.len() == 32)
        .then(|| u128::from_str_radix(&digits, 16).ok())
        .flatten()
        .map(GUID::from_u128)
}

/// Runs a `DelegateExecute` handler the way the shell does: hands it the verb's
/// registered properties, the selection and the parameters, then lets it start
/// whatever it wants.
///
/// This is the only path that works for a packaged association. The activation
/// manager refuses those files with `E_APPLICATION_NOT_REGISTERED`
/// (`0x80270254`) whatever verb it is given, because the contract the handler
/// declares is not one it accepts. Measured 2026-11-30 with Explorer stopped:
/// `ActivateForFile` fails in 30 ms, this opens the picture in 0.9 s.
fn delegate(prog_id: &str, class: GUID, path: &Path) -> Result<u32> {
    let target = HSTRING::from(path.as_os_str());
    let quoted = HSTRING::from(format!("\"{}\"", path.display()));
    let directory = path
        .parent()
        .map(|parent| HSTRING::from(parent.as_os_str()));
    let verb = HSTRING::from("open");
    let properties: IPropertyBag = VerbProperties {
        key: format!("{prog_id}\\shell\\open"),
    }
    .into();
    // SAFETY: COM is initialized by the caller. Every interface lives to the
    // end of the block, and each string outlives the call that reads it.
    unsafe {
        let command: IExecuteCommand = CoCreateInstance(&class, None, CLSCTX_ALL)
            .context("el controlador del tipo no pudo cargarse")?;
        // The handler reads its own configuration from here: the package it
        // belongs to, the contract, the activation options. A handler that does
        // not implement the call is fine — it has no properties to read.
        if let Ok(initialize) = command.cast::<IInitializeCommand>() {
            let _ = initialize.Initialize(&verb, &properties);
        }
        let item: IShellItem = SHCreateItemFromParsingName(&target, None::<&IBindCtx>)
            .context("el controlador no pudo leer el archivo")?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)
            .context("el controlador no pudo leer el archivo")?;
        if let Ok(selection) = command.cast::<IObjectWithSelection>() {
            let _ = selection.SetSelection(&items);
        }
        let _ = command.SetParameters(&quoted);
        if let Some(directory) = &directory {
            let _ = command.SetDirectory(directory);
        }
        let _ = command.SetShowWindow(SW_SHOWNORMAL.0);
        command.Execute().context("el controlador del tipo falló")?;
    }
    // The handler owns the launch: it starts the app in its own container, so
    // there is no process id here to report.
    Ok(0)
}

/// The values registered under a verb key, read by name.
///
/// This is the property bag Explorer passes to `DelegateExecute`: a packaged
/// handler is registered once and shared by every file type that uses it, so
/// everything that tells it *which* association it is serving comes from here.
#[implement(IPropertyBag)]
struct VerbProperties {
    key: String,
}

impl IPropertyBag_Impl for VerbProperties_Impl {
    fn Read(
        &self,
        pszpropname: &PCWSTR,
        pvar: *mut VARIANT,
        _errorlog: Ref<'_, IErrorLog>,
    ) -> windows::core::Result<()> {
        let Ok(name) = (unsafe { pszpropname.to_string() }) else {
            return Err(E_INVALIDARG.into());
        };
        let Some(value) = read_value(HKEY_CLASSES_ROOT, &self.key, &name) else {
            return Err(E_INVALIDARG.into());
        };
        // SAFETY: the out-parameter belongs to the caller, which releases the
        // variant itself; a value copied in is what it expects.
        unsafe { *pvar = value };
        Ok(())
    }

    fn Write(&self, _pszpropname: &PCWSTR, _pvar: *const VARIANT) -> windows::core::Result<()> {
        Err(E_INVALIDARG.into())
    }
}

/// Splits a stored command into its program and the rest, then splices the file
/// in and starts it.
fn run(command: &str, path: &Path) -> Result<u32> {
    let file = path.to_string_lossy();
    // The file goes in before the split: associations like `.exe`'s
    // `"%1" %*` name the program itself with a placeholder.
    let line = with_file(&expand_environment(command), &file);
    let (program, arguments) = split(&line);
    if program.is_empty() {
        bail!("la asociación tiene una línea de comandos vacía");
    }
    // Hard stop: `OpenWith.exe` on this shell starts without a visible window
    // and only leaves a ghost icon in the Dock. Never execute it from any path.
    let is_open_with_exe = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("openwith.exe"));
    if is_open_with_exe {
        bail!("asociación inválida: OpenWith.exe está bloqueado");
    }
    let line = if arguments.is_empty() {
        format!("\"{program}\"")
    } else {
        format!("\"{program}\" {arguments}")
    };

    let program_wide = wide(program);
    let mut line_wide = wide(&line);
    let folder = path.parent();
    let directory = folder.map(|parent| wide(&parent.to_string_lossy()));
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESHOWWINDOW,
        wShowWindow: SW_SHOWNORMAL.0 as u16,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: both strings are NUL-terminated and outlive the call; the
    // command line is mutable because `CreateProcessW` may write to it, and
    // every out-parameter points at a local.
    let started = unsafe {
        CreateProcessW(
            PCWSTR(program_wide.as_ptr()),
            Some(PWSTR(line_wide.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            directory
                .as_ref()
                .map_or(PCWSTR::null(), |directory| PCWSTR(directory.as_ptr())),
            &startup,
            &mut info,
        )
    };
    if let Err(error) = &started {
        // 740 is not a failure to report: it is the one case `CreateProcessW`
        // cannot express, because raising the consent prompt needs a service it
        // does not talk to. Handing the launch to the shell is what turns "the
        // click did nothing" into the UAC question the program asked for.
        if error.code() == HRESULT::from_win32(ERROR_ELEVATION_REQUIRED.0) {
            return elevate(program, arguments, folder);
        }
        return Err(started.unwrap_err())
            .with_context(|| format!("no se pudo iniciar \"{program}\""));
    }
    // SAFETY: `CreateProcessW` succeeded, so both handles are this process's
    // to close; the id was already copied out.
    unsafe {
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
    }
    Ok(info.dwProcessId)
}

/// Starts an elevation-requiring program through the shell, which is the only
/// party allowed to raise the consent prompt.
///
/// An image whose manifest asks for administrator comes back from
/// `CreateProcessW` as `ERROR_ELEVATION_REQUIRED` and nothing appears — the
/// shape every installer, device tool and Task Manager took when opened from
/// this shell. `ShellExecuteExW` with `runas` is the verb Explorer uses: it
/// hands the launch to `AppInfo`, which asks the user and starts the program in
/// the elevated context. `SEE_MASK_FLAG_NO_UI` is deliberately **not** set here,
/// because a request that suppresses its own prompt can only fail.
fn elevate(program: &str, arguments: &str, directory: Option<&Path>) -> Result<u32> {
    let file = HSTRING::from(program);
    let parameters = HSTRING::from(arguments);
    let folder = directory.map(|directory| HSTRING::from(directory.as_os_str()));
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // `NOASYNC`: the caller's thread may end right after this returns.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if parameters.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(parameters.as_ptr())
        },
        lpDirectory: folder
            .as_ref()
            .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call, which reads them synchronously,
    // and the out-parameters are locals of the request.
    unsafe { ShellExecuteExW(&mut request) }.with_context(|| {
        format!("\"{program}\" necesita permisos de administrador y no se concedieron")
    })?;
    // SAFETY: the handle belongs to this process; a handler that activates a
    // package in another container returns none.
    unsafe {
        if request.hProcess.is_invalid() {
            return Ok(0);
        }
        let pid = GetProcessId(request.hProcess);
        let _ = CloseHandle(request.hProcess);
        Ok(pid)
    }
}

/// Starts a package with the file as its argument — the job the shell's
/// `DelegateExecute` would have handed to the activation manager.
fn activate(aumid: &str, path: &Path) -> Result<u32> {
    let aumid = HSTRING::from(aumid);
    let parsing = HSTRING::from(path.as_os_str());
    // SAFETY: COM is initialized by the caller; every interface is released
    // with its own local, and the strings outlive their calls.
    unsafe {
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER)
                .context("no se pudo abrir el gestor de activación de paquetes")?;
        let item: IShellItem = SHCreateItemFromParsingName(&parsing, None::<&IBindCtx>)
            .context("el paquete no pudo leer el archivo")?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)
            .context("el paquete no pudo leer el archivo")?;
        manager
            .ActivateForFile(&aumid, &items, windows::core::w!("open"))
            .context("el paquete no aceptó el archivo")
    }
}

/// Starts a package by its application user model id, with `arguments` as the
/// launch arguments.
///
/// This is the activation that keeps working when Explorer is not running: it
/// starts the app itself and hands it a string, instead of asking the shell to
/// broker a file into the app's container — which needs the shell.
pub fn activate_app(aumid: &str, arguments: &str) -> Result<u32> {
    crate::shellapp::ready_without_explorer();
    let aumid = HSTRING::from(aumid);
    let arguments = HSTRING::from(arguments);
    // SAFETY: COM is initialized by the caller; the strings outlive the call.
    unsafe {
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER)
                .context("no se pudo abrir el gestor de activación de paquetes")?;
        manager
            .ActivateApplication(&aumid, &arguments, ACTIVATEOPTIONS(0))
            .context("el paquete no arrancó")
    }
}

/// Program on the left, arguments on the right.
fn split(command: &str) -> (&str, &str) {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => (&rest[..end], rest[end + 1..].trim_start()),
            None => (rest, ""),
        };
    }
    match command.find(char::is_whitespace) {
        Some(end) => (&command[..end], command[end..].trim_start()),
        None => (command, ""),
    }
}

/// Replaces the file placeholder; appends the file when the command has none.
fn with_file(template: &str, file: &str) -> String {
    let characters: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len() + file.len() + 2);
    let mut used = false;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '%' && index + 1 < characters.len() {
            let marker = characters[index + 1];
            // `%2`…`%9` and `%*` are the arguments that followed the file on
            // the original command line, and opening a file passes none. They
            // must expand to nothing — reading `%*` as another copy of the file
            // is what turned every `.exe`'s `"%1" %*` into a program started
            // with its own path as `argv[1]`.
            if matches!(marker, '2'..='9' | '*') {
                index += 2;
                continue;
            }
            if matches!(marker, '1' | 'l' | 'L' | 'v' | 'V') {
                // `"%1"` keeps its quotes and gets the bare path, `%1` gets a
                // quoted one: the same rule the shell applies.
                let quoted = out.ends_with('"') && characters.get(index + 2) == Some(&'"');
                if quoted {
                    out.push_str(file);
                } else {
                    out.push('"');
                    out.push_str(file);
                    out.push('"');
                }
                used = true;
                index += 2;
                continue;
            }
        }
        out.push(character);
        index += 1;
    }
    if !used {
        if !out.trim().is_empty() {
            out.push(' ');
        }
        out.push('"');
        out.push_str(file);
        out.push('"');
    }
    // Dropping `%*` can leave the space that separated it.
    out.trim_end().to_owned()
}

/// Expands `%VAR%`, leaving the `%1`-style placeholders alone.
fn expand_environment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        let first = tail.chars().next();
        let placeholder = first.is_some_and(|character| {
            character.is_ascii_digit() || matches!(character, 'l' | 'L' | 'v' | 'V' | '*')
        });
        if placeholder {
            out.push('%');
            rest = tail;
            continue;
        }
        let Some(end) = tail.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &tail[..end];
        match std::env::var(name) {
            Ok(value) if !name.is_empty() => out.push_str(&value),
            _ => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The default value of `key`, or `name` under it, in the requested hive.
fn read_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (bytes, kind) = read_raw(root, key, name)?;
    matches!(kind, REG_SZ | REG_EXPAND_SZ).then(|| decode(&bytes))
}

/// A value as the variant type its registration implies.
fn read_value(root: HKEY, key: &str, name: &str) -> Option<VARIANT> {
    let (bytes, kind) = read_raw(root, key, name)?;
    match kind {
        REG_DWORD if bytes.len() >= 4 => Some(VARIANT::from(i32::from_le_bytes(
            bytes[..4].try_into().ok()?,
        ))),
        REG_SZ | REG_EXPAND_SZ => Some(VARIANT::from(BSTR::from(decode(&bytes)))),
        _ => None,
    }
}

/// The bytes of one value and the type the key declares for it.
fn read_raw(root: HKEY, key: &str, name: &str) -> Option<(Vec<u8>, REG_VALUE_TYPE)> {
    let key_wide = wide(key);
    let mut handle = HKEY::default();
    // SAFETY: the key is NUL-terminated and outlives the call; `handle` is a
    // valid out-parameter released below.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(key_wide.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let name_wide = wide(name);
    let value_name = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(name_wide.as_ptr())
    };
    let mut size = 0u32;
    let mut kind = REG_VALUE_TYPE::default();
    // SAFETY: a null buffer with a live size is the documented size query.
    let status = unsafe {
        RegQueryValueExW(
            handle,
            value_name,
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size == 0 {
        // SAFETY: the handle came from `RegOpenKeyExW` above and is done.
        let _ = unsafe { RegCloseKey(handle) };
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    // SAFETY: `bytes` holds exactly the reported size.
    let status = unsafe {
        RegQueryValueExW(
            handle,
            value_name,
            None,
            Some(&mut kind),
            Some(bytes.as_mut_ptr()),
            Some(&mut size),
        )
    };
    // SAFETY: as above; the handle is not used again.
    let _ = unsafe { RegCloseKey(handle) };
    if status != ERROR_SUCCESS {
        return None;
    }
    bytes.truncate(size as usize);
    Some((bytes, kind))
}

/// A `REG_SZ` payload as text.
fn decode(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// A NUL-terminated UTF-16 copy of `text`.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::{Target, expand_environment, resolve, split, with_file};
    use std::path::Path;

    #[test]
    fn psd_resolves_to_photoshop_not_open_with() {
        match resolve(Path::new("C:\\demo\\sample.psd")) {
            Some(Target::Command(cmd)) => {
                assert!(
                    cmd.to_ascii_lowercase().contains("photoshop.exe"),
                    "unexpected .psd command: {cmd}"
                );
                assert!(!cmd.to_ascii_lowercase().contains("openwith.exe"));
            }
            _ => panic!(".psd should resolve to a Photoshop command"),
        }
    }

    #[test]
    fn png_resolves_to_packaged_delegate() {
        assert!(
            matches!(
                resolve(Path::new("C:\\demo\\sample.png")),
                Some(Target::Delegate { .. })
            ),
            ".png should resolve to the Photos DelegateExecute handler"
        );
    }

    #[test]
    fn zip_never_launches_explorer() {
        if let Some(Target::Command(cmd)) = resolve(Path::new("C:\\demo\\sample.zip")) {
            assert!(!cmd.to_ascii_lowercase().contains("explorer.exe"));
        }
    }

    #[test]
    fn zip_fallback_commands_never_include_explorer() {
        for cmd in super::fallback_commands(".zip") {
            assert!(
                !cmd.to_ascii_lowercase().contains("explorer.exe"),
                ".zip fallback command must never invoke explorer.exe: {cmd}"
            );
        }
    }

    #[test]
    fn unknown_extension_never_returns_open_with() {
        match resolve(Path::new("C:\\demo\\sample.totally_unknown_ext_999")) {
            None => {}
            Some(Target::Command(cmd)) => assert!(
                !cmd.to_ascii_lowercase().contains("openwith.exe"),
                "unknown extension must not fall back to OpenWith.exe: {cmd}"
            ),
            Some(_) => panic!("unknown extension must not return a handler"),
        }
    }

    #[test]
    fn open_with_is_hard_blocked_in_run_and_common_extensions_never_resolve_to_it() {
        let tmp = std::env::temp_dir().join("winova-openwith-block-test.txt");
        assert!(super::run("C:\\Windows\\System32\\OpenWith.exe \"%1\"", &tmp).is_err());
        assert!(super::run("OpenWith.exe %1", &tmp).is_err());
        for ext in [
            "psd", "txt", "jpg", "jpeg", "png", "gif", "webp", "bmp", "pdf", "docx", "xlsx", "pptx",
            "mp3", "mp4", "mkv", "avi", "json", "csv", "md", "ai", "sketch", "fig", "zip", "rar",
            "7z", "exe", "msi",
        ] {
            let sample = format!("C:\\demo\\file.{ext}");
            if let Some(Target::Command(cmd)) = resolve(Path::new(&sample)) {
                assert!(
                    !cmd.to_ascii_lowercase().contains("openwith.exe"),
                    "extension .{ext} resolved to OpenWith: {cmd}"
                );
            }
        }
    }

    #[test]
    fn program_and_arguments_split_at_the_first_boundary() {
        assert_eq!(
            split("\"C:\\Program Files\\wmplayer.exe\" /Open \"%L\""),
            ("C:\\Program Files\\wmplayer.exe", "/Open \"%L\"")
        );
        assert_eq!(split("notepad.exe %1"), ("notepad.exe", "%1"));
        assert_eq!(split("\"C:\\tool.exe\""), ("C:\\tool.exe", ""));
    }

    #[test]
    fn the_placeholder_takes_the_file_and_keeps_its_own_quotes() {
        assert_eq!(
            with_file("/Open \"%L\"", "C:\\a b\\v.mp4"),
            "/Open \"C:\\a b\\v.mp4\""
        );
        assert_eq!(
            with_file("/Open %L", "C:\\a b\\v.mp4"),
            "/Open \"C:\\a b\\v.mp4\""
        );
        // No placeholder at all: the file goes on the end, quoted.
        assert_eq!(
            with_file("/prefetch:6", "C:\\v.mp4"),
            "/prefetch:6 \"C:\\v.mp4\""
        );
        assert_eq!(with_file("", "C:\\v.mp4"), "\"C:\\v.mp4\"");
        // `.exe` names the program with a placeholder and repeats it as `%*`;
        // that `%*` is the argument list, which opening a file leaves empty.
        assert_eq!(
            with_file("\"%1\" %*", "C:\\Windows\\notepad.exe"),
            "\"C:\\Windows\\notepad.exe\""
        );
        assert_eq!(
            with_file("\"%1\" %2", "C:\\Windows\\notepad.exe"),
            "\"C:\\Windows\\notepad.exe\""
        );
    }

    #[test]
    fn environment_expansion_leaves_placeholders_alone() {
        // SAFETY: the variable is set and read on this thread only.
        unsafe { std::env::set_var("WINOVA_OPEN_TEST", "C:\\tools") };
        assert_eq!(
            expand_environment("%WINOVA_OPEN_TEST%\\player.exe \"%1\""),
            "C:\\tools\\player.exe \"%1\""
        );
        assert_eq!(
            expand_environment("%NOPE_NOT_SET%\\a.exe %1"),
            "%NOPE_NOT_SET%\\a.exe %1"
        );
    }
}
