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

/// Extracts a `.zip` into `dest_dir` safely via `enclosed_name` (no zip-slip).
pub fn extract_zip(archive_path: &Path, dest_dir: &Path) -> anyhow::Result<usize> {
    let file = std::fs::File::open(crate::model::long_path(archive_path))?;
    let mut zip = zip::ZipArchive::new(file)?;
    std::fs::create_dir_all(crate::model::long_path(dest_dir))?;
    let mut count = 0usize;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let raw_name = entry.name().map(|c| c.into_owned()).unwrap_or_default();
        let Some(rel) = entry.enclosed_name() else {
            anyhow::bail!("非法压缩包路径条目：{raw_name}");
        };
        let target = dest_dir.join(&rel);
        if entry.is_dir() || raw_name.ends_with('/') {
            std::fs::create_dir_all(crate::model::long_path(&target))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(crate::model::long_path(parent))?;
        }
        let mut out = std::fs::File::create(crate::model::long_path(&target))?;
        std::io::copy(&mut entry, &mut out)?;
        count += 1;
    }
    Ok(count)
}

fn normalized_abs(p: &Path) -> PathBuf {
    use std::path::Component;
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
    let mut prefix = None;
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for c in full.components() {
        match c {
            Component::Prefix(pre) => prefix = Some(pre.as_os_str().to_os_string()),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => { stack.pop(); }
            Component::Normal(s) => stack.push(s.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(pre) = prefix { out.push(pre); }
    out.push(std::path::MAIN_SEPARATOR_STR);
    for s in stack { out.push(s); }
    out
}

/// Picks a non-colliding destination (`归档.zip` -> `归档 (1).zip`).
pub fn non_colliding_zip_path(dest_zip: &Path) -> PathBuf {
    if !dest_zip.exists() { return dest_zip.to_path_buf(); }
    let stem = dest_zip.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    let dir = dest_zip.parent().unwrap_or_else(|| Path::new(""));
    for i in 1..10000 {
        let cand = dir.join(format!("{stem} ({i}).zip"));
        if !cand.exists() { return cand; }
    }
    dir.join(format!("{stem}-{}.zip", std::process::id()))
}

type WriterFile = std::io::BufWriter<std::fs::File>;

fn walk_into_zip(
    zip: &mut zip::ZipWriter<WriterFile>,
    abs: &Path,
    arc_prefix: &Path,
    opts: zip::write::SimpleFileOptions,
    final_norm: &Path,
    count: &mut usize,
) -> anyhow::Result<()> {
    use std::io::Read;
    if normalized_abs(abs) == final_norm { return Ok(()); }
    if abs.is_dir() {
        for item in std::fs::read_dir(crate::model::long_path(abs))? {
            let item = item?;
            let child = item.path();
            if normalized_abs(&child) == final_norm {
                continue;
            }
            let child_prefix = arc_prefix.join(item.file_name());
            if child.is_dir() {
                zip.add_directory(child_prefix.to_string_lossy().replace('\\', "/") + "/", opts)?;
                walk_into_zip(zip, &child, &child_prefix, opts, final_norm, count)?;
            } else if child.is_file() {
                zip.start_file(child_prefix.to_string_lossy().replace('\\', "/"), opts)?;
                let mut f = std::fs::File::open(crate::model::long_path(&child))?;
                std::io::copy(&mut f, zip)?;
                *count += 1;
            }
        }
    } else if abs.is_file() {
    zip.start_file(arc_prefix.to_string_lossy().replace('\\', "/"), opts)?;
        let mut buf = Vec::new();
        std::fs::File::open(crate::model::long_path(abs))?.read_to_end(&mut buf)?;
        std::io::Write::write_all(zip, &buf)?;
        *count += 1;
    }
    Ok(())
}

/// Compresses into `dest_zip` (Deflate), avoiding name collisions and skipping self.
/// Returns `(actual_path, file_count)`.
pub fn compress_to_zip_with_path(sources: &[PathBuf], dest_zip: &Path) -> anyhow::Result<(PathBuf, usize)> {
    use std::io::Write;
    let final_zip = non_colliding_zip_path(dest_zip);
    if let Some(parent) = final_zip.parent() {
        if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent)?; }
    }
    let final_norm = normalized_abs(&final_zip);
    let file = std::fs::File::create(crate::model::long_path(&final_zip))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0usize;
    for src in sources {
        if !src.exists() { continue; }
        let prefix = src.file_name().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("files"));
        walk_into_zip(&mut zip, src, &prefix, opts, &final_norm, &mut count)?;
    }
    let mut writer = zip.finish()?;
    writer.flush()?;
    Ok((final_zip, count))
}

