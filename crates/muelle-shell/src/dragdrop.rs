//! Dragging files out to other applications, as the source.
//!
//! A file manager hands its selection to [`drag_out`], which builds the
//! `CF_HDROP` data object shell targets expect, runs the OLE drag loop, and
//! returns once the drop (or the cancel) has finished.
//!
//! Only `CF_HDROP` is advertised, deliberately: some targets check a text
//! format first and take a "paste the text later" branch, which reads to the
//! user as the drop not landing. Files only, the way a native Explorer drag
//! behaves.

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::ptr;

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY,
    OLE_E_ADVISENOTSUPPORTED, POINT, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DoDragDrop, IDropSource,
    IDropSource_Impl,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::DROPFILES;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetCursorPos, GetForegroundWindow, WindowFromPoint,
};
use windows::core::{BOOL, HRESULT, Ref, Result as WinResult, implement};

/// `DRAGDROP_S_USEDEFAULTCURSORS`: "let the system draw the drag cursor".
/// `windows` does not export it, so it is spelled out here.
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102);

/// Drag diagnostics, gated by `WINOVA_DRAG_DIAG`.
///
/// The dock's desktop drag-out logs the same events to
/// `$WINOVA_DRAG_LOG`. Both sources have to be comparable, so this one writes
/// a sibling file (`<log>.fileman.log`) instead of appending to the desktop's.
fn diag() -> bool {
    std::env::var_os("WINOVA_DRAG_DIAG").is_some()
}

fn log(args: core::fmt::Arguments<'_>) {
    if !diag() {
        return;
    }
    eprintln!("{args}");
    use std::sync::{Mutex, OnceLock};
    static SINK: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    let sink = SINK.get_or_init(|| {
        let path = std::env::var_os("WINOVA_DRAG_LOG")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("winova-drag.log"));
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "winova-drag.log".to_string());
        let sibling = path.with_file_name(format!("{name}.fileman.log"));
        Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(sibling)
                .ok(),
        )
    });
    if let Ok(mut guard) = sink.lock()
        && let Some(file) = guard.as_mut()
    {
        use std::io::Write;
        let _ = writeln!(file, "{args}");
    }
}

macro_rules! drag_log {
    ($($arg:tt)*) => {
        log(core::format_args!($($arg)*))
    };
}

fn class_of(window: windows::Win32::Foundation::HWND) -> String {
    if window.0.is_null() {
        return "<none>".to_string();
    }
    let mut buffer = [0u16; 128];
    // SAFETY: Read-only query into a buffer we own.
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    if len <= 0 {
        return format!("{:x}", window.0 as isize);
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Runs the OLE drag loop for `paths`, blocking the calling thread until the
/// user drops or cancels. Returns the effect the target chose.
pub fn drag_out(paths: &[&Path]) -> WinResult<DROPEFFECT> {
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let data: IDataObject = FileDataObject { paths: names }.into();
    let source: IDropSource = FileDragSource.into();
    let mut chosen = DROPEFFECT_COPY;
    drag_log!(
        "[fdrag] start files={} fg={}",
        paths.len(),
        class_of(unsafe { GetForegroundWindow() }),
    );
    // SAFETY: Monotonic milliseconds; no handles.
    let started = unsafe { GetTickCount64() };
    // SAFETY: both COM objects live for the loop; OLE holds its own references.
    let result = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY | DROPEFFECT_MOVE, &mut chosen) };
    drag_log!(
        "[fdrag] end {:?} effect={} after {} ms fg={}",
        result.0,
        chosen.0,
        // SAFETY: Monotonic milliseconds; no handles.
        unsafe { GetTickCount64() } - started,
        class_of(unsafe { GetForegroundWindow() }),
    );
    // DRAGDROP_S_DROP and DRAGDROP_S_CANCEL are the normal endings, not errors.
    if result != S_OK && result != DRAGDROP_S_DROP && result != DRAGDROP_S_CANCEL {
        return Err(windows::core::Error::from(result));
    }
    Ok(chosen)
}

// ---------------------------------------------------------------------------
// The data object: one format, CF_HDROP
// ---------------------------------------------------------------------------

/// Carries the dragged paths as a `CF_HDROP`, which every shell target and
/// every editor understands.
#[implement(IDataObject)]
struct FileDataObject {
    paths: Vec<String>,
}

