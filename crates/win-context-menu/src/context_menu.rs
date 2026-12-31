//! Core context-menu builder: query, display, and enumerate shell menus.
//!
//! The [`ContextMenu`] builder wraps the Win32 `IContextMenu` / `HMENU`
//! lifecycle: obtain the interface from `IShellFolder`, call
//! `QueryContextMenu` to populate an `HMENU`, optionally show it with
//! `TrackPopupMenu`, and finally invoke or inspect the result.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, GCS_VERBA, IContextMenu, IContextMenu2,
    IContextMenu3,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PSTR};

use crate::error::{Error, Result};
use crate::hidden_window::HiddenWindow;
use crate::invoke::invoke_command;
use crate::menu_items::{InvokeParams, MenuItem, SelectedItem};
use crate::shell_item::ShellItems;

/// First command ID passed to `QueryContextMenu`. IDs in the range
/// `[ID_FIRST, ID_LAST]` belong to our menu.
const ID_FIRST: u32 = 1;
/// Last command ID.
const ID_LAST: u32 = 0x7FFF;

/// Builder for displaying a Windows Explorer context menu.
///
/// Create one via [`ContextMenu::new`], optionally configure it with
/// [`extended`](ContextMenu::extended) or [`owner`](ContextMenu::owner), then
/// call [`show`](ContextMenu::show) / [`show_at`](ContextMenu::show_at) to
/// display the menu, or [`enumerate`](ContextMenu::enumerate) to list items
/// without showing anything.
///
/// # Example
///
/// ```no_run
/// use win_context_menu::{init_com, ContextMenu, ShellItems};
///
/// let _com = init_com()?;
/// let items = ShellItems::from_path(r"C:\Windows\notepad.exe")?;
/// let selected = ContextMenu::new(items)?.extended(true).show()?;
/// if let Some(sel) = selected {
///     sel.execute()?;
/// }
/// # Ok::<(), win_context_menu::Error>(())
/// ```
pub struct ContextMenu {
    items: ShellItems,
    extended: bool,
    owner_hwnd: Option<isize>,
}

impl ContextMenu {
    /// Create a new context menu builder for the given shell items.
    pub fn new(items: ShellItems) -> Result<Self> {
        Ok(Self {
            items,
            extended: false,
            owner_hwnd: None,
        })
    }

    /// Enable extended verbs (equivalent to Shift+right-click).
    ///
    /// Extended menus expose additional items like "Copy as path" or "Open
    /// PowerShell window here" that are normally hidden.
    pub fn extended(mut self, yes: bool) -> Self {
        self.extended = yes;
        self
    }

    /// Set an explicit owner window handle (as a raw `isize` / `HWND`).
    ///
    /// If not set, a hidden helper window is created automatically. Set this
    /// when embedding the menu in an existing GUI application (e.g., Electron
    /// or a native Win32 app) so the menu is owned by your main window.
    pub fn owner(mut self, hwnd: isize) -> Self {
        self.owner_hwnd = Some(hwnd);
        self
    }

    /// Show the context menu at the specified screen coordinates.
    ///
    /// Returns `Ok(Some(item))` if the user selected an item, or `Ok(None)` if
    /// the menu was dismissed without a selection.
    pub fn show_at(self, x: i32, y: i32) -> Result<Option<SelectedItem>> {
        let hidden_window = HiddenWindow::new()?;
        let hwnd = if let Some(h) = self.owner_hwnd {
            HWND(h as *mut _)
        } else {
            hidden_window.hwnd
        };

        let ctx_menu = self.get_context_menu_with_hwnd(hwnd)?;

        // SAFETY: `CreatePopupMenu` allocates a new empty HMENU. Cannot fail
        // in practice, but we propagate the error anyway.
        let hmenu = unsafe { CreatePopupMenu().map_err(Error::Windows)? };

        let flags = self.query_flags();
        let query_started = std::time::Instant::now();
        // SAFETY: `ctx_menu` is a valid IContextMenu obtained from the shell.
        // `hmenu` is a valid empty menu handle. `ID_FIRST`..`ID_LAST` defines
        // the range of command IDs the shell may assign.
        unsafe {
            ctx_menu
                .QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags)
                .ok()
                .map_err(Error::QueryContextMenu)?;
        }

