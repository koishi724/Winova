//! OLE drag-and-drop for the right-side File Shelf (contract 2).

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::core::BOOL;
use windows::Win32::System::Com::{FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{DROPEFFECT, DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::{HRESULT, Ref, Result as WinResult, implement};

const CF_HDROP_NUM: u16 = 15;
const CF_UNICODETEXT_NUM: u16 = 13;
const CF_DIB_NUM: u16 = 8;
const TY_HGLOBAL_NUM: u32 = 1;

const HR_OK: HRESULT = HRESULT(0);
const HR_FALSE: HRESULT = HRESULT(1);
const HR_DROP: HRESULT = HRESULT(0x0004_0100);
const HR_CANCEL: HRESULT = HRESULT(0x0004_0101);
const HR_DEFCURSORS: HRESULT = HRESULT(0x0004_0102);
const HR_INVALIDARG: HRESULT = HRESULT(0x8007_0057u32 as i32);
const HR_NOTIMPL: HRESULT = HRESULT(0x8000_4001u32 as i32);
const HR_OOM: HRESULT = HRESULT(0x8007_000Eu32 as i32);
const HR_FORMAT: HRESULT = HRESULT(0x8004_0064u32 as i32);
const HR_NOADVISE: HRESULT = HRESULT(0x8004_0003u32 as i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfDropPayload {
    Files(Vec<PathBuf>),
    Text(String),
    ImagePng(Vec<u8>),
}

pub trait ShelfDropHandler: Send + 'static {
    fn on_drag_enter(&self, screen_x: i32, screen_y: i32);
    fn on_drag_leave(&self);
    fn on_drop(&self, payload: ShelfDropPayload);
}

fn fmt_for(cf: u16) -> FORMATETC {
    FORMATETC { cfFormat: cf, ptd: ptr::null_mut(), dwAspect: 1, lindex: -1, tymed: TY_HGLOBAL_NUM }
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

pub(crate) fn build_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, pt: POINT::default(), fNC: BOOL(0), fWide: BOOL(1) };
    let mut bytes = Vec::with_capacity(size_of::<DROPFILES>() + 64);
    bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(&header as *const DROPFILES as *const u8, size_of::<DROPFILES>()) });
    for p in paths {
        for unit in p.to_string_lossy().encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

#[cfg(test)]
pub(crate) fn parse_hdrop_bytes(bytes: &[u8]) -> Result<Vec<PathBuf>> {
    if bytes.len() < size_of::<DROPFILES>() {
        anyhow::bail!("HDROP block smaller than DROPFILES header");
    }
    let offset = u32::from_le_bytes(bytes[0..4].try_into()?) as usize;
    let wide = u32::from_le_bytes(bytes[16..20].try_into()?) != 0;
    if offset < size_of::<DROPFILES>() || offset >= bytes.len() {
        anyhow::bail!("invalid DROPFILES offset");
    }
    let mut out = Vec::new();
    if wide {
        let units: Vec<u16> = bytes[offset..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let mut start = 0usize;
        for (i, &u) in units.iter().enumerate() {
            if u == 0 {
                if i == start { break; }
                out.push(PathBuf::from(String::from_utf16_lossy(&units[start..i])));
                start = i + 1;
            }
        }
    }
    Ok(out)
}

fn make_medium(bytes: &[u8]) -> WinResult<STGMEDIUM> {
    unsafe {
        let flags = windows::Win32::System::Memory::GLOBAL_ALLOC_FLAGS(0x0042);
        let handle = GlobalAlloc(flags, bytes.len().max(1))?;
        let dst = GlobalLock(handle);
        if dst.is_null() {
            return Err(HR_OOM.into());
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
        Ok(STGMEDIUM { tymed: TY_HGLOBAL_NUM, u: STGMEDIUM_0 { hGlobal: handle }, pUnkForRelease: ManuallyDrop::new(None) })
    }
}

fn has_fmt(data: &IDataObject, cf: u16) -> bool {
    (unsafe { data.QueryGetData(&fmt_for(cf)) }) == HR_OK
}

fn read_files(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut medium) = data.GetData(&fmt_for(CF_HDROP_NUM)) else { return Vec::new(); };
        if medium.tymed != TY_HGLOBAL_NUM {
            ReleaseStgMedium(&mut medium);
            return Vec::new();
        }
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let files: Vec<PathBuf> = (0..count)
            .map(|i| {
                let len = DragQueryFileW(drop, i, None) as usize;
                let mut b = vec![0u16; len + 1];
                DragQueryFileW(drop, i, Some(&mut b));
                PathBuf::from(String::from_utf16_lossy(&b[..len]))
            })
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        ReleaseStgMedium(&mut medium);
        files
    }
}

fn read_text(data: &IDataObject) -> Option<String> {
    unsafe {
        let Ok(mut medium) = data.GetData(&fmt_for(CF_UNICODETEXT_NUM)) else { return None; };
        if medium.tymed != TY_HGLOBAL_NUM {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let ptr = GlobalLock(medium.u.hGlobal) as *const u16;
        if ptr.is_null() {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let mut n = 0usize;
        while n < 16 * 1024 * 1024 && *ptr.add(n) != 0 { n += 1; }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, n));
        let _ = GlobalUnlock(medium.u.hGlobal);
        ReleaseStgMedium(&mut medium);
        if s.is_empty() { None } else { Some(s) }
    }
}

#[implement(IDropTarget)]
struct TargetObj {
    handler: Mutex<Arc<dyn ShelfDropHandler>>,
}

impl TargetObj {
    fn cb<F: FnOnce(&dyn ShelfDropHandler)>(&self, f: F) {
        let arc = self.handler.lock().ok().map(|g| Arc::clone(&g));
        if let Some(h) = arc { f(h.as_ref()); }
    }
}

impl IDropTarget_Impl for TargetObj_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, point: &POINTL, effect: *mut DROPEFFECT) -> WinResult<()> {
        let ok = data.as_ref().is_some_and(|d| has_fmt(d, CF_HDROP_NUM) || has_fmt(d, CF_UNICODETEXT_NUM) || has_fmt(d, CF_DIB_NUM));
        unsafe { if !effect.is_null() { *effect = if ok { DROPEFFECT(1) } else { DROPEFFECT(0) }; } }
        if ok { self.cb(|h| h.on_drag_enter(point.x, point.y)); }
        Ok(())
    }
    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _point: &POINTL, effect: *mut DROPEFFECT) -> WinResult<()> {
        unsafe { if !effect.is_null() { *effect = DROPEFFECT(1); } }
        Ok(())
    }
    fn DragLeave(&self) -> WinResult<()> {
        self.cb(|h| h.on_drag_leave());
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, _point: &POINTL, effect: *mut DROPEFFECT) -> WinResult<()> {
        unsafe { if !effect.is_null() { *effect = DROPEFFECT(1); } }
        if let Some(d) = data.as_ref() {
            let files = read_files(d);
            if !files.is_empty() {
                self.cb(|h| h.on_drop(ShelfDropPayload::Files(files)));
            } else if let Some(t) = read_text(d) {
                self.cb(|h| h.on_drop(ShelfDropPayload::Text(t)));
            }
        }
        Ok(())
    }
}

