//! Owns `CLSID_ShellWindows` `{9ba05972-…}` for this session.
//!
//! `SHOpenFolderAndSelectItems` reaches a folder window in two hops: it asks
//! `IShellWindows` for the desktop browser (`FindWindowSW(SWC_DESKTOP, …)`),
//! then walks `IServiceProvider` → `IShellBrowser` → `IShellView` on whatever
//! it got. With no Explorer there is nothing to hand back — the collection on
//! this machine reports `Count = 37` and refuses every `Item()`, so the caller
//! spins until it gives up with `E_ABORT`.
//!
//! Registering this DLL under
//! `HKCU\Software\Classes\CLSID\{9ba05972-…}\InProcServer32` puts this
//! collection *inside the caller's process*: no DCOM, no cross-process
//! marshaling, and every interface we expose is called directly.
//!
//! Everything is traced. The shell's sequence through these interfaces is not
//! documented anywhere, so the log is the specification: run a reveal, read
//! which method it asked for, implement that one, repeat.

#![allow(unsafe_op_in_unsafe_fn)]

use std::{
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::{
        Foundation::{
            DISP_E_BADINDEX, DISP_E_MEMBERNOTFOUND, DISP_E_UNKNOWNNAME, E_NOINTERFACE, E_NOTIMPL,
            HWND, LPARAM, LRESULT, VARIANT_BOOL, WPARAM,
        },
        System::{
            Com::{
                DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO, IDispatch, IDispatch_Impl, IPersist,
                IPersist_Impl, IServiceProvider, IServiceProvider_Impl, ITypeInfo,
            },
            Ole::{IOleWindow, IOleWindow_Impl, OLEMENUGROUPWIDTHS},
            Variant::VARIANT,
        },
        UI::{
            Controls::{LPFNSVADDPROPSHEETPAGE, TBBUTTON},
            Shell::{
                _SVGIO, Common::ITEMIDLIST, FOLDERSETTINGS, IPersistFolder, IPersistFolder_Impl,
                IPersistFolder2, IPersistFolder2_Impl, IPersistIDList, IPersistIDList_Impl,
                IShellBrowser, IShellBrowser_Impl, IShellFolder, IShellFolder_Impl,
                IShellFolderView, IShellFolderView_Impl, IShellFolderViewCB, IShellView,
                IShellView_Impl, IShellView2, IShellView2_Impl, IShellWindows, IShellWindows_Impl,
                ITEMSPACING, IWebBrowser, IWebBrowser_Impl, IWebBrowserApp, IWebBrowserApp_Impl,
                SFVS_SELECT, SHGDNF, SV2CVW2_PARAMS,
                ShellWindowFindWindowOptions, ShellWindowTypeConstants,
            },
            WindowsAndMessaging::{HMENU, MSG},
        },
    },
    core::{BOOL, BSTR, GUID, HRESULT, Interface, PCWSTR, Ref, Result as WinResult, implement},
};

/// `CLSID_ShellWindows`.
pub const CLSID_SHELLWINDOWS: GUID = GUID::from_u128(0x9ba05972_f6a8_11cf_a442_00a0c90a8f39);

/// `SID_STopLevelBrowser` — the service that hands out the browser.
const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4c96be40_915c_11cf_99d3_00aa004ae837);

/// Writes one line to `%LOCALAPPDATA%\Winova\shellwindows.log` when
/// `WINOVA_SHELLHOST_LOG` is set.
fn trace(message: std::fmt::Arguments<'_>) {
    if !super::trace_enabled() {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let path = PathBuf::from(dir).join("Winova").join("shellwindows.log");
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
        let _ = writeln!(file, "[{stamp}] pid={} {message}", std::process::id());
    }
}

macro_rules! trace {
    ($($arg:tt)*) => { trace(format_args!($($arg)*)) };
}

/// Reads a pidl the shell handed over without the 260-char `MAX_PATH` cap.
fn path_of(pidl: *const ITEMIDLIST) -> String {
    super::pidl_to_path(pidl)
}

/// Describes the VARIANT the shell hands `FindWindowSW` so the log records
/// what location it asked for. The location is the folder context a child
/// PIDL arriving at `SelectItem` is relative to.
fn describe_variant(value: *const VARIANT) -> String {
    if value.is_null() {
        return "null".to_owned();
    }
    unsafe {
        let variant = &*value;
        let vt = variant.Anonymous.Anonymous.vt.0 as u32;
        match vt {
            0 => "VT_EMPTY".to_owned(),
            3 => format!("VT_I4 {}", variant.Anonymous.Anonymous.Anonymous.lVal),
            8 => {
                let text = &variant.Anonymous.Anonymous.Anonymous.bstrVal;
                format!("VT_BSTR {:?}", String::from_utf16_lossy(text))
            }
            9 => "VT_DISPATCH".to_owned(),
            13 => "VT_UNKNOWN".to_owned(),
            0x2011 => {
                use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayUnaccessData};
                let array = variant.Anonymous.Anonymous.Anonymous.parray;
                if array.is_null() {
                    return "VT_ARRAY(null)".to_owned();
                }
                let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
                if SafeArrayAccessData(array, &mut data).is_err() || data.is_null() {
                    return "VT_ARRAY(unreadable)".to_owned();
                }
                let length = (*array).rgsabound[0].cElements as usize;
                let bytes = std::slice::from_raw_parts(data.cast::<u8>(), length.min(260));
                let path = path_of(data.cast::<ITEMIDLIST>());
                let hex: Vec<String> = bytes.iter().take(48).map(|b| format!("{b:02x}")).collect();
                let _ = SafeArrayUnaccessData(array);
                format!(
                    "VT_ARRAY len={length} path={path:?} bytes={}",
                    hex.join(" ")
                )
            }
            other => format!("vt=0x{other:X}"),
        }
    }
}