        if std::env::var_os("WINOVA_MENU_TRACE").is_some() {
            eprintln!("[menu-trace] show: query={:?}", query_started.elapsed());
        }

        // Query for IContextMenu2/3 for owner-drawn submenu support.
        let ctx2: Option<IContextMenu2> = ctx_menu.cast().ok();
        let ctx3: Option<IContextMenu3> = ctx_menu.cast().ok();

        hidden_window.set_context_menu_handlers(ctx2, ctx3);

        // The popup only captures the mouse while its owner is the foreground
        // window; without that capture, clicking outside cannot dismiss it and
        // it stays up until an item is picked. A shell replacement never has
        // the foreground — every click on the desktop goes to the wallpaper or
        // to Explorer — so `SetForegroundWindow` alone is routinely denied.
        // Attaching to the foreground thread's input queue is the documented
        // way to take it anyway.
        // SAFETY: All handles are owned by this process or validated by the
        // system; the attachment is undone before returning.
        unsafe {
            force_foreground(hwnd);
        }

        // SAFETY: `TrackPopupMenu` shows a modal popup menu. `TPM_RETURNCMD`
        // means the selected command ID is returned directly instead of being
        // posted as a message. The return value is 0 if nothing was selected.
        let cmd = unsafe {
            TrackPopupMenu(
                hmenu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                x,
                y,
                None,
                hidden_window.hwnd,
                None,
            )
        };

        let selected = if cmd.as_bool() {
            let command_id = cmd.0 as u32;
            let item = get_menu_item_info_for_id(&ctx_menu, hmenu, command_id)?;
            let ctx_menu_clone = ctx_menu.clone();
            let hwnd_val = hwnd;
            Some(SelectedItem {
                menu_item: item,
                command_id,
                invoker: Some(Box::new(move |params: Option<InvokeParams>| {
                    invoke_command(&ctx_menu_clone, command_id - ID_FIRST, hwnd_val, params)
                })),
                _hidden_window: Some(hidden_window),
            })
        } else {
            None
        };

        // SAFETY: `hmenu` is a valid menu handle we created above.
        unsafe {
            let _ = DestroyMenu(hmenu);
        }

