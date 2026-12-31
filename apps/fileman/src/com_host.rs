//! Answers the COM activation the shell makes when it wants to show a folder.
//!
//! `SHOpenFolderAndSelectItems` does not read the folder verbs on Windows 11.
//! It activates `CLSID_DesktopExplorerFactory` `{682159d9-…}`, whose local
//! server is `explorer.exe /factory,{682159d9-…} -Embedding`; the image hook
//! turns that process into this one, so this is the only place the activation
//! can be answered from.
//!
//! The class carries a single interface, `IExplorerFactory` `{a86304a7-…}`,
//! with one method:
//!
//! ```c
//! HRESULT ShowWindow(PCIDLIST_ABSOLUTE pidl, int nCmdShow, DWORD flags,
//!                    DWORD reserved, POINT pt);
//! ```
//!
//! Answering with `S_OK` and opening our own window keeps the request off the
//! shell entirely. Not registering the class at all is what used to make the
//! caller wait out DCOM's activation timeout and report `E_ABORT`.

use std::{
    ffi::c_void,
    io::Write,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE, E_NOTIMPL, FreeLibrary, HMODULE, POINT},
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
        System::Com::{
            CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx, CoRegisterClassObject,
            CoRevokeClassObject, CoUninitialize, IClassFactory, IClassFactory_Impl,
            REGCLS_MULTIPLEUSE,
        },
        UI::{
            Shell::{Common::ITEMIDLIST, GPFIDL_DEFAULT, SHGetPathFromIDListEx},
            WindowsAndMessaging::{
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
            },
        },
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result as WinResult, Result as WinResult2, implement},
};

/// `CLSID_DesktopExplorerFactory`, the class the shell cold-starts.
pub const CLSID_DESKTOP_FACTORY: GUID = GUID::from_u128(0x682159d9_c321_47ca_b3f1_30e36b2ec8b9);

/// `IID_IExplorerFactory`, the only interface that class carries.
const IID_EXPLORER_FACTORY: GUID = GUID::from_u128(0xa86304a7_17ca_4595_99ab_523043a9c4ac);

/// How long the server stays alive, waiting for the activation.
const LIFE_LIMIT: Duration = Duration::from_secs(30);

/// How long it lingers after `ShowWindow` has been answered.
const LINGER: Duration = Duration::from_secs(3);

/// Set once the request has been served.
static SERVED: AtomicBool = AtomicBool::new(false);

/// Appends one line to `%LOCALAPPDATA%\Winova\com-host.log` when
/// `WINOVA_SHELLHOST_LOG` is set.
fn trace(args: std::fmt::Arguments<'_>) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("WINOVA_SHELLHOST_LOG").is_some()) {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let path = PathBuf::from(dir).join("Winova").join("com-host.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "[{stamp}] {args}");
    }
}

macro_rules! trace {
    ($($arg:tt)*) => { trace(format_args!($($arg)*)) };
}

/// The `IExplorerFactory` vtable: `IUnknown`'s three slots plus `ShowWindow`.
#[repr(C)]
struct FactoryVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    show_window: unsafe extern "system" fn(*mut c_void, *const c_void, i32, u32, u32, POINT)
    -> HRESULT,
}

/// `IMarshal`: `IUnknown`'s three slots plus six.
#[repr(C)]
struct MarshalVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_unmarshal_class:
        unsafe extern "system" fn(*mut c_void, *const GUID, *const c_void, u32, *const c_void, u32, *mut GUID) -> HRESULT,
    get_marshal_size_max:
        unsafe extern "system" fn(*mut c_void, *const GUID, *const c_void, u32, *const c_void, u32, *mut u32) -> HRESULT,
    marshal_interface:
        unsafe extern "system" fn(*mut c_void, *const c_void, *const GUID, *const c_void, u32, *const c_void, u32) -> HRESULT,
    unmarshal_interface: unsafe extern "system" fn(*mut c_void, *const c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    release_marshal_data: unsafe extern "system" fn(*mut c_void, *const c_void) -> HRESULT,
    disconnect_object: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
}

/// Any interface pointer handed to COM: the vtable comes first, the owner second.
#[repr(C)]
struct FaceHeader {
    vtbl: *const c_void,
    owner: *const Server,
}

/// One object, two faces. `refs` is shared, so either face can be released.
#[repr(C)]
struct Server {
    factory: FaceHeader,
    marshal: FaceHeader,
    refs: AtomicU32,
}

