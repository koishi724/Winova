//! # win-context-menu (vendored)
//!
//! Upstream: <https://github.com/cignoir/win-context-menu> 0.1.4, MIT OR Apache-2.0.
//! See `VENDORED.md` next to this crate for the list of local changes.
//!
//! Safe Rust access to the native Windows shell context menu: resolve paths to
//! shell items, populate an `HMENU` with `IContextMenu::QueryContextMenu`, walk
//! the resulting items, and invoke a command by id or verb.
//!
//! ## Threading
//!
//! Every operation needs COM initialised in **STA** mode on the calling thread.
//! Call [`init_com`] once per thread and keep the [`ComGuard`] alive; it is
//! deliberately neither `Send` nor `Sync`, because the shell interfaces are
//! apartment-bound.

mod com;
mod context_menu;
mod error;
mod hidden_window;
mod invoke;
mod menu_items;
mod shell_item;
mod util;

pub use com::ComGuard;
pub use context_menu::{ContextMenu, LiveMenu};
pub use error::{Error, Result};
pub use menu_items::{InvokeParams, MenuItem, SelectedItem};
pub use shell_item::ShellItems;

use std::path::Path;

/// Initialise COM for the current thread in STA mode.
pub fn init_com() -> Result<ComGuard> {
    ComGuard::new()
}

/// Show the shell context menu for a single path at the cursor position.
pub fn show_context_menu(path: impl AsRef<Path>) -> Result<Option<SelectedItem>> {
    let items = ShellItems::from_path(path)?;
    ContextMenu::new(items)?.show()
}

/// Show the extended (Shift+right-click) menu for a single path.
pub fn show_extended_context_menu(path: impl AsRef<Path>) -> Result<Option<SelectedItem>> {
    let items = ShellItems::from_path(path)?;
    ContextMenu::new(items)?.extended(true).show()
}
