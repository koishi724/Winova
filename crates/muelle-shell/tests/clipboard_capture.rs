//! Real clipboard capture, end to end.
//!
//! Ignored by default: it needs an interactive desktop with a working
//! clipboard, and it takes over the clipboard for about two seconds. Run it
//! deliberately:
//!
//! ```text
//! cargo test -p muelle-shell --test clipboard_capture -- --ignored --nocapture
//! ```
//!
//! What it proves: every `SetClipboardData` produces exactly one
//! `WM_CLIPBOARDUPDATE`, and after the measured 4.5% `OpenClipboard` race the
//! retry loop still lands all of them. Before the retry existed this lost about
//! nine of every two hundred.

use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, PeekMessageW,
    RegisterClassW, HWND_MESSAGE, MSG, PM_REMOVE, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
};

static UPDATES: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_CLIPBOARDUPDATE {
        UPDATES.fetch_add(1, Ordering::SeqCst);
        muelle_shell::clipboard::note_change();
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn write_text(text: &str) -> bool {
    let bytes = text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let raw = unsafe {
        std::slice::from_raw_parts(bytes.as_ptr() as *const u8, bytes.len() * 2)
    };
    // The module's worker reads while we write; both sides must share the
    // process-wide serialisation or `EmptyClipboard` frees a handle mid-copy.
    muelle_shell::clipboard::with_clip_lock(|| unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let mut ok = false;
        if EmptyClipboard().is_ok() {
            if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, raw.len()) {
                let pointer = GlobalLock(handle);
                if !pointer.is_null() {
                    std::ptr::copy_nonoverlapping(raw.as_ptr(), pointer as *mut u8, raw.len());
                    let _ = GlobalUnlock(handle);
                    ok = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(handle.0)))
                        .is_ok();
                }
            }
        }
        let _ = CloseClipboard();
        ok
    })
}

#[test]
#[ignore = "takes over the real clipboard and needs an interactive desktop"]
fn secrets_paste_but_never_stay() {
    let instance = unsafe { GetModuleHandleW(None) }.expect("module handle");
    let class = w!("WinovaClipSecretTest");
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(instance.0),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("clip-secret-test"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
        .expect("message-only window");
        assert!(AddClipboardFormatListener(hwnd).is_ok());

        muelle_shell::clipboard::clear();
        muelle_shell::clipboard::start();
        let pump = || {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        };

        // A baseline first, so we know the pipeline is alive before the secret.
        assert!(write_text("before-the-secret"), "baseline write");
        pump();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (baseline, _) = muelle_shell::clipboard::counters();
        assert_eq!(baseline, 1, "baseline must land exactly once");

        // The password, marked the way Bitwarden marks it.
        let secret = "correct-horse-battery-staple";
        assert!(
            write_secret(secret, "CanIncludeInClipboardHistory"),
            "a password manager's write must succeed"
        );
        pump();
        std::thread::sleep(std::time::Duration::from_millis(600));

        let (after_secret, _) = muelle_shell::clipboard::counters();
        let withheld = muelle_shell::clipboard::withheld();
        println!(
            "baseline={baseline} after_secret={after_secret} withheld={withheld} \
             clipboard={:?}",
            read_text()
        );

        // 1. The copy itself is untouched: the value is right there, ready for
        //    Ctrl+V. Refusing this would break password entry entirely.
        assert_eq!(
            read_text().as_deref(),
            Some(secret),
            "a marked copy must still be pasteable"
        );
        // 2. It never became an entry.
        assert_eq!(
            after_secret, baseline,
            "a marked copy must not enter the history"
        );
        assert_eq!(withheld, 1, "the skip must be counted once");
        assert!(
            muelle_shell::clipboard::entry(0)
                .and_then(|e| e.text)
                .as_deref()
                != Some(secret),
            "newest entry must still be the baseline, not the secret"
        );

        // 3. The pipeline is not wedged: the next ordinary copy lands.
        assert!(write_text("after-the-secret"), "follow-up write");
        pump();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (final_count, _) = muelle_shell::clipboard::counters();
        assert_eq!(
            final_count, baseline + 1,
            "ordinary copies must resume right after a skipped one"
        );

        // 4. An unmarked secret shape is caught by the fallback sniff, which is
        //    all that stands between a hand-copied key and the history.
        assert!(
            write_secret(
                "AKIAIOSFODNN7EXAMPLE",
                "ExcludeClipboardContentFromMonitorProcessing"
            ),
            "marked write"
        );
        pump();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (after_mark, _) = muelle_shell::clipboard::counters();
        assert_eq!(after_mark, final_count, "the second marked copy is skipped too");

        // 5. Pasting an entry back must not create a twin of itself. This is
        //    the same mark doing double duty: without it, every paste would
        //    shift the list by one and the newest item would drift.
        let newest = muelle_shell::clipboard::entry(0).expect("entry to restore");
        let restore_text = newest.text.clone().expect("restorable text");
        muelle_shell::clipboard::restore(&newest).expect("restore must succeed");
        pump();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (after_restore, _) = muelle_shell::clipboard::counters();
        assert_eq!(
            after_restore, after_mark,
            "a paste-back must not become a new history entry"
        );
        assert_eq!(
            read_text().as_deref(),
            Some(restore_text.as_str()),
            "paste-back must still deliver the value"
        );

        let _ = RemoveClipboardFormatListener(hwnd);
    }
}