        Ok(selected)
    }

    /// Show the context menu at the current cursor position.
    ///
    /// Convenience wrapper around [`show_at`](ContextMenu::show_at).
    pub fn show(self) -> Result<Option<SelectedItem>> {
        let mut point = windows::Win32::Foundation::POINT::default();
        // SAFETY: `GetCursorPos` writes the current cursor position into the
        // provided POINT struct.
        unsafe {
            let _ = GetCursorPos(&mut point);
        }
        self.show_at(point.x, point.y)
    }

    /// Enumerate all menu items without showing the menu.
    ///
    /// Returns a flat list of [`MenuItem`] structs (submenus are nested inside
    /// the `submenu` field). Useful for building custom UIs or for testing.
    pub fn enumerate(&self) -> Result<Vec<MenuItem>> {
        let trace = std::env::var_os("WINOVA_MENU_TRACE").is_some();
        let started = std::time::Instant::now();

        let hidden_window = HiddenWindow::new()?;
        let ctx_menu = self.get_context_menu_with_hwnd(hidden_window.hwnd)?;
        let after_get = started.elapsed();

        // SAFETY: `CreatePopupMenu` allocates a new empty HMENU.
        let hmenu = unsafe { CreatePopupMenu().map_err(Error::Windows)? };

        let flags = self.query_flags();
        // SAFETY: Same as in `show_at`.
        unsafe {
            ctx_menu
                .QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags)
                .ok()
                .map_err(Error::QueryContextMenu)?;
        }
        let after_query = started.elapsed();

        // For background menus the folder itself is the owner of the menu.
        let items = enumerate_menu(&ctx_menu, hmenu)?;
        let after_walk = started.elapsed();

        if trace {
            eprintln!(
                "[menu-trace] get-menu={:?} query={:?} walk={:?} total={:?} top-level={}",
                after_get,
                after_query - after_get,
                after_walk - after_query,
                after_walk,
                items.len()
            );
        }

        // SAFETY: `hmenu` is a valid menu handle we created above.
        unsafe {
            let _ = DestroyMenu(hmenu);
        }

        Ok(items)
    }

    /// Invoke a shell verb directly without showing the menu.
    ///
    /// This is useful for programmatically executing commands like "copy", "cut",
    /// or "paste" in response to keyboard shortcuts.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use win_context_menu::{init_com, ContextMenu, ShellItems};
    ///
    /// let _com = init_com()?;
    /// let items = ShellItems::from_path(r"C:\some\file.txt")?;
    /// ContextMenu::new(items)?.invoke_verb("copy")?;
    /// # Ok::<(), win_context_menu::Error>(())
    /// ```
    pub fn invoke_verb(&self, verb: &str) -> Result<()> {
        let hidden_window = HiddenWindow::new()?;
        let hwnd = if let Some(h) = self.owner_hwnd {
            HWND(h as *mut _)
        } else {
            hidden_window.hwnd
        };

        let ctx_menu = self.get_context_menu_with_hwnd(hwnd)?;

        // QueryContextMenu is required before InvokeCommand — the shell handler
        // needs it to initialise internal state even when we don't show a menu.
        let hmenu = unsafe { CreatePopupMenu().map_err(Error::Windows)? };
        let flags = self.query_flags();
        unsafe {
            ctx_menu
                .QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags)
                .ok()
                .map_err(Error::QueryContextMenu)?;
        }

        let result = crate::invoke::invoke_command_by_verb(&ctx_menu, verb, hwnd);

        unsafe {
            let _ = DestroyMenu(hmenu);
        }

        result
    }

    fn query_flags(&self) -> u32 {
        let mut flags = CMF_NORMAL;
        if !self.items.is_background {
            flags |= CMF_EXPLORE;
        }
        if self.extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        flags
    }

    fn get_context_menu_with_hwnd(&self, hwnd: HWND) -> Result<IContextMenu> {
        if self.items.is_background {
            // Background context menu — ask the folder's IShellFolder for the
            // background menu via CreateViewObject.
            // SAFETY: `CreateViewObject` is a COM call on our valid IShellFolder.
            unsafe {
                let menu: IContextMenu = self
                    .items
                    .parent
                    .CreateViewObject(hwnd)
                    .map_err(Error::GetContextMenu)?;
                Ok(menu)
            }
        } else {
            // Item context menu — ask the parent folder for a UI object that
            // implements IContextMenu for the given child PIDLs.
            let pidl_ptrs: Vec<*const ITEMIDLIST> =
                self.items.child_pidls.iter().map(|p| p.as_ptr()).collect();

            // SAFETY: `GetUIObjectOf` is a COM call on our valid IShellFolder.
            // `pidl_ptrs` contains valid child-relative PIDLs owned by
            // `self.items.child_pidls`.
            unsafe {
                let menu: IContextMenu = self
                    .items
                    .parent
                    .GetUIObjectOf(hwnd, &pidl_ptrs, None)
                    .map_err(Error::GetContextMenu)?;
                Ok(menu)
            }
        }
    }
}