/// Path of the location VARIANT the shell handed `FindWindowSW`.
///
/// The shell passes the target folder as an absolute PIDL in a
/// `VT_ARRAY|VT_UI1` VARIANT (a `VT_BSTR` path also occurs). That VARIANT is
/// the folder context: the PIDL arriving at `SelectItem` is a *child* of it,
/// and `SHGetPathFromIDListW` alone resolves such a child against the
/// Desktop, inventing a path that does not exist.
fn location_path(value: *const VARIANT) -> Option<String> {
    if value.is_null() {
        return None;
    }
    unsafe {
        let variant = &*value;
        let vt = variant.Anonymous.Anonymous.vt.0 as u32;
        match vt {
            8 => {
                let text = String::from_utf16_lossy(&variant.Anonymous.Anonymous.Anonymous.bstrVal);
                let stripped = text.strip_prefix("file:///").unwrap_or(&text);
                let path = stripped
                    .replace('/', "\\")
                    .trim_end_matches('\\')
                    .to_owned();
                (!path.is_empty()).then_some(path)
            }
            0x2011 => {
                use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayUnaccessData};
                let array = variant.Anonymous.Anonymous.Anonymous.parray;
                if array.is_null() {
                    return None;
                }
                let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
                if SafeArrayAccessData(array, &mut data).is_err() || data.is_null() {
                    return None;
                }
                let path = path_of(data.cast::<ITEMIDLIST>());
                let _ = SafeArrayUnaccessData(array);
                (!path.is_empty()).then_some(path)
            }
            _ => None,
        }
    }
}

/// Resolves an item PIDL received by `SelectItem` against the per-instance
/// folder context captured by `FindWindowSW`.
fn resolve_item(folder: &str, pidl: *const ITEMIDLIST) -> String {
    let raw = path_of(pidl);
    let name = std::path::Path::new(&raw)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if !folder.is_empty() {
        if !name.is_empty() {
            let candidate = format!("{folder}\\{name}");
            if std::path::Path::new(&candidate).exists() {
                return candidate;
            }
        }
        return folder.to_owned();
    }
    raw
}

// ---------------------------------------------------------------------------
// The collection
// ---------------------------------------------------------------------------

/// The session-wide list of shell windows. Ours holds exactly one browser.
#[implement(IShellWindows)]
pub struct Collection;

impl Collection {
    pub fn new() -> Self {
        super::obj_inc();
        Self
    }
}

impl Drop for Collection {
    fn drop(&mut self) {
        super::obj_dec();
    }
}

impl IDispatch_Impl for Collection_Impl {
    fn GetTypeInfoCount(&self) -> WinResult<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _info: u32, _lcid: u32) -> WinResult<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _riid: *const GUID,
        _names: *const PCWSTR,
        _count: u32,
        _lcid: u32,
        _dispid: *mut i32,
    ) -> WinResult<()> {
        Err(DISP_E_UNKNOWNNAME.into())
    }

    fn Invoke(
        &self,
        dispid: i32,
        _riid: *const GUID,
        _lcid: u32,
        _flags: DISPATCH_FLAGS,
        _params: *const DISPPARAMS,
        _result: *mut VARIANT,
        _except: *mut EXCEPINFO,
        _arg_error: *mut u32,
    ) -> WinResult<()> {
        trace!("Collection::Invoke dispid={dispid}");
        Err(DISP_E_MEMBERNOTFOUND.into())
    }
}

impl IShellWindows_Impl for Collection_Impl {
    fn Count(&self) -> WinResult<i32> {
        trace!("Collection::Count -> 1");
        Ok(1)
    }

    fn Item(&self, index: &VARIANT) -> WinResult<IDispatch> {
        let number = unsafe { index.Anonymous.Anonymous.Anonymous.lVal };
        let variant_type = unsafe { index.Anonymous.Anonymous.vt };
        trace!("Collection::Item vt={variant_type:?} value={number}");
        if variant_type.0 == 3 && number == 0 {
            return Ok(browser(String::new()));
        }
        Err(DISP_E_BADINDEX.into())
    }