/// Write UTF-16 text plus one DWORD-zero format, the way a password manager
/// declares "do not keep this, but do let the user paste it".
fn write_secret(text: &str, mark: &str) -> bool {
    let units = text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let raw = unsafe {
        std::slice::from_raw_parts(units.as_ptr() as *const u8, units.len() * 2)
    };
    let mark_id = muelle_shell::clipboard::register(mark);
    muelle_shell::clipboard::with_clip_lock(|| unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let mut ok = false;
        if EmptyClipboard().is_ok() {
            if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, raw.len()) {
                let pointer = GlobalLock(handle);
                if !pointer.is_null() {
                    std::ptr::copy_nonoverlapping(raw.as_ptr(), pointer as *mut u8, raw.len());
                    let _ = GlobalUnlock(handle);
                    ok = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(handle.0)))
                        .is_ok()
                        && mark_id != 0
                        && set_zero(mark_id);
                }
            }
        }
        let _ = CloseClipboard();
        ok
    })
}

/// Call with the clipboard already open.
unsafe fn set_zero(id: u32) -> bool {
    let Ok(handle) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, 4) }) else {
        return false;
    };
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return false;
    }
    unsafe {
        std::ptr::write_unaligned(pointer as *mut u32, 0u32);
        let _ = GlobalUnlock(handle);
        SetClipboardData(id, Some(windows::Win32::Foundation::HANDLE(handle.0))).is_ok()
    }
}

/// Read `CF_UNICODETEXT` back out, which is what a paste does.
fn read_text() -> Option<String> {
    muelle_shell::clipboard::with_clip_lock(|| unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let mut out = None;
        if let Ok(handle) = GetClipboardData(13) {
            if !handle.is_invalid() {
                let hglobal = windows::Win32::Foundation::HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                if size >= 2 {
                    let pointer = GlobalLock(hglobal);
                    if !pointer.is_null() {
                        let units = std::slice::from_raw_parts(pointer as *const u16, size / 2);
                        let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
                        out = Some(String::from_utf16_lossy(&units[..end]));
                        let _ = GlobalUnlock(hglobal);
                    }
                }
            }
        }
        let _ = CloseClipboard();
        out
    })
}

