//! Filling a catalogue from the filesystem.
//!
//! This is the unprivileged path: `ReadDir` over the tree, no MFT, no service.
//! It exists for three reasons — it is what the index can fall back to when the
//! helper is not installed, it is what the tests can run against, and it is the
//! only way to develop the query layer without an elevated process on every
//! run. Once the MFT reader is in place this walk is roughly an order of
//! magnitude slower, and it is only used for volumes that are not NTFS.

use std::path::{Path, PathBuf};

use crate::catalog::{Catalog, DIR, HIDDEN, SYSTEM};

/// Directory names that are never worth indexing.
///
/// The list is exact-match and case-insensitive on purpose: a substring rule
/// would drop `bin` and `build` directories that hold real files, and a
/// user who cannot find a file because of a clever filter has lost more than
/// the scan saved.
const HEAVY_DIRECTORIES: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".nuxt",
    ".turbo",
    ".gradle",
    ".cache",
    ".cargo",
    ".rustup",
    "target",
    "obj",
    "winsxs",
    "$recycle.bin",
    "system volume information",
    "$winreagent",
    "config.msi",
    "appdata",
    "application data",
];

/// `FILE_ATTRIBUTE_HIDDEN`.
const ATTR_HIDDEN: u32 = 0x2;
/// `FILE_ATTRIBUTE_SYSTEM`.
const ATTR_SYSTEM: u32 = 0x4;

/// What a walk is allowed to skip, and how large it may grow.
#[derive(Clone, Debug)]
pub struct Skip {
    dirs: Vec<Box<str>>,
    max_depth: usize,
    max_entries: usize,
}

impl Default for Skip {
    fn default() -> Self {
        Self {
            dirs: HEAVY_DIRECTORIES.iter().map(|name| Box::from(*name)).collect(),
            max_depth: 64,
            max_entries: 5_000_000,
        }
    }
}

impl Skip {
    /// Nothing skipped, depth unlimited, entry count unbounded.
    ///
    /// Only for tests and for callers that have already narrowed the tree.
    #[must_use]
    pub fn none() -> Self {
        Self {
            dirs: Vec::new(),
            max_depth: usize::MAX,
            max_entries: usize::MAX,
        }
    }

    /// Stop descending below `depth` levels.
    #[must_use]
    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Stop after this many entries, bounding worst-case memory.
    #[must_use]
    pub fn with_max_entries(mut self, entries: usize) -> Self {
        self.max_entries = entries;
        self
    }

    /// Add one more directory name to skip.
    pub fn skip_dir(&mut self, name: &str) {
        self.dirs.push(Box::from(name));
    }

    /// Whether a directory of this name should not be descended into.
    #[must_use]
    pub fn excludes(&self, name: &str) -> bool {
        self.dirs
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(name))
    }

    /// The entry ceiling.
    #[must_use]
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }
}

/// What a walk produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Files added.
    pub files: usize,
    /// Directories added.
    pub dirs: usize,
    /// Entries passed over, by the skip list or because they were links.
    pub skipped: usize,
    /// Directories that could not be read, usually a permission wall.
    pub errors: usize,
}

impl Stats {
    /// Total entries added.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.files + self.dirs
    }
}

/// Walk `start` and append everything under it to `catalog`, rooted at `root`.
///
/// `root` is the index returned by [`Catalog::add_root`]; the contents of
/// `start` become its children. Unreadable directories are counted and skipped
/// rather than aborting the walk, because a system volume always contains a few.
pub fn walk(catalog: &mut Catalog, root: u32, start: &Path, skip: &Skip) -> Stats {
    use std::os::windows::fs::MetadataExt;

    let mut stats = Stats::default();
    let mut stack: Vec<(PathBuf, u32, usize)> = vec![(start.to_path_buf(), root, 0)];

    while let Some((dir, parent, depth)) = stack.pop() {
        let Ok(reader) = std::fs::read_dir(&dir) else {
            stats.errors += 1;
            continue;
        };

        for item in reader {
            let Ok(item) = item else {
                stats.errors += 1;
                continue;
            };
            let Ok(file_type) = item.file_type() else {
                stats.errors += 1;
                continue;
            };
            // Junctions and symlinks are skipped outright: following them
            // walks outside the tree being indexed and, on Windows, is a
            // reliable way to build a cycle.
            if file_type.is_symlink() {
                stats.skipped += 1;
                continue;
            }

            let raw_name = item.file_name();
            let Some(name) = raw_name.to_str() else {
                stats.skipped += 1;
                continue;
            };
            let is_dir = file_type.is_dir();
            if is_dir && skip.excludes(name) {
                stats.skipped += 1;
                continue;
            }

            // `DirEntry::metadata` on Windows reads the `WIN32_FIND_DATAW` the
            // directory listing already returned, so this costs no extra call.
            let meta = item.metadata().ok();
            let attributes = meta.as_ref().map_or(0, MetadataExt::file_attributes);
            let mut flags = if is_dir { DIR } else { 0 };
            if attributes & ATTR_HIDDEN != 0 {
                flags |= HIDDEN;
            }
            if attributes & ATTR_SYSTEM != 0 {
                flags |= SYSTEM;
            }
            let size = if is_dir {
                0
            } else {
                meta.as_ref()
                    .map_or(0, |m| m.len().min(u64::from(u32::MAX)) as u32)
            };

            let index = catalog.push(parent, name, flags, size);
            if is_dir {
                stats.dirs += 1;
                if depth < skip.max_depth {
                    stack.push((item.path(), index, depth + 1));
                }
            } else {
                stats.files += 1;
            }

            if catalog.len() >= skip.max_entries {
                return stats;
            }
        }
    }

    stats
}