pub struct ShelfDropGuard {
    hwnd: HWND,
}

impl Drop for ShelfDropGuard {
    fn drop(&mut self) {
        unsafe { let _ = RevokeDragDrop(self.hwnd); }
    }
}

pub fn register_drop_target(hwnd: HWND, handler: Arc<dyn ShelfDropHandler>) -> Result<ShelfDropGuard> {
    unsafe { OleInitialize(None).context("OleInitialize failed (STA thread required)")?; }
    let target: IDropTarget = TargetObj { handler: Mutex::new(handler) }.into();
    unsafe { RegisterDragDrop(hwnd, &target).context("RegisterDragDrop failed")?; }
    Ok(ShelfDropGuard { hwnd })
}

#[implement(IDropSource)]
struct SourceObj;

impl IDropSource_Impl for SourceObj_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() || keys.0 & 0x0002 != 0 { HR_CANCEL } else if keys.0 & 1 != 0 { HR_OK } else { HR_DROP }
    }
    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        HR_DEFCURSORS
    }
}

#[implement(IDataObject)]
struct DataObj {
    cf: u16,
    bytes: Vec<u8>,
}

impl IDataObject_Impl for DataObj_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if format.is_null() || unsafe { (*format).cfFormat } != self.cf { return Err(HR_FORMAT.into()); }
        make_medium(&self.bytes)
    }
    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> WinResult<()> { Err(HR_NOTIMPL.into()) }
    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        if format.is_null() { return HR_INVALIDARG; }
        let f = unsafe { &*format };
        if f.cfFormat == self.cf && f.tymed & TY_HGLOBAL_NUM != 0 { HR_OK } else { HR_FORMAT }
    }
    fn GetCanonicalFormatEtc(&self, _input: *const FORMATETC, _output: *mut FORMATETC) -> HRESULT { HR_NOTIMPL }
    fn SetData(&self, _format: *const FORMATETC, _medium: *const STGMEDIUM, _release: BOOL) -> WinResult<()> { Err(HR_NOTIMPL.into()) }
    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        if direction != 1 { return Err(HR_NOTIMPL.into()); }
        Ok(Formats { cf: self.cf, idx: Cell::new(0) }.into())
    }
    fn DAdvise(&self, _format: *const FORMATETC, _flags: u32, _sink: Ref<IAdviseSink>) -> WinResult<u32> { Err(HR_NOADVISE.into()) }
    fn DUnadvise(&self, _connection: u32) -> WinResult<()> { Err(HR_NOTIMPL.into()) }
    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> { Err(HR_NOADVISE.into()) }
}

