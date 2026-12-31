//! Archives Windows shows as folders, read here instead of handed to Explorer.
//!
//! `.zip` has no application behind it on a stock Windows: its "open" verb is a
//! `DelegateExecute` to Explorer's compressed-folder handler, and this shell has
//! no Explorer. Double-clicking one therefore did nothing at all — no window, no
//! error, nothing to see. The archive is a folder with extra steps, so it is
//! read here and shown as one.
//!
//! A path inside an archive is spelled `C:\dir\file.zip!sub\name`. The user
//! never types it: the window works off [`archive_of`], which splits a path back
//! into "the archive" and "where inside it", and every folder operation that
//! does not apply to an archive (`fs::read_dir`, the watcher, delete, rename)
//! asks it first.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use muelle_ui::FileKind;

use crate::model::{Entry, SortKey, sort};

/// The archive a path lives in, and the path inside it.
///
/// `Some((archive, inner))` for `C:\a.zip` (inner empty) and `C:\a.zip!sub\x`;
/// `None` for anything else.
#[must_use]
pub fn archive_of(path: &Path) -> Option<(PathBuf, String)> {
    let text = path.to_string_lossy();
    match text.split_once('!') {
        // Inside an archive.
        Some((archive, inner)) => {
            let archive = PathBuf::from(archive);
            is_archive(&archive).then(|| {
                (
                    archive,
                    inner.trim_start_matches('\\').replace('\\', "/"),
                )
            })
        }
        // The archive itself: its root is a level like any folder's, which is
        // what makes `reload`, `up` and the breadcrumb one code path for both.
        None => is_archive(path).then(|| (path.to_path_buf(), String::new())),
    }
}

/// Whether `path` names an archive this window opens as a folder.
#[must_use]
pub fn is_archive(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
}

/// The path this window navigates to for `inner` inside `archive`.
#[must_use]
pub fn join(archive: &Path, inner: &str) -> PathBuf {
    if inner.is_empty() {
        archive.to_path_buf()
    } else {
        PathBuf::from(format!("{}!{inner}", archive.display()))
    }
}

/// The name to show for a path: the last segment, on either side of the `!`.
#[must_use]
pub fn file_name(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.rsplit(['!', '\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(&text)
        .to_owned()
}

/// Reads one level of an archive as rows.
///
/// Only this level, the way `read_dir` lists one folder: an archive with ten
/// thousand entries must not put ten thousand rows on screen when three of them
/// belong here. A name that only exists as a directory prefix (`sub/x` with no
/// `sub/` entry of its own) still becomes a folder, so nothing hides behind a
/// path no entry names.
#[must_use]
pub fn read_archive(archive: &Path, inner: &str) -> Vec<Entry> {
    let Ok(file) = std::fs::File::open(archive) else {
        return Vec::new();
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    let prefix = if inner.is_empty() {
        String::new()
    } else {
        format!("{}/", inner.trim_end_matches('/'))
    };
    let mut seen_folders: HashSet<String> = HashSet::new();
    let mut folders: Vec<String> = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    for index in 0..zip.len() {
        let Ok(item) = zip.by_index_raw(index) else {
            continue;
        };
        let Some(full) = item
            .enclosed_name()
            .map(|name| name.to_string_lossy().replace('\\', "/"))
        else {
            continue;
        };
        let Some(rest) = full.strip_prefix(&prefix) else {
            continue;
        };
        let (name, deeper) = match rest.split_once('/') {
            Some((head, tail)) => (head, Some(tail)),
            None => (rest, None),
        };
        if name.is_empty() {
            continue;
        }
        if deeper.is_some() || item.is_dir() {
            if seen_folders.insert(name.to_owned()) {
                folders.push(name.to_owned());
            }
            continue;
        }
        entries.push(Entry {
            name: name.to_owned(),
            path: join(archive, &format!("{prefix}{name}")),
            folder: false,
            hidden: name.starts_with('.'),
            size: item.size(),
            modified: zip_time(item.last_modified()),
            kind: FileKind::of(name, false),
            origin: None,
        });
    }
    for name in folders {
        entries.push(Entry {
            path: join(archive, &format!("{prefix}{name}")),
            kind: FileKind::of(&name, true),
            name,
            folder: true,
            hidden: false,
            size: 0,
            modified: None,
            origin: None,
        });
    }
    sort(&mut entries, SortKey::Name, true);
    entries
}

/// A zip timestamp as seconds since the epoch, for the date column.
///
/// The format stores local time with no zone; it is read as local, which is
/// what every archiver shows.
fn zip_time(stamp: Option<zip::DateTime>) -> Option<u64> {
    let stamp = stamp?;
    let days = days_from_civil(
        i32::from(stamp.year()),
        stamp.month() as u8,
        stamp.day() as u8,
    );
    let seconds = days * 86_400
        + i64::from(stamp.hour()) * 3_600
        + i64::from(stamp.minute()) * 60
        + i64::from(stamp.second());
    (seconds >= 0).then_some(seconds as u64)
}

/// Days since 1970-01-01 for a civil date, by Howard Hinnant's algorithm.
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let year = i64::from(if month <= 2 { year - 1 } else { year });
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day = i64::from(day);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_path_splits_into_archive_and_inside() {
        let (archive, inner) = archive_of(Path::new(r"C:\a\b.zip!sub\x.txt")).unwrap();
        assert_eq!(archive, PathBuf::from(r"C:\a\b.zip"));
        assert_eq!(inner, "sub/x.txt");
        let (archive, inner) = archive_of(Path::new(r"C:\a\b.zip")).unwrap();
        assert_eq!(archive, PathBuf::from(r"C:\a\b.zip"));
        assert_eq!(inner, "");
        assert!(archive_of(Path::new(r"C:\a\b.txt")).is_none());
    }

    #[test]
    fn joining_builds_the_path_the_window_navigates_to() {
        let archive = PathBuf::from(r"C:\a\b.zip");
        assert_eq!(join(&archive, ""), archive);
        assert_eq!(
            join(&archive, "sub/x"),
            PathBuf::from(r"C:\a\b.zip!sub/x")
        );
        assert_eq!(file_name(Path::new(r"C:\a\b.zip!sub/x")), "x");
        assert_eq!(file_name(Path::new(r"C:\a\b.zip")), "b.zip");
    }

    #[test]
    fn the_epoch_is_where_hinnant_says_it_is() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }
}
