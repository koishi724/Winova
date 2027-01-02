//! Incremental directory crawl + `ReadDirectoryChangesW` real-time watchers.

use std::collections::HashSet;
use std::os::windows::fs::MetadataExt;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows::core::PCWSTR;

use crate::extract::{extract_text, is_skip_dir_name, is_supported};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x02;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x04;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const WATCH_BUF_BYTES: usize = 64 * 1024;

pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(800);

/// Resolves default user folders (Desktop / Documents / Downloads) plus
/// configured `extra_roots`, deduplicated and filtered to existing directories.
#[must_use]
pub fn default_roots(extra: &[String]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        for sub in ["Desktop", "Documents", "Downloads"] {
            push_root(&profile.join(sub), &mut roots, &mut seen);
        }
    }
    for r in extra {
        let t = r.trim();
        if !t.is_empty() {
            push_root(Path::new(t), &mut roots, &mut seen);
        }
    }
    roots
}

fn push_root(p: &Path, roots: &mut Vec<PathBuf>, seen: &mut HashSet<String>) {
    if !p.is_dir() {
        return;
    }
    let key = p.to_string_lossy().to_ascii_lowercase();
    if seen.insert(key) {
        roots.push(p.to_path_buf());
    }
}

fn should_skip_dir_entry(_path: &Path, name: &str, attrs: u32) -> bool {
    is_skip_dir_name(name)
        || name.starts_with('.')
        || attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[must_use]
pub fn file_mtime_size(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    Some((mtime, meta.len() as i64))
}

/// Walks `roots` non-recursively (explicit stack), skipping excluded/hidden/
/// system/reparse directories, and calls `visit(path, mtime, size)` for each
/// supported regular file. Returns the set of all live supported file paths.
pub fn walk_supported_files<F>(roots: &[PathBuf], mut visit: F) -> HashSet<String>
where
    F: FnMut(&Path, i64, i64),
{
    let mut live = HashSet::new();
    let mut stack: Vec<PathBuf> = roots.iter().rev().cloned().collect();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let attrs = meta.file_attributes();
            if meta.is_dir() {
                if !should_skip_dir_entry(&path, &name, attrs) {
                    stack.push(path);
                }
                continue;
            }
            if !meta.is_file() || attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if !is_supported(&path) || meta.len() > crate::extract::MAX_FILE_BYTES {
                continue;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let key = path.to_string_lossy().into_owned();
            live.insert(key);
            visit(&path, mtime, meta.len() as i64);
        }
    }
    live
}

/// Indexes (or refreshes) all changed files under `roots` and prunes deleted
/// ones. Yields 5 ms every 20 written documents to stay low-priority on disk.
pub fn full_incremental_scan(
    db: &mut crate::db::ContentDb,
    roots: &[PathBuf],
) -> (usize, usize) {
    let mut updated = 0usize;
    let mut batch = 0usize;
    let live = walk_supported_files(roots, |path, mtime, size| {
        let key = path.to_string_lossy().into_owned();
        if !db.needs_index(&key, mtime, size) {
            return;
        }
        if let Some(text) = extract_text(path) {
            let title = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if db.upsert_doc(&key, &title, &text, mtime, size).is_ok() {
                updated += 1;
                batch += 1;
                if batch >= 20 {
                    thread::sleep(Duration::from_millis(5));
                    batch = 0;
                }
            }
        }
    });
    let pruned = db.prune_missing(&live).unwrap_or(0);
    (updated, pruned)
}

/// Applies a debounced set of changed paths: re-indexes existing supported
/// files and removes deleted ones from the database.
pub fn apply_changed_paths(db: &mut crate::db::ContentDb, paths: &HashSet<PathBuf>) {
    for path in paths {
        let key = path.to_string_lossy().into_owned();
        if path.is_file() && is_supported(path) {
            if let Some((mtime, size)) = file_mtime_size(path) {
                if !db.needs_index(&key, mtime, size) {
                    continue;
                }
                if let Some(text) = extract_text(path) {
                    let title = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let _ = db.upsert_doc(&key, &title, &text, mtime, size);
                } else {
                    let _ = db.delete_doc(&key);
                }
            }
        } else {
            let _ = db.delete_doc(&key);
        }
    }
}