/// A context menu that stays open for a self-drawn menu.
///
/// [`ContextMenu::enumerate`] is a one-shot: it reads the items and lets the
/// interface go. A drawn menu needs the interface afterwards — to fill the
/// submenus the shell builds on demand (`WM_INITMENUPOPUP`) and to execute the
/// chosen command by its menu id.
///
/// The shell interfaces are apartment-bound and the hidden owner window must
/// outlive the commands (a Properties dialog is owned by it), so everything
/// lives here until the menu is dropped.
pub struct LiveMenu {
    ctx_menu: IContextMenu,
    ctx3: Option<IContextMenu3>,
    hmenu: HMENU,
    hwnd: HWND,
    items: Vec<MenuItem>,
    _hidden: HiddenWindow,
}

impl LiveMenu {
    /// Queries the shell for `items` and walks the whole menu, submenus
    /// included. Dynamic submenus ("New", "Send to") are initialised on the
    /// way, as the shell would when the user opens them.
    pub fn open(items: ShellItems, extended: bool) -> Result<Self> {
        let builder = ContextMenu::new(items)?.extended(extended);
        let hidden_window = HiddenWindow::new()?;
        let hwnd = hidden_window.hwnd;
        let ctx_menu = builder.get_context_menu_with_hwnd(hwnd)?;

        // SAFETY: `CreatePopupMenu` allocates a new empty HMENU.
        let hmenu = unsafe { CreatePopupMenu().map_err(Error::Windows)? };
        let flags = builder.query_flags();
        // SAFETY: Same contract as in `show_at`.
        unsafe {
            ctx_menu
                .QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags)
                .ok()
                .map_err(Error::QueryContextMenu)?;
        }

        let ctx3: Option<IContextMenu3> = ctx_menu.cast().ok();
        let mut live = Self {
            ctx_menu,
            ctx3,
            hmenu,
            hwnd,
            items: Vec::new(),
            _hidden: hidden_window,
        };
        live.items = live.walk(hmenu, None)?;
        Ok(live)
    }

    /// The top-level items, with their submenus nested in `submenu`.
    pub fn items(&self) -> &[MenuItem] {
        &self.items
    }

    /// Executes the command behind a menu id, exactly as picking it in the
    /// native menu would.
    pub fn invoke(&self, id: u32, params: Option<InvokeParams>) -> Result<()> {
        if !(ID_FIRST..=ID_LAST).contains(&id) {
            return Err(Error::Windows(
                windows::Win32::Foundation::E_INVALIDARG.into(),
            ));
        }
        invoke_command(&self.ctx_menu, id - ID_FIRST, self.hwnd, params)
    }

    /// Walks one `HMENU`. `position` is this menu's index inside its parent,
    /// which is what `WM_INITMENUPOPUP` wants; `None` for the top level.
    fn walk(&self, hmenu: HMENU, position: Option<usize>) -> Result<Vec<MenuItem>> {
        if let (Some(position), Some(ctx3)) = (position, &self.ctx3) {
            // A submenu the shell fills on demand is empty until it is told
            // the popup is about to open. Without this, "New" and "Send to"
            // would be blank in a drawn menu.
            // SAFETY: Our own HMENU and a live IContextMenu3; the shell only
            // reads the position and writes into the menu.
            let _ = unsafe {
                ctx3.HandleMenuMsg2(
                    WM_INITMENUPOPUP,
                    WPARAM(hmenu.0 as usize),
                    LPARAM(position as isize),
                    None,
                )
            };
        }

        // SAFETY: `GetMenuItemCount` with a valid HMENU.
        let count = unsafe { GetMenuItemCount(Some(hmenu)) };
        if count < 0 {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        for i in 0..count {
            let mut mii = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING,
                ..Default::default()
            };
            // SAFETY: A valid HMENU and a MENUITEMINFOW with its size set.
            unsafe {
                let _ = GetMenuItemInfoW(hmenu, i as u32, true, &mut mii);
            }
            if mii.fType.contains(MFT_SEPARATOR) {
                items.push(MenuItem::separator());
                continue;
            }

            let mut label_buf = vec![0u16; (mii.cch + 1) as usize];
            mii.dwTypeData = windows::core::PWSTR(label_buf.as_mut_ptr());
            mii.cch += 1;
            // SAFETY: `label_buf` is cch + 1 wide chars.
            unsafe {
                let _ = GetMenuItemInfoW(hmenu, i as u32, true, &mut mii);
            }
            let label_raw = String::from_utf16_lossy(&label_buf[..mii.cch as usize]);
            let label = label_raw.replace('&', "");
            let id = mii.wID;
            let command_string = if (ID_FIRST..=ID_LAST).contains(&id) {
                get_verb(&self.ctx_menu, id - ID_FIRST)
            } else {
                None
            };
            let submenu = if mii.hSubMenu.is_invalid() {
                None
            } else {
                Some(self.walk(mii.hSubMenu, Some(i as usize))?)
            };

            items.push(MenuItem {
                id,
                label,
                label_raw,
                command_string,
                is_separator: false,
                is_disabled: mii.fState.contains(MFS_DISABLED),
                is_checked: mii.fState.contains(MFS_CHECKED),
                is_owner_draw: mii.fType.contains(MFT_OWNERDRAW),
                is_default: mii.fState.contains(MFS_DEFAULT),
                submenu,
            });
        }
        Ok(items)
    }
}