    fn _NewEnum(&self) -> WinResult<windows::core::IUnknown> {
        trace!("Collection::_NewEnum");
        Err(E_NOTIMPL.into())
    }

    fn Register(
        &self,
        pid: Ref<IDispatch>,
        hwnd: i32,
        swclass: ShellWindowTypeConstants,
    ) -> WinResult<i32> {
        trace!(
            "Collection::Register hwnd=0x{hwnd:x} class={} has_object={}",
            swclass.0,
            pid.is_some()
        );
        Ok(1)
    }

    fn RegisterPending(
        &self,
        thread: i32,
        location: *const VARIANT,
        root: *const VARIANT,
        swclass: ShellWindowTypeConstants,
    ) -> WinResult<i32> {
        trace!(
            "Collection::RegisterPending thread={thread} class={} location={location:p} root={root:p}",
            swclass.0
        );
        Ok(1)
    }

    fn Revoke(&self, cookie: i32) -> WinResult<()> {
        trace!("Collection::Revoke cookie={cookie}");
        Ok(())
    }

    fn OnNavigate(&self, cookie: i32, location: *const VARIANT) -> WinResult<()> {
        trace!(
            "Collection::OnNavigate cookie={cookie} location={}",
            describe_variant(location)
        );
        Ok(())
    }

    fn OnActivated(&self, cookie: i32, active: VARIANT_BOOL) -> WinResult<()> {
        trace!("Collection::OnActivated cookie={cookie} active={active:?}");
        Ok(())
    }

    fn FindWindowSW(
        &self,
        location: *const VARIANT,
        root: *const VARIANT,
        swclass: ShellWindowTypeConstants,
        phwnd: *mut i32,
        options: ShellWindowFindWindowOptions,
    ) -> WinResult<IDispatch> {
        trace!(
            "Collection::FindWindowSW class={} options={} location={} root={}",
            swclass.0,
            options.0,
            describe_variant(location),
            describe_variant(root)
        );
        let folder = location_path(location)
            .map(|p| p.trim_end_matches('\\').to_owned())
            .unwrap_or_default();
        if !phwnd.is_null() {
            let hwnd = hidden_window();
            trace!("FindWindowSW -> hwnd={:?}", hwnd);
            unsafe { *phwnd = hwnd.0 as i32 };
        }
        Ok(browser(folder))
    }

    fn OnCreated(&self, cookie: i32, object: Ref<windows::core::IUnknown>) -> WinResult<()> {
        trace!(
            "Collection::OnCreated cookie={cookie} has_object={}",
            object.is_some()
        );
        Ok(())
    }

    fn ProcessAttachDetach(&self, attach: VARIANT_BOOL) -> WinResult<()> {
        trace!("Collection::ProcessAttachDetach attach={attach:?}");
        Ok(())
    }
}

/// A handle `FindWindowSW` can hand back without ever becoming a window the
/// user sees.
///
/// A plain hidden window is not enough: the shell calls `ShowWindow` on the
/// handle it is given, which put a "Shell Browser" box in the top-left corner
/// (seen 2026-12-03 in WorkBuddy). A message-only window (`HWND_MESSAGE`
/// parent) cannot be shown at all — `ShowWindow` is a no-op — while it still
/// answers messages and has a thread/process of its own.
fn hidden_window() -> HWND {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, HWND_MESSAGE, IsWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    };
    static HIDDEN: std::sync::Mutex<isize> = std::sync::Mutex::new(0);
    let mut guard = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
    let existing = HWND(*guard as *mut _);
    if *guard != 0 && unsafe { IsWindow(Some(existing)) }.as_bool() {
        return existing;
    }
    let created = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::w!("STATIC"),
            windows::core::w!("Shell Browser"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }
    .map(|h| h.0 as isize)
    .unwrap_or(0);
    *guard = created;
    HWND(created as *mut _)
}

/// Builds a fresh browser object carrying its own isolated `folder` context.
fn browser(folder: String) -> IDispatch {
    Browser::new(folder).into()
}

// ---------------------------------------------------------------------------
// The browser and its view (unified so both IShellBrowser and IShellView
// share the exact per-instance folder context and open behavior)
// ---------------------------------------------------------------------------