fn drag_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// `DROPFILES` header plus the wide, double-null-terminated path list.
fn hdrop_bytes(paths: &[String]) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    let mut bytes = Vec::with_capacity(size_of::<DROPFILES>() + paths.len() * 64 + 2);
    // SAFETY: Reading the fully initialized header as bytes.
    bytes.extend_from_slice(unsafe {
        std::slice::from_raw_parts(
            &header as *const DROPFILES as *const u8,
            size_of::<DROPFILES>(),
        )
    });
    for path in paths {
        for unit in path.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    // The empty string closes the list.
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// Copies `bytes` into a moveable global block and wraps it as the medium
/// OLE expects.
fn global_medium(bytes: &[u8]) -> WinResult<STGMEDIUM> {
    // SAFETY: The handle is ours; the copy stays inside the allocation and
    // the block is unlocked before the consumer receives it.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let target = GlobalLock(handle);
        if target.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
        // FALSE is the documented result when the lock count reaches zero on
        // a moveable block, so it must not be treated as a failure.
        let _ = GlobalUnlock(handle);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if format.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: OLE guarantees a valid pointer for the call.
        let cf = unsafe { (*format).cfFormat };
        if cf != CF_HDROP.0 {
            drag_log!("[fdrag] GetData cf={cf} -> DV_E_FORMATETC");
            return Err(DV_E_FORMATETC.into());
        }
        let bytes = hdrop_bytes(&self.paths);
        let medium = global_medium(&bytes);
        drag_log!(
            "[fdrag] GetData cf={cf} bytes={} -> {:?}",
            bytes.len(),
            medium.as_ref().map(|medium| medium.tymed),
        );
        medium
    }

    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        if format.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: OLE guarantees a valid pointer for the call.
        let format = unsafe { &*format };
        let answer = if format.cfFormat == CF_HDROP.0
            && format.dwAspect & DVASPECT_CONTENT.0 != 0
            && format.lindex < 0
            && format.tymed & TYMED_HGLOBAL.0 as u32 != 0
        {
            S_OK
        } else {
            DV_E_FORMATETC
        };
        drag_log!(
            "[fdrag] QueryGetData cf={} aspect={} lindex={} tymed={:#x} -> {:?}",
            format.cfFormat,
            format.dwAspect,
            format.lindex,
            format.tymed,
            answer.0,
        );
        answer
    }

    fn GetCanonicalFormatEtc(&self, _input: *const FORMATETC, _output: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _format: *const FORMATETC,
        _medium: *const STGMEDIUM,
        _release: BOOL,
    ) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        Ok(DragFormats {
            index: Cell::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _format: *const FORMATETC,
        _flags: u32,
        _sink: Ref<IAdviseSink>,
    ) -> WinResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> WinResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Enumerates the one format, as `IDataObject::EnumFormatEtc` requires.
#[implement(IEnumFORMATETC)]
struct DragFormats {
    index: Cell<usize>,
}

impl IEnumFORMATETC_Impl for DragFormats_Impl {
    fn Next(&self, celt: u32, formats: *mut FORMATETC, fetched: *mut u32) -> HRESULT {
        let all = [drag_format()];
        let mut index = self.index.get();
        let mut count = 0u32;
        while count < celt && index < all.len() {
            if !formats.is_null() {
                // SAFETY: The caller reserved `celt` contiguous entries.
                unsafe { formats.add(count as usize).write(all[index]) };
            }
            index += 1;
            count += 1;
        }
        self.index.set(index);
        if !fetched.is_null() {
            // SAFETY: Caller-provided out parameter.
            unsafe { *fetched = count };
        }
        drag_log!("[fdrag] EnumFormatEtc::Next celt={celt} -> {count}");
        if count < celt {
            S_FALSE
        } else {
            S_OK
        }
    }

    fn Skip(&self, celt: u32) -> WinResult<()> {
        let mut index = self.index.get();
        index = (index + celt as usize).min(1);
        self.index.set(index);
        if index < 1 {
            Err(windows::core::Error::from(S_FALSE))
        } else {
            Ok(())
        }
    }

    fn Reset(&self) -> WinResult<()> {
        self.index.set(0);
        Ok(())
    }

    fn Clone(&self) -> WinResult<IEnumFORMATETC> {
        Ok(DragFormats {
            index: Cell::new(self.index.get()),
        }
        .into())
    }
}

// ---------------------------------------------------------------------------
// The drag source
// ---------------------------------------------------------------------------

/// Escape cancels, releasing the left button drops, and the standard cursors
/// are feedback enough for every target.
#[implement(IDropSource)]
struct FileDragSource;

impl IDropSource_Impl for FileDragSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if diag() {
            use std::sync::atomic::{AtomicIsize, Ordering};
            static UNDER: AtomicIsize = AtomicIsize::new(0);
            // SAFETY: Read-only cursor and window queries.
            unsafe {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let under = WindowFromPoint(point);
                let raw = under.0 as isize;
                if UNDER.swap(raw, Ordering::Relaxed) != raw {
                    drag_log!(
                        "[fdrag] under={raw} ({}) at={},{} keys={:#x}",
                        class_of(under),
                        point.x,
                        point.y,
                        keys.0,
                    );
                }
            }
        }
        if escape.as_bool() {
            drag_log!("[fdrag] cancel by escape");
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 {
            S_OK
        } else {
            drag_log!("[fdrag] left button released -> S_DROP");
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        if diag() {
            use std::sync::atomic::{AtomicIsize, Ordering};
            static LAST: AtomicIsize = AtomicIsize::new(-1);
            let raw = effect.0 as isize;
            if LAST.swap(raw, Ordering::Relaxed) != raw {
                drag_log!("[fdrag] feedback effect={}", effect.0);
            }
        }
        // `S_OK` means "the source set the cursor itself". It never did, so the
        // pointer stayed a plain arrow for the whole drag and the gesture read
        // as inert. The default cursors are the system's own — an arrow with a
        // copy or move badge — which is exactly the feedback a drag needs.
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