impl Drop for LiveMenu {
    fn drop(&mut self) {
        // SAFETY: `hmenu` is the menu we created in `open`.
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

/// Makes `hwnd` the foreground window even when this process is in the
/// background, then neutralises the resulting `WM_NULL` activation message.
///
/// # Safety
///
/// `hwnd` must be a window this process owns. Must be called on the thread
/// that owns `hwnd`.
unsafe fn force_foreground(hwnd: HWND) {
    // SAFETY: Read-only queries; every handle belongs to this process.
    let foreground = unsafe { GetForegroundWindow() };
    let foreground_thread = if foreground.is_invalid() {
        0
    } else {
        unsafe { GetWindowThreadProcessId(foreground, None) }
    };
    let this_thread = unsafe { GetCurrentThreadId() };

    let attached = foreground_thread != 0
        && foreground_thread != this_thread
        // SAFETY: Both thread ids are valid; attaching an already-attached
        // queue simply fails and is treated as "no attachment".
        && unsafe { AttachThreadInput(this_thread, foreground_thread, true).as_bool() };

    // SAFETY: Our own window.
    let taken = unsafe { SetForegroundWindow(hwnd).as_bool() };

    if std::env::var_os("WINOVA_MENU_TRACE").is_some() {
        // SAFETY: Read-only queries.
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        let now = unsafe { GetForegroundWindow() };
        eprintln!(
            "[menu-trace] fg: visible={visible} attach={attached} setfg={taken} owner_is_foreground={}",
            now == hwnd
        );
    }

    if attached {
        // SAFETY: Balances the attachment above.
        unsafe {
            let _ = AttachThreadInput(this_thread, foreground_thread, false);
        }
    }

    // The activation that `SetForegroundWindow` queued would otherwise be
    // consumed by the menu loop as a stray message.
    // SAFETY: Our own window; the message carries no payload.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// Walk every item in an `HMENU` and build a `Vec<MenuItem>`.
fn enumerate_menu(ctx_menu: &IContextMenu, hmenu: HMENU) -> Result<Vec<MenuItem>> {
    // SAFETY: `GetMenuItemCount` with a valid HMENU.
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    if count < 0 {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();

    for i in 0..count {
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING,
            ..Default::default()
        };

        // First call: get the required buffer size for the label string.
        // SAFETY: `GetMenuItemInfoW` with `fByPosition = true` reads info
        // about the i-th item. With `cch = 0` it just returns the string
        // length in `mii.cch`.
        unsafe {
            let _ = GetMenuItemInfoW(hmenu, i as u32, true, &mut mii);
        }

        if mii.fType.contains(MFT_SEPARATOR) {
            items.push(MenuItem::separator());
            continue;
        }

        // Second call: actually read the label text.
        let mut label_buf = vec![0u16; (mii.cch + 1) as usize];
        mii.dwTypeData = windows::core::PWSTR(label_buf.as_mut_ptr());
        mii.cch += 1;
        // SAFETY: `label_buf` is large enough (cch + 1 wide chars).
        unsafe {
            let _ = GetMenuItemInfoW(hmenu, i as u32, true, &mut mii);
        }

        let label_raw = String::from_utf16_lossy(&label_buf[..mii.cch as usize]);
        let label = label_raw.replace('&', "");

        let id = mii.wID;

        let command_string = if (ID_FIRST..=ID_LAST).contains(&id) {
            get_verb(ctx_menu, id - ID_FIRST)
        } else {
            None
        };

        let submenu = if !mii.hSubMenu.is_invalid() {
            Some(enumerate_menu(ctx_menu, mii.hSubMenu)?)
        } else {
            None
        };

        items.push(MenuItem {
            id,
            label,
            label_raw,
            command_string,
            is_separator: false,
            is_disabled: mii.fState.contains(MFS_DISABLED),
            is_checked: mii.fState.contains(MFS_CHECKED),
            is_owner_draw: mii.fType.contains(MFT_OWNERDRAW),
            is_default: mii.fState.contains(MFS_DEFAULT),
            submenu,
        });
    }

    Ok(items)
}

/// Try to get the ANSI verb string for a command at the given offset.
fn get_verb(ctx_menu: &IContextMenu, offset: u32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `GetCommandString` with `GCS_VERBA` writes an ANSI string
    // into `buf`. We provide `buf.len()` as the maximum size. The shell
    // handler returns `S_OK` if a verb is available, otherwise an error.
    unsafe {
        ctx_menu
            .GetCommandString(
                offset as usize,
                GCS_VERBA,
                None,
                PSTR(buf.as_mut_ptr()),
                buf.len() as u32,
            )
            .ok()?;
    }
    let s = crate::util::ansi_buf_to_string(&buf);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Retrieve `MenuItem` metadata for a specific command ID in the menu.
fn get_menu_item_info_for_id(
    ctx_menu: &IContextMenu,
    hmenu: HMENU,
    command_id: u32,
) -> Result<MenuItem> {
    let mut mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_STRING,
        ..Default::default()
    };

    // First pass: get the string length.
    // SAFETY: `GetMenuItemInfoW` with `fByPosition = false` looks up by
    // command ID.
    unsafe {
        GetMenuItemInfoW(hmenu, command_id, false, &mut mii).map_err(Error::GetMenuItemInfo)?;
    }

    // Second pass: read the actual string.
    let mut label_buf = vec![0u16; (mii.cch + 1) as usize];
    mii.dwTypeData = windows::core::PWSTR(label_buf.as_mut_ptr());
    mii.cch += 1;
    // SAFETY: `label_buf` is large enough.
    unsafe {
        let _ = GetMenuItemInfoW(hmenu, command_id, false, &mut mii);
    }

    let label_raw = String::from_utf16_lossy(&label_buf[..mii.cch as usize]);
    let label = label_raw.replace('&', "");

    let command_string = if command_id >= ID_FIRST {
        get_verb(ctx_menu, command_id - ID_FIRST)
    } else {
        None
    };

    Ok(MenuItem {
        id: command_id,
        label,
        label_raw,
        command_string,
        is_separator: false,
        is_disabled: mii.fState.contains(MFS_DISABLED),
        is_checked: mii.fState.contains(MFS_CHECKED),
        is_owner_draw: mii.fType.contains(MFT_OWNERDRAW),
        is_default: mii.fState.contains(MFS_DEFAULT),
        submenu: None,
    })
}