/// Compresses files and/or folders into a `.zip`, returning the archived file count.
/// Part of the V5 archive contract (the UI calls `compress_to_zip_with_path`).
#[allow(dead_code)]
pub fn compress_to_zip(sources: &[PathBuf], dest_zip: &Path) -> anyhow::Result<usize> {
    compress_to_zip_with_path(sources, dest_zip).map(|(_, n)| n)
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

    #[test]
    fn zip_roundtrip_bytes_and_non_collision_naming() {
        let dir = std::env::temp_dir().join(format!("winova-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("src").join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let payload: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.join("src").join("a.txt"), &payload).unwrap();
        std::fs::write(sub.join("b.txt"), b"nested-bytes").unwrap();

        let z1 = dir.join("归档.zip");
        let n = compress_to_zip(&[dir.join("src")], &z1).unwrap();
        assert_eq!(n, 2);
        assert!(z1.is_file());

        // Second compression to the same requested name must pick `归档 (1).zip`.
        let (z2, n2) = compress_to_zip_with_path(&[dir.join("src")], &z1).unwrap();
        assert_eq!(n2, 2);
        assert_eq!(z2.file_name().unwrap().to_string_lossy(), "归档 (1).zip");

        // Self-archiving guard: target zip lives inside the source directory
        // being compressed and must not pack itself into itself.
        let self_dir = dir.join("self-src");
        std::fs::create_dir_all(&self_dir).unwrap();
        std::fs::write(self_dir.join("only.txt"), b"only-one").unwrap();
        let inner_zip = self_dir.join("inner.zip");
        let n3 = compress_to_zip(&[self_dir.clone()], &inner_zip).unwrap();
        assert_eq!(n3, 1);
        let inner_out = dir.join("inner-out");
        extract_zip(&inner_zip, &inner_out).unwrap();
        assert!(inner_out.join("self-src").join("only.txt").is_file());
        assert!(!inner_out.join("self-src").join("inner.zip").exists());

        let out = dir.join("out");
        let extracted = extract_zip(&z1, &out).unwrap();
        assert_eq!(extracted, 2);
        assert_eq!(std::fs::read(out.join("src").join("a.txt")).unwrap(), payload);
        assert_eq!(std::fs::read(out.join("src").join("sub").join("b.txt")).unwrap(), b"nested-bytes");

        // Compressing a single loose file keeps its bare file name.
        let (single_zip, sn) = compress_to_zip_with_path(
            &[dir.join("src").join("a.txt")],
            &dir.join("single.zip"),
        )
        .unwrap();
        assert_eq!(sn, 1);
        let single_out = dir.join("single-out");
        assert_eq!(extract_zip(&single_zip, &single_out).unwrap(), 1);
        assert!(single_out.join("a.txt").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_zip_blocks_zip_slip_entries() {
        let dir = std::env::temp_dir().join(format!("winova-zipslip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zpath = dir.join("evil.zip");
        {
            use std::io::Write;
            let f = std::fs::File::create(&zpath).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../evil.txt", opts).unwrap();
            zw.write_all(b"pwned").unwrap();
            zw.finish().unwrap();
        }
        let dest = dir.join("out");
        let res = extract_zip(&zpath, &dest);
        assert!(res.is_err(), "zip-slip must fail extraction");
        assert!(!dir.join("evil.txt").exists());
        assert!(!dir.join("out").join("../evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