static FACTORY_VTBL: FactoryVtbl = FactoryVtbl {
    query: query_interface,
    add_ref: add_ref,
    release: release,
    show_window: show_window,
};

static MARSHAL_VTBL: MarshalVtbl = MarshalVtbl {
    query: query_interface,
    add_ref: add_ref,
    release: release,
    get_unmarshal_class: get_unmarshal_class,
    get_marshal_size_max: get_marshal_size_max,
    marshal_interface: marshal_interface,
    unmarshal_interface: server_unmarshal_interface,
    release_marshal_data: release_marshal_data,
    disconnect_object: disconnect_object,
};

/// `IID_IMarshal`, the interface DCOM probes for before it decides the object
/// cannot cross a process boundary.
const IID_MARSHAL: GUID = GUID::from_u128(0x0000_0003_0000_0000_c000_0000_0000_0046);

/// The in-process class that receives the object on the caller's side.
///
/// `{a86304a7-…}` has no proxy/stub in Windows at all — every `CoCreateInstance`
/// of the desktop host ends with `E_NOINTERFACE` unless the object marshals
/// itself. The unmarshal class is where COM looks for that proxy, and it lives
/// in `winova_shellhost.dll` inside the caller.
pub const CLSID_EXPLORER_PROXY: GUID = GUID::from_u128(0x3f9a5c11_8d47_4b1e_9c02_6f4b7e2d1a58);

/// Reserves one object with both faces without Stacked Borrows aliasing UB.
fn allocate(refs: u32) -> *mut Server {
    let raw = Box::into_raw(Box::new(Server {
        factory: FaceHeader {
            vtbl: std::ptr::null(),
            owner: std::ptr::null(),
        },
        marshal: FaceHeader {
            vtbl: std::ptr::null(),
            owner: std::ptr::null(),
        },
        refs: AtomicU32::new(refs),
    }));
    unsafe {
        (*raw).factory = FaceHeader {
            vtbl: (&FACTORY_VTBL as *const FactoryVtbl).cast::<c_void>(),
            owner: raw,
        };
        (*raw).marshal = FaceHeader {
            vtbl: (&MARSHAL_VTBL as *const MarshalVtbl).cast::<c_void>(),
            owner: raw,
        };
    }
    raw
}

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return HRESULT(0x8000_4003u32 as i32); // E_POINTER
    }
    unsafe { *out = std::ptr::null_mut() };
    let asked = if riid.is_null() {
        None
    } else {
        Some(unsafe { *riid })
    };
    let Some(id) = asked else {
        return E_NOINTERFACE;
    };
    if id != IUnknown::IID && id != IID_EXPLORER_FACTORY && id != IID_MARSHAL {
        trace!("    QI {id:?} -> refused");
        return E_NOINTERFACE;
    }
    // SAFETY: every face starts with the same two fields.
    let owner = unsafe { (*this.cast::<FaceHeader>()).owner };
    if owner.is_null() {
        return E_NOINTERFACE;
    }
    let face = if id == IID_MARSHAL {
        (unsafe { std::ptr::addr_of!((*owner).marshal) }).cast::<c_void>()
    } else {
        (unsafe { std::ptr::addr_of!((*owner).factory) }).cast::<c_void>()
    };
    unsafe { add_ref_of(owner) };
    unsafe { *out = face as *mut c_void };
    trace!("    QI {id:?} -> ok");
    HRESULT(0)
}

unsafe fn add_ref_of(owner: *const Server) -> u32 {
    unsafe { (*owner).refs.fetch_add(1, Ordering::SeqCst) + 1 }
}

unsafe fn release_of(owner: *const Server) -> u32 {
    let left = unsafe { (*owner).refs.fetch_sub(1, Ordering::SeqCst) } - 1;
    if left == 0 {
        drop(unsafe { Box::from_raw(owner.cast_mut()) });
    }
    left
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    unsafe { add_ref_of((*this.cast::<FaceHeader>()).owner) }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    unsafe { release_of((*this.cast::<FaceHeader>()).owner) }
}

unsafe extern "system" fn get_unmarshal_class(
    _this: *mut c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
    class: *mut GUID,
) -> HRESULT {
    if class.is_null() {
        return HRESULT(0x8007_0057u32 as i32); // E_INVALIDARG
    }
    trace!("    IMarshal::GetUnmarshalClass -> proxy");
    unsafe { *class = CLSID_EXPLORER_PROXY };
    HRESULT(0)
}