/// One shell window. `IShellBrowser` is the top-level browser; `IShellView` is
/// the folder view inside it. The shell reaches both from this object.
#[implement(
    IDispatch,
    IOleWindow,
    IServiceProvider,
    IShellBrowser,
    IShellView,
    IShellView2,
    IShellFolderView,
    IShellFolder,
    IPersist,
    IPersistFolder,
    IPersistFolder2,
    IPersistIDList,
    IWebBrowser,
    IWebBrowserApp
)]
pub struct Browser {
    folder: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Browser {
    fn new(folder: String) -> Self {
        super::obj_inc();
        Self {
            folder: std::sync::Arc::new(std::sync::Mutex::new(folder)),
        }
    }

    fn share(&self) -> Self {
        super::obj_inc();
        Self {
            folder: std::sync::Arc::clone(&self.folder),
        }
    }

    fn get_folder(&self) -> String {
        self.folder.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn set_folder(&self, path: &str) {
        if let Ok(mut guard) = self.folder.lock() {
            *guard = path.trim_end_matches('\\').to_owned();
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        super::obj_dec();
    }
}

impl IDispatch_Impl for Browser_Impl {
    fn GetTypeInfoCount(&self) -> WinResult<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _info: u32, _lcid: u32) -> WinResult<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _riid: *const GUID,
        _names: *const PCWSTR,
        _count: u32,
        _lcid: u32,
        _dispid: *mut i32,
    ) -> WinResult<()> {
        Err(DISP_E_UNKNOWNNAME.into())
    }

    fn Invoke(
        &self,
        dispid: i32,
        _riid: *const GUID,
        lcid: u32,
        flags: DISPATCH_FLAGS,
        params: *const DISPPARAMS,
        result: *mut VARIANT,
        _except: *mut EXCEPINFO,
        _arg_error: *mut u32,
    ) -> WinResult<()> {
        trace!(
            "Browser::Invoke dispid={dispid} lcid={lcid} flags=0x{:X}",
            flags.0
        );
        let _ = (params, result);
        Err(DISP_E_MEMBERNOTFOUND.into())
    }
}

impl IOleWindow_Impl for Browser_Impl {
    fn GetWindow(&self) -> WinResult<HWND> {
        trace!("Browser::IOleWindow::GetWindow -> 0");
        Ok(HWND(std::ptr::null_mut()))
    }

    fn ContextSensitiveHelp(&self, mode: BOOL) -> WinResult<()> {
        trace!("Browser::ContextSensitiveHelp mode={mode:?}");
        Ok(())
    }
}

impl IServiceProvider_Impl for Browser_Impl {
    fn QueryService(
        &self,
        service: *const GUID,
        riid: *const GUID,
        object: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        let asked = if service.is_null() {
            None
        } else {
            Some(unsafe { *service })
        };
        let wanted = if riid.is_null() {
            None
        } else {
            Some(unsafe { *riid })
        };
        trace!("Browser::QueryService service={asked:?} riid={wanted:?}");
        // Accept any service — the shell asks for several GUIDs
        // (SID_STopLevelBrowser, SID_SShellBrowser, …) and all of them
        // want a view object that we already are.
        let value: IDispatch = self.share().into();
        let wanted = wanted.ok_or_else(|| windows::core::Error::from(E_NOINTERFACE))?;
        let hr = unsafe { value.query(&wanted, object) };
        hr.ok()?;
        Ok(())
    }
}

impl IShellBrowser_Impl for Browser_Impl {
    fn InsertMenusSB(&self, _shared: HMENU, _widths: *mut OLEMENUGROUPWIDTHS) -> WinResult<()> {
        trace!("Browser::InsertMenusSB");
        Err(E_NOTIMPL.into())
    }

    fn SetMenuSB(&self, _shared: HMENU, _reserved: isize, _active: HWND) -> WinResult<()> {
        trace!("Browser::SetMenuSB");
        Err(E_NOTIMPL.into())
    }

    fn RemoveMenusSB(&self, _shared: HMENU) -> WinResult<()> {
        trace!("Browser::RemoveMenusSB");
        Ok(())
    }

    fn SetStatusTextSB(&self, text: &PCWSTR) -> WinResult<()> {
        trace!("Browser::SetStatusTextSB text={text:?}");
        Ok(())
    }

    fn EnableModelessSB(&self, enable: BOOL) -> WinResult<()> {
        trace!("Browser::EnableModelessSB enable={enable:?}");
        Ok(())
    }

    fn TranslateAcceleratorSB(&self, _message: *const MSG, _id: u16) -> WinResult<()> {
        trace!("Browser::TranslateAcceleratorSB");
        Err(E_NOTIMPL.into())
    }

    fn BrowseObject(&self, pidl: *const ITEMIDLIST, flags: u32) -> WinResult<()> {
        let path = path_of(pidl);
        trace!("Browser::BrowseObject path={path:?} flags=0x{flags:X}");
        Err(E_NOTIMPL.into())
    }

    fn GetViewStateStream(&self, _mode: u32) -> WinResult<windows::Win32::System::Com::IStream> {
        trace!("Browser::GetViewStateStream");
        Err(E_NOTIMPL.into())
    }

    fn GetControlWindow(&self, id: u32) -> WinResult<HWND> {
        trace!("Browser::GetControlWindow id={id}");
        Err(E_NOTIMPL.into())
    }

    fn SendControlMsg(
        &self,
        id: u32,
        message: u32,
        _wparam: WPARAM,
        _lparam: LPARAM,
        _result: *mut LRESULT,
    ) -> WinResult<()> {
        trace!("Browser::SendControlMsg id={id} msg=0x{message:X}");
        Err(E_NOTIMPL.into())
    }

