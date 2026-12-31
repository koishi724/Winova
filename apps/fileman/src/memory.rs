//! What each folder was like the last time it was open.
//!
//! Finder's quietest feature and the one that makes it feel like a place
//! rather than a program: come back to a folder and it is on the same view, the
//! same sort, scrolled to the same row. The point of the whole shell is "不用
//! 记住路径，也能到东西那儿" — remembering the *look* of a place is half of
//! that promise.
//!
//! Stored as one line per folder, tab separated. It is not JSON because the
//! only writer and reader are here, and a path with a tab in it is not a case
//! worth a parser for.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use crate::layout::View;
use crate::model::SortKey;

/// How a folder was left.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub view: View,
    pub sort: SortKey,
    pub ascending: bool,
    pub offset: f32,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            view: View::Column,
            sort: SortKey::Name,
            ascending: true,
            offset: 0.0,
        }
    }
}

/// The whole memory, one entry per folder.
pub struct Memory {
    places: HashMap<PathBuf, Place>,
    path: Option<PathBuf>,
}

impl Memory {
    /// Reads what is on disk. A missing or unreadable file is simply an empty
    /// memory: the shell must open without it.
    pub fn load() -> Self {
        let path = file_path();
        let mut places = HashMap::new();
        if let Some(path) = &path
            && let Ok(text) = fs::read_to_string(path)
        {
            for line in text.lines() {
                let mut fields = line.split('\t');
                let (Some(folder), Some(view), Some(sort), Some(ascending), Some(offset)) = (
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                ) else {
                    continue;
                };
                let Ok(offset) = offset.parse::<f32>() else {
                    continue;
                };
                places.insert(
                    PathBuf::from(folder),
                    Place {
                        view: view_of(view),
                        sort: sort_of(sort),
                        ascending: ascending == "1",
                        offset,
                    },
                );
            }
        }
        Self { places, path }
    }

    pub fn get(&self, folder: &Path) -> Option<Place> {
        self.places.get(folder).copied()
    }

    pub fn remember(&mut self, folder: &Path, place: Place) {
        self.places.insert(folder.to_path_buf(), place);
    }

    /// Writes the file back. Failures are silent: losing the memory is a
    /// cosmetic loss, and a dialog over it would be worse than the loss.
    pub fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        // A cap keeps a long session from growing the file without bound; the
        // folders a person returns to are a small set.
        const LIMIT: usize = 400;
        let mut entries: Vec<(&PathBuf, &Place)> = self.places.iter().collect();
        if entries.len() > LIMIT {
            entries.sort_by(|a, b| a.0.cmp(b.0));
            entries.truncate(LIMIT);
        }
        let mut text = String::new();
        for (folder, place) in entries {
            let Some(folder) = folder.to_str() else {
                continue;
            };
            let view = match place.view {
                View::Column => "c",
                View::List => "l",
                View::Grid => "g",
            };
            let sort = match place.sort {
                SortKey::Name => "n",
                SortKey::Date => "d",
                SortKey::Size => "s",
            };
            text.push_str(folder);
            text.push('\t');
            text.push_str(view);
            text.push('\t');
            text.push_str(sort);
            text.push('\t');
            text.push(if place.ascending { '1' } else { '0' });
            text.push('\t');
            text.push_str(&format!("{:.1}", place.offset));
            text.push('\n');
        }
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let temporary = path.with_extension("tmp");
        if fs::write(&temporary, text).is_ok() {
            let _ = fs::rename(&temporary, path);
        }
    }
}

fn view_of(code: &str) -> View {
    match code {
        "l" => View::List,
        "g" => View::Grid,
        _ => View::Column,
    }
}

fn sort_of(code: &str) -> SortKey {
    match code {
        "d" => SortKey::Date,
        "s" => SortKey::Size,
        _ => SortKey::Name,
    }
}

fn file_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Winova").join("xunfang-places.txt"))
}