#[implement(IEnumFORMATETC)]
struct Formats {
    cf: u16,
    idx: Cell<usize>,
}

impl IEnumFORMATETC_Impl for Formats_Impl {
    fn Next(&self, celt: u32, formats: *mut FORMATETC, fetched: *mut u32) -> HRESULT {
        if self.idx.get() == 0 && celt >= 1 {
            if !formats.is_null() { unsafe { *formats = fmt_for(self.cf) }; }
            self.idx.set(1);
            if !fetched.is_null() { unsafe { *fetched = 1 }; }
            HR_OK
        } else {
            if !fetched.is_null() { unsafe { *fetched = 0 }; }
            HR_FALSE
        }
    }
    fn Skip(&self, celt: u32) -> WinResult<()> {
        self.idx.set(self.idx.get() + celt as usize);
        if self.idx.get() <= 1 { Ok(()) } else { Err(HR_FALSE.into()) }
    }
    fn Reset(&self) -> WinResult<()> { self.idx.set(0); Ok(()) }
    fn Clone(&self) -> WinResult<IEnumFORMATETC> {
        Ok(Formats { cf: self.cf, idx: Cell::new(self.idx.get()) }.into())
    }
}

fn run_drag(data: IDataObject) -> Result<bool> {
    // Idempotent: returns S_FALSE when already STA; changed-mode is non-fatal here.
    unsafe {
        let _ = OleInitialize(None);
    }
    let source: IDropSource = SourceObj.into();
    let mut chosen = DROPEFFECT(1);
    let hr = unsafe { DoDragDrop(&data, &source, DROPEFFECT(1) | DROPEFFECT(2), &mut chosen) };
    if hr == HR_DROP || hr == HR_OK { Ok(chosen.0 != 0) } else if hr == HR_CANCEL { Ok(false) } else {
        Err(windows::core::Error::from(hr)).context("DoDragDrop failed")
    }
}