#[cfg(test)]
// A test that cannot build its fixture has nothing left to assert; failing loudly
// is the only useful behaviour, and the workspace rule against `expect` is aimed
// at shipped code.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// A throwaway tree under the system temporary directory.
    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let mut path = std::env::temp_dir();
            path.push(format!("winova-index-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create scratch");
            Self { path }
        }

        fn dir(&self, relative: &str) -> PathBuf {
            let path = self.path.join(relative);
            std::fs::create_dir_all(&path).expect("create dir");
            path
        }

        fn file(&self, relative: &str, body: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, body).expect("write file");
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn walk_collects_files_and_directories() {
        let scratch = Scratch::new("basic");
        scratch.file("a.txt", "1");
        scratch.file("sub/b.txt", "22");
        scratch.dir("sub/deeper");

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        let stats = walk(&mut catalog, root, &scratch.path, &Skip::none());

        assert_eq!(stats.files, 2);
        assert_eq!(stats.dirs, 2);

        let names: Vec<&str> = catalog.children(root).iter().map(|i| catalog.name(*i)).collect();
        assert!(names.contains(&"a.txt"));
        assert!(names.contains(&"sub"));
    }

    #[test]
    fn walk_rebuilds_full_paths() {
        let scratch = Scratch::new("path");
        scratch.file("sub/b.txt", "");

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        walk(&mut catalog, root, &scratch.path, &Skip::none());

        let found = (0..catalog.len() as u32)
            .find(|index| catalog.name(*index) == "b.txt")
            .expect("b.txt indexed");
        assert!(catalog.path(found).ends_with(r"sub\b.txt"));
    }

    #[test]
    fn sizes_are_recorded() {
        let scratch = Scratch::new("size");
        scratch.file("payload.bin", "12345");

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        walk(&mut catalog, root, &scratch.path, &Skip::none());

        let found = (0..catalog.len() as u32)
            .find(|index| catalog.name(*index) == "payload.bin")
            .expect("payload indexed");
        assert_eq!(catalog.entry(found).size(), 5);
    }

    #[test]
    fn default_skip_drops_node_modules() {
        let scratch = Scratch::new("skip");
        scratch.file("src/real.rs", "");
        scratch.file("node_modules/dep/index.js", "");
        scratch.file(".git/config", "");

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        let stats = walk(&mut catalog, root, &scratch.path, &Skip::default());

        assert_eq!(stats.files, 1);
        let names: Vec<&str> = (0..catalog.len() as u32)
            .map(|index| catalog.name(index))
            .collect();
        assert!(names.contains(&"real.rs"));
        assert!(!names.contains(&"index.js"));
        assert!(!names.contains(&".git"));
    }

    #[test]
    fn skip_matching_ignores_case() {
        let skip = Skip::default();
        assert!(skip.excludes("Node_Modules"));
        assert!(skip.excludes("NODE_MODULES"));
        assert!(!skip.excludes("modules"));
    }

    #[test]
    fn entry_ceiling_stops_the_walk() {
        let scratch = Scratch::new("ceiling");
        for index in 0..40 {
            scratch.file(&format!("f{index}.txt"), "");
        }

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        let skip = Skip::none().with_max_entries(10);
        let stats = walk(&mut catalog, root, &scratch.path, &skip);

        // The ceiling counts every entry, the volume root included, so nine
        // files fit under ten.
        assert_eq!(stats.files, 9);
        assert_eq!(catalog.len(), 10);
    }

    #[test]
    fn depth_ceiling_stops_descent() {
        let scratch = Scratch::new("depth");
        scratch.file("one/two/three/deep.txt", "");
        scratch.file("top.txt", "");

        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        let skip = Skip::none().with_max_depth(1);
        walk(&mut catalog, root, &scratch.path, &skip);

        let names: Vec<&str> = (0..catalog.len() as u32)
            .map(|index| catalog.name(index))
            .collect();
        assert!(names.contains(&"top.txt"));
        assert!(names.contains(&"one"));
        assert!(!names.contains(&"deep.txt"));
    }

    #[test]
    fn missing_directory_is_counted_not_fatal() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("T:");
        let stats = walk(
            &mut catalog,
            root,
            Path::new(r"T:\this\does\not\exist"),
            &Skip::none(),
        );
        assert_eq!(stats.errors, 1);
        assert_eq!(stats.total(), 0);
    }
}
