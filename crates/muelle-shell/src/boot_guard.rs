//! Counts consecutive failed starts of the shell, so a dock that cannot reach
//! its window three times in a row gives the desktop back instead of looping.
//!
//! `%LOCALAPPDATA%\Winova\boot.json` is written by the dock on every start and
//! cleared once the window has been up long enough to count as healthy. The
//! login-shell watchdog reads it: a count of three or more means the previous
//! attempts all died, and waiting another ninety seconds would only extend a
//! black screen.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// Starts in a row that may fail before the shell is handed back.
pub const LIMIT: u32 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Boot {
    /// Starts that have not yet reached "healthy".
    pub attempts: u32,
}

/// `%LOCALAPPDATA%\Winova\boot.json`.
#[must_use]
pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Winova")
        .join("boot.json")
}

/// The stored state, `Boot::default()` when the file is missing or unreadable.
#[must_use]
pub fn load() -> Boot {
    load_at(&path())
}

/// Records a start and returns how many attempts in a row that makes.
pub fn note_start() -> u32 {
    note_start_at(&path())
}

/// Clears the counter: the dock has been up long enough to be trusted.
pub fn note_healthy() {
    let file = path();
    if load_at(&file).attempts != 0 {
        store_at(&file, Boot::default());
    }
}

/// Whether the shell must be handed back before this attempt even starts.
#[must_use]
pub fn should_bail_out() -> bool {
    load().attempts >= LIMIT
}

fn load_at(path: &Path) -> Boot {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Boot>(&bytes).ok())
        .unwrap_or_default()
}

fn note_start_at(path: &Path) -> u32 {
    let mut boot = load_at(path);
    boot.attempts = boot.attempts.saturating_add(1);
    store_at(path, boot);
    // This process is starting, so whatever asked to stay down has been honoured
    // already. Leaving a stale mark would make the *next* crash look intentional.
    let _ = fs::remove_file(quit_path());
    boot.attempts
}

/// `%LOCALAPPDATA%\Winova\quit`, written when the dock exits through its own
/// close path.
///
/// The watchdog restarts a dock that disappears, which makes an intentional
/// quit indistinguishable from a crash unless it says so. A marker file is the
/// only channel that survives the process: it is written by the dock's own
/// teardown, so a crash never reaches it.
#[must_use]
pub fn quit_path() -> PathBuf {
    path().with_file_name("quit")
}

/// Records that the dock is exiting on purpose, and that the exit is not a
/// failure.
///
/// A user who opens and closes Winova three times in a row has not produced
/// three crashed boots, but the counter cannot tell the difference unless this
/// clears it: the start of each run adds one, and only twenty seconds of uptime
/// takes it back.
pub fn note_quit() {
    let file = quit_path();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(error) = fs::write(&file, b"") {
        eprintln!("muelle: no se pudo marcar la salida: {error}");
    }
    store_at(&path(), Boot::default());
}

/// `true` once, while a quit mark is present. Consumes it, so one quit asks for
/// one stay-down and a later crash is treated as one again.
pub fn take_quit() -> bool {
    let file = quit_path();
    if file.exists() {
        let _ = fs::remove_file(&file);
        return true;
    }
    false
}

fn store_at(path: &Path, boot: Boot) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(&boot) {
        if let Err(error) = fs::write(path, json) {
            eprintln!("muelle: no se pudo guardar {}: {error}", path.display());
        }
    }
}

/// Used by the tests: a temp file that cannot collide with real state.
#[cfg(test)]
fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("winova-boot-{name}-{}.json", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_failed_starts_ask_for_a_bail_out() {
        let path = temp_path("limit");
        let _ = fs::remove_file(&path);
        assert!(load_at(&path).attempts < LIMIT);
        assert_eq!(note_start_at(&path), 1);
        assert_eq!(note_start_at(&path), 2);
        assert!(load_at(&path).attempts < LIMIT);
        assert_eq!(note_start_at(&path), 3);
        assert!(load_at(&path).attempts >= LIMIT);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_healthy_start_clears_the_count() {
        let path = temp_path("healthy");
        let _ = fs::remove_file(&path);
        note_start_at(&path);
        note_start_at(&path);
        store_at(&path, Boot::default());
        assert_eq!(load_at(&path).attempts, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_file_counts_as_a_first_start() {
        let path = temp_path("corrupt");
        fs::write(&path, b"not json").unwrap();
        assert_eq!(note_start_at(&path), 1);
        let _ = fs::remove_file(&path);
    }
}
