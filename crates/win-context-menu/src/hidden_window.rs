//! Owner window for shell context menus.
//!
//! A `TrackPopupMenu` needs an owner that (a) is the foreground window, so the
//! popup captures the mouse and can be dismissed by clicking elsewhere, and
//! (b) forwards `WM_INITMENUPOPUP` / `WM_DRAWITEM` / `WM_MEASUREITEM` /
//! `WM_MENUCHAR` to `IContextMenu2::HandleMenuMsg` /
//! `IContextMenu3::HandleMenuMsg2`, without which owner-drawn submenus stay
//! blank.
//!
//! Two details decide between a menu that dismisses and one that never does:
//!
//! * The window must be **visible**. `SetForegroundWindow` refuses an
//!   invisible window, and a menu whose owner never became foreground cannot
//!   capture the mouse — clicking outside goes to whatever is underneath and
//!   the popup stays up. It is shown at 1x1 with alpha zero: real, but not
//!   visible.
//! * The window must be **long-lived**. A freshly created window has no
//!   foreground history, so Windows denies it the foreground every time. One
//!   window per thread, reused by every menu, keeps the entitlement.

use std::cell::Cell;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{IContextMenu2, IContextMenu3};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::error::{Error, Result};

static REGISTER_CLASS: Once = Once::new();

thread_local! {
    /// Owner window for this thread, created on first use and then kept.
    static OWNER: Cell<isize> = const { Cell::new(0) };
}

fn class_name() -> windows::core::PCWSTR {
    static CLASS_NAME_WIDE: std::sync::LazyLock<Vec<u16>> = std::sync::LazyLock::new(|| {
        "WinContextMenuOwner"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    });
    windows::core::PCWSTR(CLASS_NAME_WIDE.as_ptr())
}

/// Data stored in `GWLP_USERDATA` for the owner window.
struct WndProcData {
    ctx_menu2: Option<IContextMenu2>,
    ctx_menu3: Option<IContextMenu3>,
}

/// Handle to the per-thread owner window.
pub(crate) struct HiddenWindow {
    pub hwnd: HWND,
}

impl HiddenWindow {
    pub fn new() -> Result<Self> {
        Ok(Self {
            hwnd: owner_hwnd()?,
        })
    }

    /// Store `IContextMenu2`/`IContextMenu3` so the window procedure can
    /// forward submenu messages. Replaces (and frees) any previous pair.
    pub fn set_context_menu_handlers(
        &self,
        ctx2: Option<IContextMenu2>,
        ctx3: Option<IContextMenu3>,
    ) {
        self.clear_context_menu_handlers();
        let data = Box::new(WndProcData {
            ctx_menu2: ctx2,
            ctx_menu3: ctx3,
        });
        // SAFETY: Our own window. The box is reclaimed by
        // `clear_context_menu_handlers` on the next menu.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
        }
    }

    fn clear_context_menu_handlers(&self) {
        // SAFETY: Reads back the pointer this thread stored; it is reclaimed
        // before being zeroed, so it cannot be freed twice.
        let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) };
        if ptr != 0 {
            // SAFETY: `ptr` came from `Box::into_raw` above, on this thread.
            unsafe {
                let _ = Box::from_raw(ptr as *mut WndProcData);
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            }
        }
    }
}

/// Returns the thread's owner window, creating it on first use.
fn owner_hwnd() -> Result<HWND> {
    OWNER.with(|cell| {
        let existing = cell.get();
        if existing != 0 {
            return Ok(HWND(existing as *mut _));
        }
        let hwnd = create_owner()?;
        cell.set(hwnd.0 as isize);
        Ok(hwnd)
    })
}

fn create_owner() -> Result<HWND> {
    let cn = class_name();

    REGISTER_CLASS.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(owner_wnd_proc),
            lpszClassName: cn,
            ..Default::default()
        };
        // SAFETY: A valid WNDCLASSEXW, registered exactly once per process.
        unsafe {
            RegisterClassExW(&wc);
        }
    });

    // SAFETY: Creating a 1x1 popup with our registered class. `TOOLWINDOW`
    // keeps it out of the taskbar and Alt+Tab.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            cn,
            windows::core::PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .map_err(Error::CreateWindow)?
    };

    // SAFETY: Our own window; property changes only.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }

    Ok(hwnd)
}

/// Forwards owner-draw and submenu messages to the live context menu.
///
/// # Safety
///
/// Called by the system message loop. `GWLP_USERDATA` is either 0 or a pointer
/// this thread stored in `set_context_menu_handlers`.
unsafe extern "system" fn owner_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        // SAFETY: Read-only use of a pointer this thread owns.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        if ptr != 0 {
            // SAFETY: `ptr` is a live `WndProcData` allocated above.
            let data = unsafe { &*(ptr as *const WndProcData) };

            // `IContextMenu3` also covers `WM_MENUCHAR`.
            if let Some(ctx3) = &data.ctx_menu3 {
                let mut result = LRESULT(0);
                // SAFETY: COM call on an interface from a successful
                // `QueryInterface` earlier.
                if unsafe { ctx3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) }.is_ok() {
                    return result;
                }
            }

            if let Some(ctx2) = &data.ctx_menu2 {
                // SAFETY: As above.
                if unsafe { ctx2.HandleMenuMsg(msg, wparam, lparam) }.is_ok() {
                    return LRESULT(0);
                }
            }
        }
    }

    // SAFETY: Default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