    fn QueryActiveShellView(&self) -> WinResult<IShellView> {
        trace!("Browser::QueryActiveShellView -> unified browser view");
        Ok(self.share().into())
    }

    fn OnViewWindowActive(&self, view: Ref<IShellView>) -> WinResult<()> {
        trace!("Browser::OnViewWindowActive has_view={}", view.is_some());
        Ok(())
    }

    fn SetToolbarItems(&self, _buttons: *const TBBUTTON, count: u32, flags: u32) -> WinResult<()> {
        trace!("Browser::SetToolbarItems count={count} flags=0x{flags:X}");
        Ok(())
    }
}

impl IShellView_Impl for Browser_Impl {
    fn TranslateAccelerator(&self, _message: *const MSG) -> HRESULT {
        trace!("Browser::IShellView::TranslateAccelerator");
        HRESULT(1) // S_FALSE: not ours
    }

    fn EnableModeless(&self, enable: BOOL) -> WinResult<()> {
        trace!("Browser::IShellView::EnableModeless enable={enable:?}");
        Ok(())
    }

    fn UIActivate(&self, state: u32) -> WinResult<()> {
        trace!("Browser::IShellView::UIActivate state={state}");
        Ok(())
    }

    fn Refresh(&self) -> WinResult<()> {
        trace!("Browser::IShellView::Refresh");
        Ok(())
    }

    fn CreateViewWindow(
        &self,
        _previous: Ref<IShellView>,
        settings: *const FOLDERSETTINGS,
        _browser: Ref<IShellBrowser>,
        _rectangle: *const windows::Win32::Foundation::RECT,
    ) -> WinResult<HWND> {
        let view_mode = if settings.is_null() {
            None
        } else {
            Some(unsafe { *settings })
        };
        trace!("Browser::IShellView::CreateViewWindow settings={view_mode:?}");
        Err(E_NOTIMPL.into())
    }

    fn DestroyViewWindow(&self) -> WinResult<()> {
        trace!("Browser::IShellView::DestroyViewWindow");
        Ok(())
    }

    fn GetCurrentInfo(&self) -> WinResult<FOLDERSETTINGS> {
        trace!("Browser::IShellView::GetCurrentInfo");
        Ok(FOLDERSETTINGS::default())
    }

    fn AddPropertySheetPages(
        &self,
        _reserved: u32,
        _callback: LPFNSVADDPROPSHEETPAGE,
        _param: LPARAM,
    ) -> WinResult<()> {
        trace!("Browser::IShellView::AddPropertySheetPages");
        Ok(())
    }

    fn SaveViewState(&self) -> WinResult<()> {
        trace!("Browser::IShellView::SaveViewState");
        Ok(())
    }

    fn SelectItem(&self, pidl: *const ITEMIDLIST, flags: u32) -> WinResult<()> {
        let folder = self.get_folder();
        let path = resolve_item(&folder, pidl);
        trace!("Browser::IShellView::SelectItem path={path:?} flags=0x{flags:X}");
        if !path.is_empty() {
            super::open(&path);
        }
        Ok(())
    }

    fn GetItemObject(
        &self,
        item: &_SVGIO,
        riid: *const GUID,
        object: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        let wanted = if riid.is_null() {
            None
        } else {
            Some(unsafe { *riid })
        };
        trace!(
            "Browser::IShellView::GetItemObject item={} riid={wanted:?}",
            item.0
        );
        let _ = object;
        Err(E_NOTIMPL.into())
    }
}

impl IShellView2_Impl for Browser_Impl {
    fn GetView(&self, pvid: *mut GUID, uview: u32) -> WinResult<()> {
        trace!("Browser::IShellView2::GetView uview={uview}");
        let _ = pvid;
        Err(E_NOTIMPL.into())
    }
    fn CreateViewWindow2(&self, params: *const SV2CVW2_PARAMS) -> WinResult<()> {
        trace!("Browser::IShellView2::CreateViewWindow2 params={params:?}");
        Err(E_NOTIMPL.into())
    }
    fn HandleRename(&self, pidl_new: *const ITEMIDLIST) -> WinResult<()> {
        trace!(
            "Browser::IShellView2::HandleRename path={:?}",
            path_of(pidl_new)
        );
        Ok(())
    }
    fn SelectAndPositionItem(
        &self,
        pidl: *const ITEMIDLIST,
        flags: u32,
        pt: *const windows::Win32::Foundation::POINT,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellView2::SelectAndPositionItem path={:?} flags=0x{flags:X}",
            path_of(pidl)
        );
        let _ = pt;
        Ok(())
    }
}