pub fn start_drag_files(paths: &[PathBuf]) -> Result<bool> {
    if paths.is_empty() { return Ok(false); }
    run_drag(DataObj { cf: CF_HDROP_NUM, bytes: build_hdrop_bytes(paths) }.into())
}

pub fn start_drag_text(text: &str) -> Result<bool> {
    if text.is_empty() { return Ok(false); }
    run_drag(DataObj { cf: CF_UNICODETEXT_NUM, bytes: text_bytes(text) }.into())
}

/// Watches for Windows' system drag preview window (`SysDragImage`) using an
/// out-of-context `SetWinEventHook` (ported from MIT-licensed `Regncreative/Wedge`,
/// zero mouse/keyboard hooks, zero polling when idle). Calls `on_change(true)`
/// the moment a file/object drag starts anywhere in Windows and `on_change(false)`
/// when it ends.
pub fn start_global_drag_watch<F>(on_change: F)
where
    F: Fn(bool) + Send + Sync + 'static,
{
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::time::Duration;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
        GetClassNameW, GetMessageW, IsWindow, IsWindowVisible, MSG, OBJID_WINDOW,
        TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    };

    static CALLBACK: OnceLock<Box<dyn Fn(bool) + Send + Sync>> = OnceLock::new();
    static ACTIVE_DRAG_HWND: AtomicIsize = AtomicIsize::new(0);

    if CALLBACK.set(Box::new(on_change)).is_err() {
        return;
    }

    fn fire(active: bool) {
        if let Some(cb) = CALLBACK.get() {
            cb(active);
        }
    }

    unsafe extern "system" fn on_win_event(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        if id_object != OBJID_WINDOW.0 || hwnd.0.is_null() {
            return;
        }
        let raw = hwnd.0 as isize;
        if event == EVENT_OBJECT_SHOW {
            let mut buf = [0u16; 64];
            let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
            let cls = String::from_utf16_lossy(&buf[..n]);
            if cls == "SysDragImage" && ACTIVE_DRAG_HWND.swap(raw, Ordering::SeqCst) != raw {
                fire(true);
            }
        } else if (event == EVENT_OBJECT_HIDE || event == EVENT_OBJECT_DESTROY)
            && ACTIVE_DRAG_HWND
                .compare_exchange(raw, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            fire(false);
        }
    }

    let _ = std::thread::Builder::new()
        .name("winova-drag-watch".into())
        .spawn(|| unsafe {
            let hook = SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_HIDE,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if hook.is_invalid() {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });

    // Safety net: if a `SysDragImage` vanishes without emitting hide/destroy,
    // end the drag cleanly within 350 ms.
    let _ = std::thread::Builder::new()
        .name("winova-drag-guard".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_millis(350));
            let raw = ACTIVE_DRAG_HWND.load(Ordering::SeqCst);
            if raw == 0 {
                continue;
            }
            let hwnd = HWND(raw as *mut _);
            let gone = unsafe { !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() };
            if gone
                && ACTIVE_DRAG_HWND
                    .compare_exchange(raw, 0, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                fire(false);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdrop_roundtrip_unicode_paths() {
        let paths = vec![PathBuf::from(r"C:\a b\文件 1.txt"), PathBuf::from("D:\\图片\\截图.png")];
        let raw = build_hdrop_bytes(&paths);
        assert_eq!(parse_hdrop_bytes(&raw).unwrap(), paths);
    }

    #[test]
    fn hdrop_rejects_invalid_headers() {
        assert!(parse_hdrop_bytes(&[0u8; 8]).is_err());
        assert!(parse_hdrop_bytes(&[0u8; 32]).is_err());
        assert_eq!(parse_hdrop_bytes(&build_hdrop_bytes(&[])).unwrap(), Vec::<PathBuf>::new());
    }
}
