//! Keeping the listing honest while something else is changing the folder.
//!
//! Explorer refreshes as soon as a file lands; a browser that only updates on
//! F5 is wrong the moment anything writes to the folder — which, for Downloads
//! or a sync folder, is constantly. This watches the live folder with
//! overlapped `ReadDirectoryChangesW` and tells the browser to re-read, with a
//! short throttle so copying a hundred files is one refresh and not a hundred.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, GetLastError, HANDLE, HWND, LPARAM, WAIT_OBJECT_0,
            WPARAM,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects},
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::HSTRING,
};

/// The message the browser's window receives when the folder changed.
pub const CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 62;

/// Diagnostics go to a file: a GUI subsystem loses `eprintln!`.
pub fn log(line: &str) {
    if std::env::var_os("WINOVA_FM_DUMP").is_none() {
        return;
    }
    use std::io::Write;
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = std::path::PathBuf::from(base).join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("watch.log"))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// One live watch.
///
/// Uses overlapped I/O + an explicit manual-reset `stop_event` so `Drop` wakes
/// the worker deterministically (zero race window where `CancelSynchronousIo`
/// misses a read and permanently leaks the directory handle).
pub struct Watch {
    stop: Arc<AtomicBool>,
    stop_event: usize,
    worker: Option<thread::JoinHandle<()>>,
}

impl Watch {
    /// Starts watching `folder`; any change posts `CHANGED` to `hwnd`.
    pub fn start(hwnd: HWND, folder: &Path) -> Option<Self> {
        let wide = HSTRING::from(folder.as_os_str());
        // SAFETY: the path outlives the call; handles are closed on error or in
        // the worker / `Drop`.
        let handle = unsafe {
            CreateFileW(
                &wide,
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|error| {
            log(&format!("no se pudo abrir {}: {error}", folder.display()));
            error
        })
        .ok()?;
        let Ok(stop_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        };
        let Ok(io_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe {
                let _ = CloseHandle(stop_event);
                let _ = CloseHandle(handle);
            }
            return None;
        };
        log(&format!("vigilando {}", folder.display()));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let target = hwnd.0 as usize;
        let directory = handle.0 as usize;
        let stop_ev_raw = stop_event.0 as usize;
        let io_ev_raw = io_event.0 as usize;
        let worker = thread::spawn(move || {
            let handle = HANDLE(directory as *mut core::ffi::c_void);
            let stop_ev = HANDLE(stop_ev_raw as *mut core::ffi::c_void);
            let io_ev = HANDLE(io_ev_raw as *mut core::ffi::c_void);
            // DWORD-aligned buffer as required by `FILE_NOTIFY_INFORMATION`.
            let mut buffer = [0u32; 2048];
            let byte_len = (buffer.len() * size_of::<u32>()) as u32;
            while !flag.load(Ordering::Acquire) {
                let mut overlapped = OVERLAPPED {
                    hEvent: io_ev,
                    ..Default::default()
                };
                // SAFETY: `buffer` and `overlapped` stay alive until the I/O
                // completes or is explicitly cancelled + drained below.
                unsafe {
                    let _ = ResetEvent(io_ev);
                }
                let started = unsafe {
                    ReadDirectoryChangesW(
                        handle,
                        buffer.as_mut_ptr().cast(),
                        byte_len,
                        false,
                        FILE_NOTIFY_CHANGE_FILE_NAME
                            | FILE_NOTIFY_CHANGE_DIR_NAME
                            | FILE_NOTIFY_CHANGE_SIZE
                            | FILE_NOTIFY_CHANGE_LAST_WRITE,
                        None,
                        Some(&mut overlapped),
                        None,
                    )
                };
                if started.is_err() && unsafe { GetLastError() } != ERROR_IO_PENDING {
                    break;
                }
                let wait = unsafe { WaitForMultipleObjects(&[io_ev, stop_ev], false, INFINITE) };
                if wait != WAIT_OBJECT_0 {
                    unsafe {
                        let _ = CancelIoEx(handle, Some(&overlapped));
                        let mut dummy = 0u32;
                        let _ = GetOverlappedResult(handle, &overlapped, &mut dummy, true);
                    }
                    break;
                }
                let mut returned = 0u32;
                let done = unsafe { GetOverlappedResult(handle, &overlapped, &mut returned, false) };
                if done.is_err() || flag.load(Ordering::Acquire) {
                    break;
                }
                if returned == 0 {
                    continue;
                }
                // SAFETY: posting to a destroyed HWND is a safe no-op.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut core::ffi::c_void)),
                        CHANGED,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            // SAFETY: this thread owns `handle` and `io_ev`; `Watch::drop`
            // joins this thread before closing `stop_ev`.
            unsafe {
                let _ = CloseHandle(handle);
                let _ = CloseHandle(io_ev);
            }
        });
        Some(Self {
            stop,
            stop_event: stop_ev_raw,
            worker: Some(worker),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let stop_ev = HANDLE(self.stop_event as *mut core::ffi::c_void);
        // SAFETY: Setting `stop_event` wakes `WaitForMultipleObjects` immediately;
        // joining ensures the worker finishes `CancelIoEx` + `CloseHandle(dir)`
        // before we close `stop_event`.
        unsafe {
            let _ = SetEvent(stop_ev);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        unsafe {
            let _ = CloseHandle(stop_ev);
        }
    }
}