impl IShellFolderView_Impl for Browser_Impl {
    fn Rearrange(&self, sort: LPARAM) -> WinResult<()> {
        trace!("Browser::FV::Rearrange {:?}", sort);
        Ok(())
    }
    fn GetArrangeParam(&self) -> WinResult<LPARAM> {
        Ok(LPARAM(0))
    }
    fn ArrangeGrid(&self) -> WinResult<()> {
        Ok(())
    }
    fn AutoArrange(&self) -> WinResult<()> {
        Ok(())
    }
    fn GetAutoArrange(&self) -> WinResult<()> {
        Ok(())
    }
    fn AddObject(&self, pidl: *const ITEMIDLIST) -> WinResult<u32> {
        trace!("Browser::FV::AddObject {:?}", path_of(pidl));
        Ok(0)
    }
    fn GetObject(&self, ppidl: *mut *mut ITEMIDLIST, item: u32) -> WinResult<()> {
        let _ = (ppidl, item);
        Err(E_NOTIMPL.into())
    }
    fn RemoveObject(&self, pidl: *const ITEMIDLIST) -> WinResult<u32> {
        trace!("Browser::FV::RemoveObject {:?}", path_of(pidl));
        Ok(0)
    }
    fn GetObjectCount(&self) -> WinResult<u32> {
        Ok(0)
    }
    fn SetObjectCount(&self, count: u32, flags: u32) -> WinResult<()> {
        trace!("Browser::FV::SetObjectCount {count} 0x{flags:X}");
        Ok(())
    }
    fn UpdateObject(&self, _o: *const ITEMIDLIST, _n: *const ITEMIDLIST) -> WinResult<u32> {
        Ok(0)
    }
    fn RefreshObject(&self, _pidl: *const ITEMIDLIST) -> WinResult<u32> {
        Ok(0)
    }
    fn SetRedraw(&self, redraw: BOOL) -> WinResult<()> {
        trace!("Browser::FV::SetRedraw {redraw:?}");
        Ok(())
    }
    fn GetSelectedCount(&self) -> WinResult<u32> {
        Ok(0)
    }
    fn GetSelectedObjects(
        &self,
        pppidl: *mut *mut *mut ITEMIDLIST,
        count: *mut u32,
    ) -> WinResult<()> {
        let _ = (pppidl, count);
        Err(E_NOTIMPL.into())
    }
    fn IsDropOnSource(&self, t: Ref<windows::Win32::System::Ole::IDropTarget>) -> WinResult<()> {
        let _ = t;
        Err(E_NOTIMPL.into())
    }
    fn GetDragPoint(&self) -> WinResult<windows::Win32::Foundation::POINT> {
        Err(E_NOTIMPL.into())
    }
    fn GetDropPoint(&self) -> WinResult<windows::Win32::Foundation::POINT> {
        Err(E_NOTIMPL.into())
    }
    fn MoveIcons(&self, d: Ref<windows::Win32::System::Com::IDataObject>) -> WinResult<()> {
        let _ = d;
        Ok(())
    }
    fn SetItemPos(
        &self,
        _pidl: *const ITEMIDLIST,
        _pt: *const windows::Win32::Foundation::POINT,
    ) -> WinResult<()> {
        Ok(())
    }
    fn IsBkDropTarget(&self, t: Ref<windows::Win32::System::Ole::IDropTarget>) -> WinResult<()> {
        let _ = t;
        Err(E_NOTIMPL.into())
    }
    fn SetClipboard(&self, _m: BOOL) -> WinResult<()> {
        Ok(())
    }
    fn SetPoints(&self, d: Ref<windows::Win32::System::Com::IDataObject>) -> WinResult<()> {
        let _ = d;
        Ok(())
    }
    fn GetItemSpacing(&self) -> WinResult<ITEMSPACING> {
        Err(E_NOTIMPL.into())
    }
    fn SetCallback(&self, cb: Ref<IShellFolderViewCB>) -> WinResult<IShellFolderViewCB> {
        let _ = cb;
        Err(E_NOTIMPL.into())
    }
    fn Select(&self, flags: &SFVS_SELECT) -> WinResult<()> {
        trace!("Browser::FV::Select {}", flags.0);
        Ok(())
    }
    fn QuerySupport(&self, s: *mut u32) -> WinResult<()> {
        if !s.is_null() {
            unsafe { *s = 0 };
        }
        Ok(())
    }
    fn SetAutomationObject(&self, d: Ref<IDispatch>) -> WinResult<()> {
        let _ = d;
        Ok(())
    }
}

impl IPersist_Impl for Browser_Impl {
    fn GetClassID(&self) -> WinResult<GUID> {
        trace!("Browser::IPersist::GetClassID");
        Ok(GUID::zeroed())
    }
}
impl IPersistFolder_Impl for Browser_Impl {
    fn Initialize(&self, pidl: *const ITEMIDLIST) -> WinResult<()> {
        let path = path_of(pidl);
        trace!("Browser::IPersistFolder::Initialize {path:?}");
        if !path.is_empty() {
            self.set_folder(&path);
        }
        Ok(())
    }
}
impl IPersistFolder2_Impl for Browser_Impl {
    fn GetCurFolder(&self) -> WinResult<*mut ITEMIDLIST> {
        trace!("Browser::IPersistFolder2::GetCurFolder");
        Err(E_NOTIMPL.into())
    }
}
impl IPersistIDList_Impl for Browser_Impl {
    fn SetIDList(&self, pidl: *const ITEMIDLIST) -> WinResult<()> {
        let path = path_of(pidl);
        trace!("Browser::IPersistIDList::SetIDList {path:?}");
        if !path.is_empty() {
            self.set_folder(&path);
        }
        Ok(())
    }
    fn GetIDList(&self) -> WinResult<*mut ITEMIDLIST> {
        trace!("Browser::IPersistIDList::GetIDList");
        Err(E_NOTIMPL.into())
    }
}