unsafe extern "system" fn get_marshal_size_max(
    _this: *mut c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
    size: *mut u32,
) -> HRESULT {
    if size.is_null() {
        return HRESULT(0x8007_0057u32 as i32);
    }
    // Nothing travels: the proxy does the work, and the object holds no state.
    unsafe { *size = 0 };
    HRESULT(0)
}

unsafe extern "system" fn marshal_interface(
    _this: *mut c_void,
    _stream: *const c_void,
    _riid: *const GUID,
    _object: *const c_void,
    _dest: u32,
    _context: *const c_void,
    _flags: u32,
) -> HRESULT {
    trace!("    IMarshal::MarshalInterface (no payload)");
    HRESULT(0)
}

unsafe extern "system" fn server_unmarshal_interface(
    _this: *mut c_void,
    _stream: *const c_void,
    _riid: *const GUID,
    _out: *mut *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn release_marshal_data(
    _this: *mut c_void,
    _stream: *const c_void,
) -> HRESULT {
    HRESULT(0)
}

unsafe extern "system" fn disconnect_object(_this: *mut c_void, _reserved: u32) -> HRESULT {
    HRESULT(0)
}

unsafe extern "system" fn show_window(
    _this: *mut c_void,
    pidl: *const c_void,
    nshow: i32,
    flags: u32,
    reserved: u32,
    pt: POINT,
) -> HRESULT {
    let mut buffer = vec![0u16; 4096];
    let ok = if pidl.is_null() {
        false
    } else {
        unsafe { SHGetPathFromIDListEx(pidl.cast::<ITEMIDLIST>(), &mut buffer, GPFIDL_DEFAULT) }
            .as_bool()
    };
    let path = if ok {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    } else {
        String::new()
    };
    trace!(
        "ShowWindow pidl={pidl:?} path={path:?} nShow={nshow} flags=0x{flags:X} reserved={reserved} pt=({},{})",
        pt.x, pt.y
    );
    if !path.is_empty() {
        open(&path);
    }
    SERVED.store(true, Ordering::SeqCst);
    HRESULT(0)
}

/// Opens `path` in this same executable, as a plain window.
fn open(path: &str) {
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
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command.arg(&target);
    if let Some(item) = select {
        command.arg("--select").arg(item);
    }
    match command.spawn() {
        Ok(_) => trace!("    opened {target:?}"),
        Err(error) => trace!("    spawn failed: {error}"),
    }
}

/// The class factory the shell asks for.
#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        riid: *const GUID,
        object: *mut *mut c_void,
    ) -> WinResult2<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if object.is_null() {
            return Err(E_NOINTERFACE.into());
        }
        trace!("CreateInstance riid={:?}", if riid.is_null() { None } else { Some(unsafe { *riid }) });
        let raw = allocate(1).cast::<c_void>();
        // The caller asked for a specific interface; honour it through the same
        // path COM would take, so a refusal is reported instead of handed back.
        if riid.is_null() {
            unsafe { *object = raw };
            return Ok(());
        }
        let face = (unsafe { std::ptr::addr_of!((*raw.cast::<Server>()).factory) }).cast::<c_void>();
        let mut handed: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { query_interface(face as *mut c_void, riid, &mut handed) };
        unsafe { release_of(raw.cast::<Server>()) };
        if hr.is_err() {
            return Err(hr.into());
        }
        unsafe { *object = handed };
        Ok(())
    }

    fn LockServer(&self, _lock: BOOL) -> WinResult2<()> {
        Ok(())
    }
}

/// `true` when this process was started to answer a DCOM activation.
///
/// The hook passes the whole line through, so the flag is looked for anywhere.
#[must_use]
pub fn invoked(args: &[String]) -> bool {
    args.iter().any(|arg| arg.starts_with("/factory,"))
}

/// The flag that makes this class the local server of `CLSID_DesktopExplorerHost`.
///
/// The image hook can only redirect `explorer.exe`, and the shell never asks it
/// for the desktop host by name — DCOM does, through the class registration.
/// Pointing that registration here is the only way the activation reaches our
/// `IExplorerFactory`; the flag keeps it apart from a normal window launch.
pub const DESKTOP_HOST_FLAG: &str = "--desktop-host";

/// `true` when DCOM started this process to serve `CLSID_DESKTOP_FACTORY`.
#[must_use]
pub fn desktop_host(args: &[String]) -> bool {
    args.iter().any(|arg| arg == DESKTOP_HOST_FLAG)
}

