//! In-process server for `CLSID_DesktopExplorerFactory` `{682159d9-…}`.
//!
//! `SHOpenFolderAndSelectItems` needs that class. With Explorer removed from
//! the machine the class has nowhere to live, so the call waits out its
//! activation timeout and reports `E_ABORT` — the caller then shows a failure
//! the user sees, even though our own file manager has already opened the
//! folder through the `open` verb.
//!
//! This module is exported as a DLL and registered under
//! `HKCU\Software\Classes\CLSID\{682159d9-…}\InProcServer32`, which puts the
//! class inside whichever process asks for it: no DCOM, no cross-process
//! marshaling, no elevation. The class carries one interface,
//! `IExplorerFactory` `{a86304a7-…}`, with one method:
//!
//! ```c
//! HRESULT ShowWindow(PCIDLIST_ABSOLUTE pidl, int nCmdShow, DWORD flags,
//!                    DWORD reserved, POINT pt);
//! ```
//!
//! Answering `S_OK` after opening the folder ourselves is the whole job.

#![allow(unsafe_op_in_unsafe_fn)]

mod shellwindows;

use std::{
    ffi::{OsString, c_void},
    io::Write,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_NOTIMPL, POINT},
        System::Com::{
            CoTaskMemFree, IClassFactory, IClassFactory_Impl, StructuredStorage::IPropertyBag,
        },
        UI::Shell::{
            Common::ITEMIDLIST, GPFIDL_DEFAULT, IExecuteCommand, IExecuteCommand_Impl,
            IInitializeCommand, IInitializeCommand_Impl, IObjectWithSelection,
            IObjectWithSelection_Impl, IShellItemArray, SHGetPathFromIDListEx, SIGDN_FILESYSPATH,
        },
    },
    core::{
        BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result as WinResult,
        implement,
    },
};

/// The class the shell cold-starts for "open this folder and select that item".
const CLSID_DESKTOP_FACTORY: GUID = GUID::from_u128(0x682159d9_c321_47ca_b3f1_30e36b2ec8b9);

/// Its only interface.
const IID_EXPLORER_FACTORY: GUID = GUID::from_u128(0xa86304a7_17ca_4595_99ab_523043a9c4ac);

/// Active COM objects + `LockServer` locks, used by `DllCanUnloadNow`.
static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn obj_inc() {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn obj_dec() {
    LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
}

pub(crate) fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("WINOVA_SHELLHOST_LOG").is_some())
}

/// Converts a PIDL to a filesystem path without the 260-char `MAX_PATH` cap.
pub(crate) fn pidl_to_path(pidl: *const ITEMIDLIST) -> String {
    if pidl.is_null() {
        return String::new();
    }
    let mut buffer = vec![0u16; 4096];
    let ok = unsafe { SHGetPathFromIDListEx(pidl, &mut buffer, GPFIDL_DEFAULT) }.as_bool();
    if !ok {
        return String::new();
    }
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// Appends one line to `%LOCALAPPDATA%\Winova\shellhost.log` when
/// `WINOVA_SHELLHOST_LOG` is set.
fn trace(message: std::fmt::Arguments<'_>) {
    if !trace_enabled() {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let path = PathBuf::from(dir).join("Winova").join("shellhost.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "[{stamp}] {message}");
    }
}

macro_rules! trace {
    ($($arg:tt)*) => { trace(format_args!($($arg)*)) };
}

#[repr(C)]
struct FactoryVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    show_window:
        unsafe extern "system" fn(*mut c_void, *const c_void, i32, u32, u32, POINT) -> HRESULT,
}

#[repr(C)]
struct Instance {
    vtbl: *const FactoryVtbl,
    refs: AtomicU32,
}

static VTBL: FactoryVtbl = FactoryVtbl {
    query: query_interface,
    add_ref: add_ref,
    release: release,
    show_window: show_window,
};

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return HRESULT(0x8000_4003u32 as i32); // E_POINTER
    }
    *out = std::ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = *riid;
    let acceptable = id == IUnknown::IID || id == IID_EXPLORER_FACTORY;
    trace!(
        "    QI {id:?} -> {}",
        if acceptable { "ok" } else { "refused" }
    );
    if !acceptable {
        return E_NOINTERFACE;
    }
    add_ref(this);
    *out = this;
    HRESULT(0)
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    let instance = &*(this.cast::<Instance>());
    instance.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let instance = &*(this.cast::<Instance>());
    let left = instance.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if left == 0 {
        drop(Box::from_raw(this.cast::<Instance>()));
        obj_dec();
    }
    left
}