impl IShellFolder_Impl for Browser_Impl {
    fn ParseDisplayName(
        &self,
        _hwnd: HWND,
        _pbc: Ref<windows::Win32::System::Com::IBindCtx>,
        name: &PCWSTR,
        _eaten: *const u32,
        ppidl: *mut *mut ITEMIDLIST,
        _attrs: *mut u32,
    ) -> WinResult<()> {
        trace!("Browser::IShellFolder::ParseDisplayName name={name:?}");
        let _ = ppidl;
        Err(E_NOTIMPL.into())
    }
    fn EnumObjects(
        &self,
        _hwnd: HWND,
        _flags: u32,
        _out: windows::core::OutRef<windows::Win32::UI::Shell::IEnumIDList>,
    ) -> HRESULT {
        trace!("Browser::IShellFolder::EnumObjects");
        E_NOTIMPL
    }
    fn BindToObject(
        &self,
        pidl: *const ITEMIDLIST,
        _pbc: Ref<windows::Win32::System::Com::IBindCtx>,
        riid: *const GUID,
        ppv: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellFolder::BindToObject {:?} riid={:?}",
            path_of(pidl),
            if riid.is_null() {
                None
            } else {
                Some(unsafe { *riid })
            }
        );
        let _ = ppv;
        Err(E_NOTIMPL.into())
    }
    fn BindToStorage(
        &self,
        pidl: *const ITEMIDLIST,
        _pbc: Ref<windows::Win32::System::Com::IBindCtx>,
        riid: *const GUID,
        ppv: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellFolder::BindToStorage {:?} riid={:?}",
            path_of(pidl),
            if riid.is_null() {
                None
            } else {
                Some(unsafe { *riid })
            }
        );
        let _ = ppv;
        Err(E_NOTIMPL.into())
    }
    fn CompareIDs(&self, _lparam: LPARAM, a: *const ITEMIDLIST, b: *const ITEMIDLIST) -> HRESULT {
        let (pa, pb) = (path_of(a), path_of(b));
        trace!("Browser::IShellFolder::CompareIDs {pa:?} vs {pb:?}");
        let _ = (a, b);
        HRESULT(0) // equal
    }
    fn CreateViewObject(
        &self,
        _owner: HWND,
        riid: *const GUID,
        ppv: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellFolder::CreateViewObject riid={:?}",
            if riid.is_null() {
                None
            } else {
                Some(unsafe { *riid })
            }
        );
        let _ = ppv;
        Err(E_NOTIMPL.into())
    }
    fn GetAttributesOf(
        &self,
        cidl: u32,
        _apidl: *const *const ITEMIDLIST,
        attrs: *mut u32,
    ) -> WinResult<()> {
        trace!("Browser::IShellFolder::GetAttributesOf cidl={cidl}");
        if !attrs.is_null() {
            unsafe { *attrs = 0 };
        }
        Ok(())
    }
    fn GetUIObjectOf(
        &self,
        _owner: HWND,
        cidl: u32,
        _apidl: *const *const ITEMIDLIST,
        riid: *const GUID,
        _reserved: *const u32,
        ppv: *mut *mut std::ffi::c_void,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellFolder::GetUIObjectOf cidl={cidl} riid={:?}",
            if riid.is_null() {
                None
            } else {
                Some(unsafe { *riid })
            }
        );
        let _ = ppv;
        Err(E_NOTIMPL.into())
    }
    fn GetDisplayNameOf(
        &self,
        pidl: *const ITEMIDLIST,
        _flags: SHGDNF,
        name: *mut windows::Win32::UI::Shell::Common::STRRET,
    ) -> WinResult<()> {
        trace!(
            "Browser::IShellFolder::GetDisplayNameOf {:?}",
            path_of(pidl)
        );
        let _ = name;
        Err(E_NOTIMPL.into())
    }
    fn SetNameOf(
        &self,
        _owner: HWND,
        pidl: *const ITEMIDLIST,
        _name: &PCWSTR,
        _flags: SHGDNF,
        out: *mut *mut ITEMIDLIST,
    ) -> WinResult<()> {
        trace!("Browser::IShellFolder::SetNameOf {:?}", path_of(pidl));
        let _ = out;
        Err(E_NOTIMPL.into())
    }
}