/// Registers the class, then pumps messages until the request is served.
pub fn run() -> WinResult<()> {
    // SAFETY: first call on this thread; an already chosen apartment is fine.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let factory: IClassFactory = Factory.into();
    let cookie = unsafe {
        CoRegisterClassObject(
            &CLSID_DESKTOP_FACTORY,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )?
    };
    trace!("registered CLSID_DESKTOP_FACTORY, cookie={cookie}");

    let started = Instant::now();
    let mut served_at: Option<Instant> = None;
    let mut message = MSG::default();
    loop {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if SERVED.load(Ordering::SeqCst) {
            let done = *served_at.get_or_insert_with(Instant::now);
            if done.elapsed() >= LINGER {
                break;
            }
        } else if started.elapsed() >= LIFE_LIMIT {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    trace!("stopping after {}ms", started.elapsed().as_millis());
    let _ = unsafe { CoRevokeClassObject(cookie) };
    unsafe { CoUninitialize() };
    Ok(())
}

/// `CLSID` of the folder verb handler, the class `DelegateExecute` names.
///
/// The shell creates it as a **local** server (`-Embedding`), hands it the
/// selection and calls `IExecuteCommand::Execute`, waiting for the answer. A
/// plain `command` line cannot answer, which is why a third-party folder handler
/// makes the call sit for 20 s and fail with `E_ABORT`.
const CLSID_EXECUTE_FOLDER: GUID = GUID::from_u128(0x7b1f5d3c_2a84_4c69_9f1e_3d5a8b0c7e21);

/// `IID_IClassFactory`.
const IID_CLASS_FACTORY: GUID = GUID::from_u128(0x0000_0001_0000_0000_c000_0000_0000_0046);

/// `DllGetClassObject` as exported by `winova_shellhost.dll`.
type GetClassObject =
    unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

/// `true` when this process was started to answer a verb activation.
///
/// Windows appends `-Embedding` when it creates a class out of process.
#[must_use]
pub fn serves_verb(args: &[String]) -> bool {
    args.iter().any(|arg| arg.eq_ignore_ascii_case("-Embedding"))
}

/// Registers the verb handler from the companion DLL and answers the shell.
///
/// The implementation lives in `winova_shellhost.dll` so that the same code can
/// also be loaded in-process; this binary only provides the local server COM
/// insists on for a `DelegateExecute` class.
struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: Balances `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

struct ModuleGuard(HMODULE);
impl Drop for ModuleGuard {
    fn drop(&mut self) {
        // SAFETY: Balances `LoadLibraryW` for this module handle.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

pub fn serve_verb() -> WinResult<()> {
    // SAFETY: first call on this thread; an apartment already chosen is fine.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _com = ComGuard;

    let dll = std::env::current_exe()?.with_file_name("winova_shellhost.dll");
    trace!("serving verb from {dll:?}");
    let module = unsafe { LoadLibraryW(&HSTRING::from(dll.to_string_lossy().as_ref()))? };
    let _module_guard = ModuleGuard(module);
    let entry = unsafe { GetProcAddress(module, windows::core::s!("DllGetClassObject")) }
        .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
    // SAFETY: the export has this exact signature, per the DLL's own source.
    let get_class: GetClassObject = unsafe { std::mem::transmute(entry) };

    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { get_class(&CLSID_EXECUTE_FOLDER, &IID_CLASS_FACTORY, &mut raw) };
    if hr.is_err() || raw.is_null() {
        trace!("DllGetClassObject failed: {hr:?}");
        return Ok(());
    }
    // SAFETY: `raw` is a fresh reference produced by the DLL.
    let factory = unsafe { IUnknown::from_raw(raw) };
    let cookie = unsafe {
        CoRegisterClassObject(
            &CLSID_EXECUTE_FOLDER,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )?
    };
    trace!("registered CLSID_EXECUTE_FOLDER, cookie={cookie}");

    // The shell answers within milliseconds; 15 s covers a slow first call
    // without leaving a stray verb host spinning for a full minute.
    let started = Instant::now();
    let mut message = MSG::default();
    while started.elapsed() < Duration::from_secs(15) {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    trace!("verb server stopping after {}ms", started.elapsed().as_millis());
    let _ = unsafe { CoRevokeClassObject(cookie) };
    drop(factory);
    Ok(())
}