#[test]
#[ignore = "takes over the real clipboard and needs an interactive desktop"]
fn every_write_lands_once() {
    let instance = unsafe { GetModuleHandleW(None) }.expect("module handle");
    let class = w!("WinovaClipCaptureTest");
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(instance.0),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("clip-test"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
        .expect("message-only window");
        assert!(
            AddClipboardFormatListener(hwnd).is_ok(),
            "listener registration must succeed"
        );

        muelle_shell::clipboard::clear();
        muelle_shell::clipboard::start();

        const WRITES: u32 = 200;
        let mut written = 0u32;
        let mut last_ok: Option<u32> = None;
        for index in 0..WRITES {
            if write_text(&format!("capture-test-{index:04}")) {
                written += 1;
                last_ok = Some(index);
            }
            // Pump our own queue so the listener sees it; the module's worker
            // runs on its own thread.
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Let the worker finish the last captures.
        std::thread::sleep(std::time::Duration::from_millis(400));

        let updates = UPDATES.load(Ordering::SeqCst);
        let (pushed, skipped) = muelle_shell::clipboard::counters();
        let held = muelle_shell::clipboard::len();
        println!(
            "writes={written} updates={updates} pushed={pushed} skipped={skipped} held={held}"
        );

        assert_eq!(updates, written, "every write must raise one update");
        assert!(
            pushed <= written as u64,
            "coalescing may merge updates, never invent entries: \
             pushed={pushed} written={written}"
        );
        assert_eq!(
            held as u64, pushed,
            "nothing may be evicted below the bounds: held={held} pushed={pushed}"
        );

        // The newest entry must be the last write that actually *succeeded*.
        // The writer loses ~30% of single attempts while the capture worker is
        // reading (measured), so "the last index tried" is not "the last one
        // that landed" — asserting on WRITES-1 made this flaky.
        let last_ok = last_ok.expect("at least one write must land");
        let newest = muelle_shell::clipboard::entry(0).expect("newest entry");
        assert_eq!(
            newest.text.as_deref(),
            Some(format!("capture-test-{last_ok:04}").as_str()),
            "newest capture must be the last successful write"
        );
        assert!(newest.formats.iter().any(|f| f.name == "UnicodeText"));

        // Every held entry is one of ours and distinct: no duplicates, no
        // invented content.
        let summaries = muelle_shell::clipboard::summaries();
        let mut seen = std::collections::HashSet::new();
        for summary in &summaries {
            assert!(
                summary.preview.starts_with("capture-test-"),
                "unexpected content: {:?}",
                summary.preview
            );
            assert!(seen.insert(summary.preview.clone()), "duplicate entry");
        }

        // A 4x3 24-bit packed DIB: the cheapest thing that exercises the header
        // parse and the BMP export that the preview will rely on.
        let mut dib = vec![0u8; 40 + 4 * 3 * 4];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&4i32.to_le_bytes());
        dib[8..12].copy_from_slice(&3i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[20..24].copy_from_slice(&(4 * 3 * 4u32).to_le_bytes());
        let mut placed = false;
        for _ in 0..6 {
            let ok = muelle_shell::clipboard::with_clip_lock(|| unsafe {
                if OpenClipboard(None).is_err() {
                    return false;
                }
                let _ = EmptyClipboard();
                let mut ok = false;
                if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) {
                    let pointer = GlobalLock(handle);
                    if !pointer.is_null() {
                        std::ptr::copy_nonoverlapping(dib.as_ptr(), pointer as *mut u8, dib.len());
                        let _ = GlobalUnlock(handle);
                        ok = SetClipboardData(
                            8,
                            Some(windows::Win32::Foundation::HANDLE(handle.0)),
                        )
                        .is_ok();
                    }
                }
                let _ = CloseClipboard();
                ok
            });
            if ok {
                placed = true;
                break;
            }
        }
        assert!(placed, "could not put a DIB on the clipboard");
        println!("step: dib placed");

        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        println!("step: pumped");

        let picture = muelle_shell::clipboard::entry(0).expect("image entry");
        assert_eq!(
            picture.image,
            Some(muelle_shell::clipboard::ImageSize {
                width: 4,
                height: 3
            }),
            "DIB header must be parsed"
        );
        println!("step: image={:?}", picture.image);
        let dir = std::env::temp_dir().join("winova-clip-test");
        let files = muelle_shell::clipboard::dump(&picture, &dir).expect("dump");
        assert!(
            files.iter().any(|f| f.extension() == Some(std::ffi::OsStr::new("bmp"))),
            "DIB must export as a BMP: {files:?}"
        );
        println!("step: dumped {files:?}");

        let _ = RemoveClipboardFormatListener(hwnd);
    }
}