unsafe extern "system" fn show_window(
    _this: *mut c_void,
    pidl: *const c_void,
    nshow: i32,
    flags: u32,
    reserved: u32,
    pt: POINT,
) -> HRESULT {
    let path = pidl_to_path(pidl.cast::<ITEMIDLIST>());
    trace!(
        "ShowWindow path={path:?} nShow={nshow} flags=0x{flags:X} reserved={reserved} pt=({},{})",
        pt.x, pt.y
    );
    if !path.is_empty() {
        open(&path);
    }
    HRESULT(0)
}

/// Opens `path` with the file manager that lives next to this module.
pub(crate) fn open(path: &str) {
    let folder = PathBuf::from(path);
    let (target, select) = if folder.is_dir() {
        (folder, None)
    } else {
        (
            folder
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| folder.clone()),
            Some(folder),
        )
    };
    let Some(exe) = file_manager() else {
        trace!("    no file manager next to the module");
        return;
    };
    let mut command = std::process::Command::new(exe);
    command.arg(&target);
    if let Some(item) = select {
        command.arg("--select").arg(item);
    }
    // The caller of `SHOpenFolderAndSelectItems` may be waiting on a pipe or
    // console this process inherited; the file manager must not hold it open.
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match command.spawn() {
        Ok(child) => trace!("    opened {target:?} as pid {}", child.id()),
        Err(error) => trace!("    spawn failed: {error}"),
    }
}

/// `winova-fileman.exe` beside this DLL, or on `PATH`.
fn file_manager() -> Option<OsString> {
    // This code also runs inside the *caller* (see `CLSID_EXPLORER_PROXY`), where
    // `current_exe()` is somebody else's program; the module path is the only
    // way to find the file manager that sits next to this DLL.
    if let Some(dir) = own_module_path().and_then(|dll| dll.parent().map(PathBuf::from)) {
        let candidate = dir.join("winova-fileman.exe");
        if candidate.is_file() {
            return Some(candidate.into_os_string());
        }
    }
    if let Ok(module) = std::env::current_exe()
        && let Some(dir) = module.parent()
    {
        let candidate = dir.join("winova-fileman.exe");
        if candidate.is_file() {
            return Some(candidate.into_os_string());
        }
    }
    Some(OsString::from("winova-fileman.exe"))
}

/// Full path of this DLL.
fn own_module_path() -> Option<PathBuf> {
    use windows::Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            GetModuleFileNameW, GetModuleHandleExW,
        },
    };
    let address = own_module_path as *const () as *const u16;
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PWSTR(address as *mut u16),
            &mut module,
        )
        .ok()?;
    }
    let mut buffer = [0u16; 1024];
    let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
    if length == 0 || length >= buffer.len() {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length])))
}

#[implement(IClassFactory)]
struct Factory {
    clsid: GUID,
}

impl Factory {
    fn new(clsid: GUID) -> Self {
        obj_inc();
        Self { clsid }
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        obj_dec();
    }
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        riid: *const GUID,
        object: *mut *mut c_void,
    ) -> WinResult<()> {
        if object.is_null() {
            return Err(HRESULT(0x8000_4003u32 as i32).into());
        }
        unsafe { *object = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if riid.is_null() {
            return Err(E_NOINTERFACE.into());
        }
        trace!("CreateInstance riid={:?}", Some(unsafe { *riid }));
        if self.clsid == shellwindows::CLSID_SHELLWINDOWS {
            let collection: windows::Win32::UI::Shell::IShellWindows =
                shellwindows::Collection::new().into();
            return unsafe { collection.query(riid, object) }.ok();
        }
        if self.clsid == CLSID_EXECUTE_FOLDER || self.clsid == CLSID_SHELL_EXECUTE_FOLDER {
            let handler: IExecuteCommand = ExecuteFolder::new().into();
            return unsafe { handler.query(riid, object) }.ok();
        }
        if self.clsid == CLSID_EXPLORER_PROXY {
            let raw = proxy_allocate(1);
            let face = (unsafe { std::ptr::addr_of!((*raw).factory) }).cast::<c_void>();
            let mut handed: *mut c_void = std::ptr::null_mut();
            let hr = unsafe { proxy_query(face as *mut c_void, riid, &mut handed) };
            unsafe { proxy_release_of(raw) };
            if hr.is_err() {
                return Err(hr.into());
            }
            unsafe { *object = handed };
            return Ok(());
        }
        obj_inc();
        let raw = Box::into_raw(Box::new(Instance {
            vtbl: &VTBL,
            refs: AtomicU32::new(1),
        }))
        .cast::<c_void>();
        let hr = unsafe { query_interface(raw, riid, object) };
        unsafe { release(raw) };
        hr.ok()
    }

    fn LockServer(&self, lock: BOOL) -> WinResult<()> {
        if lock.as_bool() {
            obj_inc();
        } else {
            obj_dec();
        }
        Ok(())
    }
}