/// Aggregates filesystem notifications arriving within `DEBOUNCE_WINDOW` and
/// flushes them into `pending` (deduplicated by full path).
pub fn collect_debounced(rx: &mpsc::Receiver<PathBuf>, first: PathBuf, out: &mut HashSet<PathBuf>) {
    out.insert(first);
    let deadline = std::time::Instant::now() + DEBOUNCE_WINDOW;
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(p) => {
                out.insert(p);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Spawns one detached thread per root blocking inside `ReadDirectoryChangesW`.
pub fn spawn_watchers(roots: &[PathBuf], tx: mpsc::Sender<PathBuf>) -> usize {
    let mut spawned = 0usize;
    for root in roots {
        let root_clone = root.clone();
        let tx_clone = tx.clone();
        if thread::Builder::new()
            .name("winova-content-watch".into())
            .spawn(move || watch_root_loop(root_clone, tx_clone))
            .is_ok()
        {
            spawned += 1;
        }
    }
    spawned
}

fn watch_root_loop(root: PathBuf, tx: mpsc::Sender<PathBuf>) {
    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: opening a directory handle for change notifications.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    };
    let Ok(handle) = handle else { return };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }
    let mut buffer = vec![0u32; WATCH_BUF_BYTES / 4];
    let filter =
        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
    loop {
        let mut bytes_returned = 0u32;
        let byte_slice = unsafe {
            std::slice::from_raw_parts_mut(
                buffer.as_mut_ptr().cast::<u8>(),
                buffer.len() * std::mem::size_of::<u32>(),
            )
        };
        let ok = unsafe {
            ReadDirectoryChangesW(
                handle,
                byte_slice.as_mut_ptr().cast(),
                byte_slice.len() as u32,
                true,
                filter,
                Some(&raw mut bytes_returned),
                None,
                None,
            )
        };
        if ok.is_err() {
            break;
        }
        if bytes_returned == 0 {
            continue;
        }
        let slice = unsafe { std::slice::from_raw_parts(byte_slice.as_ptr(), bytes_returned as usize) };
        for rel in parse_notify_paths(slice) {
            let full = root.join(rel);
            if tx.send(full).is_err() {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(handle);
    }
}

fn parse_notify_paths(buf: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let header_size = std::mem::size_of::<FILE_NOTIFY_INFORMATION>();
    while offset + header_size <= buf.len() {
        let info = unsafe {
            std::ptr::read_unaligned(buf[offset..].as_ptr().cast::<FILE_NOTIFY_INFORMATION>())
        };
        let name_bytes = info.FileNameLength as usize;
        let name_start = offset + std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
        if name_start + name_bytes <= buf.len() && name_bytes >= 2 {
            let mut units = Vec::with_capacity(name_bytes / 2);
            for i in (0..name_bytes).step_by(2) {
                units.push(u16::from_le_bytes([buf[name_start + i], buf[name_start + i + 1]]));
            }
            let p = PathBuf::from(String::from_utf16_lossy(&units));
            if !p.components().any(|c| {
                let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
                is_skip_dir_name(&s)
            }) {
                out.push(p);
            }
        }
        if info.NextEntryOffset == 0 {
            break;
        }
        let next = offset.saturating_add(info.NextEntryOffset as usize);
        if next <= offset {
            break;
        }
        offset = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ContentDb;

    #[test]
    fn skips_hidden_and_junk_directories_and_walks_supported_files() {
        let dir = std::env::temp_dir().join(format!(
            "winova-content-walk-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("node_modules").join("junk.txt"), "ignore me").unwrap();
        std::fs::write(dir.join(".hidden").join("h.txt"), "hidden").unwrap();
        std::fs::write(dir.join("docs").join("keep.txt"), "值得保留的合同条款").unwrap();
        std::fs::write(dir.join("docs").join("image.png"), [0x89, 0x50, 0x4E, 0x47]).unwrap();

        let roots = vec![dir.clone()];
        let mut db = ContentDb::open_in_memory().unwrap();
        let (updated, _) = full_incremental_scan(&mut db, &roots);
        assert_eq!(updated, 1, "only docs/keep.txt should be indexed");
        assert_eq!(db.indexed_count(), 1);
        assert_eq!(db.search("值得保留", 5).unwrap().len(), 1);

        // Second incremental scan skips unchanged files, and deleting prunes them.
        let (updated2, _) = full_incremental_scan(&mut db, &roots);
        assert_eq!(updated2, 0);
        std::fs::remove_file(dir.join("docs").join("keep.txt")).unwrap();
        let (_, pruned) = full_incremental_scan(&mut db, &roots);
        assert_eq!(pruned, 1);
        assert_eq!(db.indexed_count(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn debounce_batches_burst_events() {
        let (tx, rx) = mpsc::channel();
        let p1 = PathBuf::from(r"C:\tmp\a.txt");
        let p2 = PathBuf::from(r"C:\tmp\b.txt");
        tx.send(p2.clone()).unwrap();
        let mut set = HashSet::new();
        let t0 = std::time::Instant::now();
        collect_debounced(&rx, p1.clone(), &mut set);
        assert!(t0.elapsed() >= DEBOUNCE_WINDOW);
        assert!(set.contains(&p1) && set.contains(&p2));
    }
}