impl IWebBrowser_Impl for Browser_Impl {
    fn GoBack(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::GoBack");
        Err(E_NOTIMPL.into())
    }
    fn GoForward(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::GoForward");
        Err(E_NOTIMPL.into())
    }
    fn GoHome(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::GoHome");
        Err(E_NOTIMPL.into())
    }
    fn GoSearch(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::GoSearch");
        Err(E_NOTIMPL.into())
    }
    fn Navigate(
        &self,
        url: &BSTR,
        _flags: *const VARIANT,
        _target: *const VARIANT,
        _post: *const VARIANT,
        _headers: *const VARIANT,
    ) -> WinResult<()> {
        trace!("Browser::WebBrowser::Navigate url={url:?}");
        let path = url.to_string();
        let clean = path
            .strip_prefix("file:///")
            .unwrap_or(&path)
            .replace('/', "\\");
        let clean = clean.trim_end_matches('\\');
        if !clean.is_empty() {
            self.set_folder(clean);
            super::open(clean);
        }
        Ok(())
    }
    fn Refresh(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::Refresh");
        Ok(())
    }
    fn Refresh2(&self, _level: *const VARIANT) -> WinResult<()> {
        trace!("Browser::WebBrowser::Refresh2");
        Ok(())
    }
    fn Stop(&self) -> WinResult<()> {
        trace!("Browser::WebBrowser::Stop");
        Ok(())
    }
    fn Application(&self) -> WinResult<IDispatch> {
        trace!("Browser::WebBrowser::Application");
        Err(E_NOTIMPL.into())
    }
    fn Parent(&self) -> WinResult<IDispatch> {
        trace!("Browser::WebBrowser::Parent");
        Err(E_NOTIMPL.into())
    }
    fn Container(&self) -> WinResult<IDispatch> {
        trace!("Browser::WebBrowser::Container");
        Err(E_NOTIMPL.into())
    }
    fn Document(&self) -> WinResult<IDispatch> {
        trace!("Browser::WebBrowser::Document -> self");
        Ok(self.share().into())
    }
    fn TopLevelContainer(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_FALSE)
    }
    fn Type(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn Left(&self) -> WinResult<i32> {
        Ok(0)
    }
    fn SetLeft(&self, _v: i32) -> WinResult<()> {
        Ok(())
    }
    fn Top(&self) -> WinResult<i32> {
        Ok(0)
    }
    fn SetTop(&self, _v: i32) -> WinResult<()> {
        Ok(())
    }
    fn Width(&self) -> WinResult<i32> {
        Ok(0)
    }
    fn SetWidth(&self, _v: i32) -> WinResult<()> {
        Ok(())
    }
    fn Height(&self) -> WinResult<i32> {
        Ok(0)
    }
    fn SetHeight(&self, _v: i32) -> WinResult<()> {
        Ok(())
    }
    fn LocationName(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn LocationURL(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn Busy(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_FALSE)
    }
}

impl IWebBrowserApp_Impl for Browser_Impl {
    fn Quit(&self) -> WinResult<()> {
        trace!("Browser::WebBrowserApp::Quit");
        Ok(())
    }
    fn ClientToWindow(&self, _cx: *mut i32, _cy: *mut i32) -> WinResult<()> {
        Ok(())
    }
    fn PutProperty(&self, _name: &BSTR, _value: &VARIANT) -> WinResult<()> {
        Ok(())
    }
    fn GetProperty(&self, _name: &BSTR) -> WinResult<VARIANT> {
        Ok(VARIANT::default())
    }
    fn Name(&self) -> WinResult<BSTR> {
        Ok(BSTR::from("Winova Browser"))
    }
    fn HWND(&self) -> WinResult<windows::Win32::Foundation::SHANDLE_PTR> {
        let h = hidden_window();
        Ok(windows::Win32::Foundation::SHANDLE_PTR(h.0 as isize))
    }
    fn FullName(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn Path(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn Visible(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_TRUE)
    }
    fn SetVisible(&self, _v: windows::Win32::Foundation::VARIANT_BOOL) -> WinResult<()> {
        Ok(())
    }
    fn StatusBar(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_FALSE)
    }
    fn SetStatusBar(&self, _v: windows::Win32::Foundation::VARIANT_BOOL) -> WinResult<()> {
        Ok(())
    }
    fn StatusText(&self) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }
    fn SetStatusText(&self, _text: &BSTR) -> WinResult<()> {
        Ok(())
    }
    fn ToolBar(&self) -> WinResult<i32> {
        Ok(0)
    }
    fn SetToolBar(&self, _v: i32) -> WinResult<()> {
        Ok(())
    }
    fn MenuBar(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_FALSE)
    }
    fn SetMenuBar(&self, _v: windows::Win32::Foundation::VARIANT_BOOL) -> WinResult<()> {
        Ok(())
    }
    fn FullScreen(&self) -> WinResult<windows::Win32::Foundation::VARIANT_BOOL> {
        Ok(windows::Win32::Foundation::VARIANT_FALSE)
    }
    fn SetFullScreen(&self, _v: windows::Win32::Foundation::VARIANT_BOOL) -> WinResult<()> {
        Ok(())
    }
}