/// Entry point COM looks for in an in-process server.
///
/// # Safety
/// Called by COM with a valid CLSID, interface id and out-pointer.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || object.is_null() {
        return HRESULT(0x8007_0057u32 as i32);
    }
    *object = std::ptr::null_mut();
    let class = *rclsid;
    if class != CLSID_DESKTOP_FACTORY
        && class != CLSID_EXECUTE_FOLDER
        && class != CLSID_EXPLORER_PROXY
        && class != CLSID_SHELL_EXECUTE_FOLDER
        && class != shellwindows::CLSID_SHELLWINDOWS
    {
        trace!("DllGetClassObject for unknown class {class:?}");
        return HRESULT(0x8004_0154u32 as i32); // REGDB_E_CLASSNOTREG
    }
    trace!("DllGetClassObject: class {class:?} requested");
    let factory: IClassFactory = Factory::new(class).into();
    factory.query(riid, object)
}

/// Allows COM to unload this DLL once no objects or server locks remain live.
///
/// # Safety
/// Called by COM on the loader thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        HRESULT(0) // S_OK
    } else {
        HRESULT(1) // S_FALSE
    }
}

/// `CLSID` of the folder verb handler the shell runs through `DelegateExecute`.
///
/// This is the documented contract for taking over "open this folder": the
/// shell creates the class, hands it the selection through
/// `IObjectWithSelection` and then calls `IExecuteCommand::Execute`, expecting
/// an answer right there. A plain `command` line cannot answer, which is why the
/// shell waits out its timeout and reports `E_ABORT`.
const CLSID_EXECUTE_FOLDER: GUID = GUID::from_u128(0x7b1f5d3c_2a84_4c69_9f1e_3d5a8b0c7e21);

/// `CLSID_ExecuteFolder` from `explorerframe.dll` — the class every folder verb
/// on this system delegates to (`Folder\shell\explore`, `opennewtab`, …).
/// Creating it is what walks the shell into a browser window, so it is also the
/// class a replacement shell has to answer.
const CLSID_SHELL_EXECUTE_FOLDER: GUID = GUID::from_u128(0x11dbb47c_a525_400b_9e80_a54615a090c0);

/// The verb handler: remembers what it was told, then opens it.
#[implement(IExecuteCommand, IInitializeCommand, IObjectWithSelection)]
struct ExecuteFolder {
    directory: Mutex<Option<String>>,
    selection: Mutex<Option<String>>,
}

impl ExecuteFolder {
    fn new() -> Self {
        obj_inc();
        Self {
            directory: Mutex::new(None),
            selection: Mutex::new(None),
        }
    }
}

impl Drop for ExecuteFolder {
    fn drop(&mut self) {
        obj_dec();
    }
}

/// Reads a `PCWSTR` the shell passed in.
fn text_of(value: &PCWSTR) -> Option<String> {
    if value.is_null() {
        None
    } else {
        Some(unsafe { value.to_string() }.unwrap_or_default())
    }
}

impl IExecuteCommand_Impl for ExecuteFolder_Impl {
    fn SetKeyState(&self, state: u32) -> WinResult<()> {
        trace!("SetKeyState 0x{state:X}");
        Ok(())
    }

    fn SetParameters(&self, parameters: &PCWSTR) -> WinResult<()> {
        trace!("SetParameters {:?}", text_of(parameters));
        Ok(())
    }

    fn SetPosition(&self, point: &POINT) -> WinResult<()> {
        trace!("SetPosition ({},{})", point.x, point.y);
        Ok(())
    }

    fn SetShowWindow(&self, nshow: i32) -> WinResult<()> {
        trace!("SetShowWindow {nshow}");
        Ok(())
    }

    fn SetNoShowUI(&self, no_ui: BOOL) -> WinResult<()> {
        trace!("SetNoShowUI {no_ui:?}");
        Ok(())
    }

    fn SetDirectory(&self, directory: &PCWSTR) -> WinResult<()> {
        if let Some(text) = text_of(directory) {
            trace!("SetDirectory {text}");
            if let Ok(mut held) = self.directory.lock() {
                *held = Some(text);
            }
        }
        Ok(())
    }

    fn Execute(&self) -> WinResult<()> {
        let picked = self.selection.lock().ok().and_then(|held| held.clone());
        let directory = self.directory.lock().ok().and_then(|held| held.clone());
        trace!("Execute directory={directory:?} selection={picked:?}");
        match (directory, picked) {
            // A selection names the item; `open` derives the folder from it.
            (_, Some(item)) => open(&item),
            (Some(folder), None) => open(&folder),
            (None, None) => trace!("    nothing to open"),
        }
        // The shell is waiting on this return, so it must not be an error.
        Ok(())
    }
}

impl IInitializeCommand_Impl for ExecuteFolder_Impl {
    fn Initialize(&self, name: &PCWSTR, _bag: Ref<IPropertyBag>) -> WinResult<()> {
        trace!("Initialize {:?}", text_of(name));
        Ok(())
    }
}

impl IObjectWithSelection_Impl for ExecuteFolder_Impl {
    fn SetSelection(&self, items: Ref<IShellItemArray>) -> WinResult<()> {
        let Some(array) = items.as_ref() else {
            trace!("SetSelection none");
            return Ok(());
        };
        let count = unsafe { array.GetCount() }.unwrap_or(0);
        trace!("SetSelection count={count}");
        if count == 0 {
            return Ok(());
        }
        if let Ok(item) = unsafe { array.GetItemAt(0) }
            && let Ok(name) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }
        {
            let path = unsafe { name.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(name.0.cast())) };
            if !path.is_empty() {
                trace!("    first item {path}");
                if let Ok(mut held) = self.selection.lock() {
                    *held = Some(path);
                }
            }
        }
        Ok(())
    }

    fn GetSelection(&self, _riid: *const GUID, _out: *mut *mut c_void) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }
}

// ---------------------------------------------------------------------------
// The proxy half of the custom marshal.
//
// `IExplorerFactory` `{a86304a7-…}` has no proxy/stub anywhere in Windows, so a
// class that lives in another process cannot be reached at all: DCOM asks the
// object for `IMarshal`, and without it the caller's `CoCreateInstance` fails
// with `E_NOINTERFACE` even though the server answered. `winova-fileman.exe`
// therefore names this class from `IMarshal::GetUnmarshalClass`, COM loads it
// inside the caller, and the caller talks to it directly — no round trip, and
// no dependency on the server staying alive.
// ---------------------------------------------------------------------------

/// The in-process class named by `IMarshal::GetUnmarshalClass`.
const CLSID_EXPLORER_PROXY: GUID = GUID::from_u128(0x3f9a5c11_8d47_4b1e_9c02_6f4b7e2d1a58);

/// `IID_IMarshal`.
const IID_MARSHAL: GUID = GUID::from_u128(0x0000_0003_0000_0000_c000_0000_0000_0046);

#[repr(C)]
struct ProxyFactoryVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    show_window:
        unsafe extern "system" fn(*mut c_void, *const c_void, i32, u32, u32, POINT) -> HRESULT,
}

#[repr(C)]
struct ProxyMarshalVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_unmarshal_class: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const c_void,
        u32,
        *const c_void,
        u32,
        *mut GUID,
    ) -> HRESULT,
    get_marshal_size_max: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const c_void,
        u32,
        *const c_void,
        u32,
        *mut u32,
    ) -> HRESULT,
    marshal_interface: unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const GUID,
        *const c_void,
        u32,
        *const c_void,
        u32,
    ) -> HRESULT,
    unmarshal_interface: unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    release_marshal_data: unsafe extern "system" fn(*mut c_void, *const c_void) -> HRESULT,
    disconnect_object: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
}

#[repr(C)]
struct ProxyFace {
    vtbl: *const c_void,
    owner: *const Proxy,
}

#[repr(C)]
struct Proxy {
    factory: ProxyFace,
    marshal: ProxyFace,
    refs: AtomicU32,
}

static PROXY_FACTORY_VTBL: ProxyFactoryVtbl = ProxyFactoryVtbl {
    query: proxy_query,
    add_ref: proxy_add_ref,
    release: proxy_release,
    show_window: proxy_show_window,
};

static PROXY_MARSHAL_VTBL: ProxyMarshalVtbl = ProxyMarshalVtbl {
    query: proxy_query,
    add_ref: proxy_add_ref,
    release: proxy_release,
    get_unmarshal_class: proxy_get_unmarshal_class,
    get_marshal_size_max: proxy_get_marshal_size_max,
    marshal_interface: proxy_marshal_interface,
    unmarshal_interface: proxy_unmarshal_interface,
    release_marshal_data: proxy_release_marshal_data,
    disconnect_object: proxy_disconnect_object,
};

fn proxy_allocate(refs: u32) -> *mut Proxy {
    obj_inc();
    let raw = Box::into_raw(Box::new(Proxy {
        factory: ProxyFace {
            vtbl: std::ptr::null(),
            owner: std::ptr::null(),
        },
        marshal: ProxyFace {
            vtbl: std::ptr::null(),
            owner: std::ptr::null(),
        },
        refs: AtomicU32::new(refs),
    }));
    // SAFETY: Initialize self-referential fields strictly through the raw
    // pointer after `Box::into_raw` so no `&Proxy`/`&mut Proxy` aliasing occurs.
    unsafe {
        (*raw).factory = ProxyFace {
            vtbl: (&PROXY_FACTORY_VTBL as *const ProxyFactoryVtbl).cast::<c_void>(),
            owner: raw,
        };
        (*raw).marshal = ProxyFace {
            vtbl: (&PROXY_MARSHAL_VTBL as *const ProxyMarshalVtbl).cast::<c_void>(),
            owner: raw,
        };
    }
    raw
}

unsafe extern "system" fn proxy_query(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return HRESULT(0x8000_4003u32 as i32); // E_POINTER
    }
    *out = std::ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = unsafe { *riid };
    if id != IUnknown::IID && id != IID_EXPLORER_FACTORY && id != IID_MARSHAL {
        trace!("  proxy QI {id:?} -> refused");
        return E_NOINTERFACE;
    }
    let owner = unsafe { (*this.cast::<ProxyFace>()).owner };
    if owner.is_null() {
        return E_NOINTERFACE;
    }
    let face = if id == IID_MARSHAL {
        (unsafe { std::ptr::addr_of!((*owner).marshal) }).cast::<c_void>()
    } else {
        (unsafe { std::ptr::addr_of!((*owner).factory) }).cast::<c_void>()
    };
    unsafe { proxy_add_ref_of(owner) };
    unsafe { *out = face as *mut c_void };
    trace!("  proxy QI {id:?} -> ok");
    HRESULT(0)
}

unsafe fn proxy_add_ref_of(owner: *const Proxy) -> u32 {
    unsafe { (*owner).refs.fetch_add(1, Ordering::SeqCst) + 1 }
}

unsafe fn proxy_release_of(owner: *const Proxy) -> u32 {
    let left = unsafe { (*owner).refs.fetch_sub(1, Ordering::SeqCst) } - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(owner.cast_mut()) });
        obj_dec();
    }
    left
}

unsafe extern "system" fn proxy_add_ref(this: *mut c_void) -> u32 {
    unsafe { proxy_add_ref_of((*this.cast::<ProxyFace>()).owner) }
}

unsafe extern "system" fn proxy_release(this: *mut c_void) -> u32 {
    unsafe { proxy_release_of((*this.cast::<ProxyFace>()).owner) }
}

unsafe extern "system" fn proxy_show_window(
    _this: *mut c_void,
    pidl: *const c_void,
    nshow: i32,
    flags: u32,
    reserved: u32,
    pt: POINT,
) -> HRESULT {
    let path = pidl_to_path(pidl.cast::<ITEMIDLIST>());
    trace!(
        "  proxy ShowWindow path={path:?} nShow={nshow} flags=0x{flags:X} reserved={reserved} pt=({},{})",
        pt.x, pt.y
    );
    if !path.is_empty() {
        open(&path);
    }
    HRESULT(0)
}

unsafe extern "system" fn proxy_get_unmarshal_class(
    _this: *mut c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
    _class: *mut GUID,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn proxy_get_marshal_size_max(
    _this: *mut c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
    _size: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn proxy_marshal_interface(
    _this: *mut c_void,
    _stream: *const c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
) -> HRESULT {
    E_NOTIMPL
}

/// The caller's side of the crossing: hand it the interface it asked for.
unsafe extern "system" fn proxy_unmarshal_interface(
    this: *mut c_void,
    _stream: *const c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    trace!("  proxy UnmarshalInterface");
    unsafe { proxy_query(this, riid, out) }
}

unsafe extern "system" fn proxy_release_marshal_data(
    _this: *mut c_void,
    _stream: *const c_void,
) -> HRESULT {
    HRESULT(0)
}

unsafe extern "system" fn proxy_disconnect_object(_this: *mut c_void, _reserved: u32) -> HRESULT {
    HRESULT(0)
}
