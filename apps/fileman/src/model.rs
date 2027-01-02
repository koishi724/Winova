//! What the window shows: the folder's rows, the sidebar's sections, and the
//! breadcrumbs of the current place.
//!
//! Nothing here draws. Keeping the data out of the painting is what lets the
//! same rows feed the list view, the grid view and the status bar without three
//! copies of the formatting rules.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use muelle_ui::{FileKind, Ico};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, GetDiskFreeSpaceExW, GetFileAttributesExW,
    GetFileExInfoStandard, GetLogicalDrives, GetVolumeInformationW, WIN32_FILE_ATTRIBUTE_DATA,
};
use windows::core::HSTRING;

/// One row of a folder.
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub folder: bool,
    pub hidden: bool,
    pub size: u64,
    /// `None` when the file could not be read, which the date column shows as a
    /// dash rather than as an invented date.
    pub modified: Option<u64>,
    pub kind: FileKind,
    /// Where an item in the recycle bin was deleted from. `None` everywhere
    /// else, which is what keeps the kind column showing a kind.
    pub origin: Option<String>,
}

/// Adds the Win32 `\\?\` verbatim prefix for absolute paths at or above 240
/// characters so `std::fs` and Win32 file APIs do not silently fail past MAX_PATH.
#[must_use]
pub fn long_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    let s = path.to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") || s.chars().count() < 240 {
        return std::borrow::Cow::Borrowed(path);
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        return std::borrow::Cow::Owned(PathBuf::from(format!(r"\\?\UNC\{rest}")));
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return std::borrow::Cow::Owned(PathBuf::from(format!(r"\\?\{s}")));
    }
    std::borrow::Cow::Borrowed(path)
}

impl Entry {
    fn load(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
        let wide = HSTRING::from(long_path(&path).as_os_str());
        // SAFETY: the path outlives the call and `data` is a valid out-parameter.
        let known =
            unsafe { GetFileAttributesExW(&wide, GetFileExInfoStandard, (&raw mut data).cast()) }
                .is_ok();
        let attributes = if known { data.dwFileAttributes } else { 0 };
        let folder = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        let hidden = attributes & FILE_ATTRIBUTE_HIDDEN.0 != 0;
        let size = if folder {
            0
        } else {
            ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64
        };
        let modified = known.then(|| file_time_seconds(data.ftLastWriteTime));
        let kind = FileKind::of(&name, folder);
        Some(Self {
            name,
            path,
            folder,
            hidden,
            size,
            modified,
            kind,
            origin: None,
        })
    }

    /// True for Windows shortcut files (`.lnk`).
    #[must_use]
    pub fn is_shortcut(&self) -> bool {
        !self.folder
            && self
                .path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    }

    /// Filename shown in UI (list, grid, column, inspector).
    /// Hides the `.lnk` extension by default, matching Windows Explorer.
    #[must_use]
    pub fn display_name(&self) -> &str {
        if !self.folder && self.name.len() > 4 {
            let split = self.name.len() - 4;
            if self.name.is_char_boundary(split)
                && self.name[split..].eq_ignore_ascii_case(".lnk")
            {
                return &self.name[..split];
            }
        }
        &self.name
    }

    /// Whether Fileman should load the file's real Windows Shell application icon
    /// via `load_icon` instead of drawing a generic sheet glyph.
    #[must_use]
    pub fn uses_shell_icon(&self) -> bool {
        if self.folder {
            return false;
        }
        path_uses_shell_icon(&self.path)
    }

    /// The type column: a name a person would use, not the extension.
    pub fn type_text(&self) -> String {
        type_label(&self.name, self.kind)
    }

    pub fn size_text(&self) -> String {
        if self.folder {
            "—".into()
        } else {
            format_size(self.size)
        }
    }

    pub fn date_text(&self) -> String {
        self.modified.map_or_else(|| "—".into(), format_time)
    }
}

/// Virtual directory path for the "最近使用" (Recents) view.
pub const RECENTS_PATH: &str = "winova:recents";
/// Virtual directory path for the "暂存与大文件" (Inbox & Large Files) view.
pub const INBOX_PATH: &str = "winova:inbox";

/// Whether `path` points to the virtual Recents view.
#[must_use]
pub fn is_recents(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(RECENTS_PATH))
}

/// Whether `path` points to the virtual Inbox & Large Files view.
#[must_use]
pub fn is_inbox(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(INBOX_PATH))
}

/// Filter capsule on the "暂存与大文件" aggregation view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InboxFilter {
    #[default]
    All,
    Installers,
    Large,
    Stale,
}

impl InboxFilter {
    pub const LABELS: [&'static str; 4] = ["全部", "安装包", ">50MB", "超14天"];

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Installers,
            2 => Self::Large,
            3 => Self::Stale,
            _ => Self::All,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Installers => 1,
            Self::Large => 2,
            Self::Stale => 3,
        }
    }

    pub fn accepts(self, entry: &Entry, now_secs: u64) -> bool {
        if entry.folder {
            return false;
        }
        match self {
            Self::All => true,
            Self::Installers => entry
                .path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .is_some_and(|ext| {
                    matches!(ext.as_str(), "exe" | "msi" | "zip" | "rar" | "7z")
                }),
            Self::Large => entry.size > 50 * 1024 * 1024,
            Self::Stale => entry
                .modified
                .is_some_and(|m| now_secs.saturating_sub(m) > 14 * 86_400),
        }
    }
}

/// Maximum number of aggregated rows returned by `read_inbox`.
const INBOX_LIMIT: usize = 200;

/// Collects files under `dir` up to `max_depth` directory levels deep,
/// skipping hidden/system/reparse-point folders and `desktop.ini`.
pub fn collect_inbox_dir(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<Entry>) {
    use std::os::windows::fs::MetadataExt;
    const SKIP_ATTRS: u32 = 0x2 | 0x4 | 0x400; // HIDDEN | SYSTEM | REPARSE_POINT
    let Ok(reader) = std::fs::read_dir(long_path(dir)) else {
        return;
    };
    for item in reader.filter_map(|r| r.ok()) {
        if item.file_name().to_string_lossy().eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let attrs = item.metadata().map(|m| m.file_attributes()).unwrap_or(0);
        if attrs & SKIP_ATTRS != 0 {
            continue;
        }
        let path = item.path();
        if attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            if depth < max_depth {
                collect_inbox_dir(&path, depth + 1, max_depth, out);
            }
        } else if let Some(mut e) = Entry::load(path) {
            e.origin = e.path.parent().map(|p| p.to_string_lossy().into_owned());
            out.push(e);
        }
    }
}

fn user_inbox_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Users\\Default"));
    vec![home.join("Desktop"), home.join("Downloads")]
}

/// Reads the "暂存与大文件" aggregation: user Desktop + Downloads scanned
/// recursively at most 2 levels deep, filtered and capped at 200 real files.
/// Pure aggregation — zero popups, zero background AI, zero index service IO.
pub fn read_inbox(filter: InboxFilter) -> Vec<Entry> {
    let mut all = Vec::new();
    for root in user_inbox_roots() {
        collect_inbox_dir(&root, 1, 2, &mut all);
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut out: Vec<Entry> = all
        .into_iter()
        .filter(|e| filter.accepts(e, now_secs))
        .collect();
    match filter {
        InboxFilter::Large => out.sort_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| b.modified.cmp(&a.modified))
        }),
        _ => out.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| b.size.cmp(&a.size))
        }),
    }
    out.truncate(INBOX_LIMIT);
    out
}

/// Reads Windows Recent items into Fileman rows, newest first.
pub fn read_recents() -> Vec<Entry> {
    muelle_shell::recent::recent_files(120)
        .into_iter()
        .map(|item| {
            let modified = item
                .accessed
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs());
            let kind = FileKind::of(&item.name, item.is_dir);
            let origin = item
                .path
                .parent()
                .map(|p| p.to_string_lossy().into_owned());
            Entry {
                name: item.name,
                path: item.path,
                folder: item.is_dir,
                hidden: false,
                size: item.size,
                modified,
                kind,
                origin,
            }
        })
        .collect()
}

/// Reads a folder into rows, folders first.
pub fn read_folder(path: &Path) -> Vec<Entry> {
    let Ok(reader) = std::fs::read_dir(long_path(path)) else {
        return Vec::new();
    };
    let mut entries: Vec<Entry> = reader
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| Entry::load(entry.path()))
        .collect();
    sort(&mut entries, SortKey::Name, true);
    entries
}

/// What the list is ordered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Date,
    Size,
}

/// Orders rows the way the design's headers do: folders first, then the key,
/// then the name as a stable tie-break.
pub fn sort(entries: &mut [Entry], key: SortKey, ascending: bool) {
    entries.sort_by(|a, b| {
        let folders = b.folder.cmp(&a.folder);
        if folders != std::cmp::Ordering::Equal {
            return folders;
        }
        let primary = match key {
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Date => a.modified.cmp(&b.modified),
            SortKey::Size => a.size.cmp(&b.size),
        };
        let primary = if ascending {
            primary
        } else {
            primary.reverse()
        };
        if primary != std::cmp::Ordering::Equal {
            return primary;
        }
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        return format!("{bytes} 字节");
    }
    let (scaled, unit) = if value < KB * KB {
        (value / KB, "KB")
    } else if value < KB * KB * KB {
        (value / (KB * KB), "MB")
    } else if value < KB * KB * KB * KB {
        (value / (KB * KB * KB), "GB")
    } else {
        (value / (KB * KB * KB * KB), "TB")
    };
    let text = match unit {
        "KB" if scaled < 10.0 => format!("{scaled:.2}"),
        "KB" if scaled < 100.0 => format!("{scaled:.1}"),
        "KB" => format!("{scaled:.0}"),
        _ if scaled < 10.0 => format!("{scaled:.2}"),
        _ => format!("{scaled:.1}"),
    };
    format!("{text} {unit}")
}

/// A date as the column shows it: recent days relative, older ones absolute.
pub fn format_time(seconds: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if now > seconds {
        let age = now - seconds;
        match age {
            0..=59 => return "刚刚".into(),
            60..=3599 => return format!("{} 分钟前", age / 60),
            3600..=86_399 => return format!("{} 小时前", age / 3600),
            86_400..=172_799 => return "昨天".into(),
            _ => {}
        }
        let days = age / 86_400;
        if days < 7 {
            return format!("{days} 天前");
        }
        if days < 30 {
            return format!("{} 周前", days / 7);
        }
    }
    format_absolute(seconds)
}

pub fn format_absolute(seconds: u64) -> String {
    let Some((year, month, day, hour, minute)) = local_parts(seconds) else {
        return "—".into();
    };
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Whether a path points to an executable/shortcut whose real Windows Shell
/// application icon should be loaded via `load_icon`.
#[must_use]
pub fn path_uses_shell_icon(path: &Path) -> bool {
    const SHELL_ICON_EXTS: &[&str] = &[
        "exe", "lnk", "msi", "ico", "url", "appref-ms", "scr", "cpl", "bat", "cmd",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SHELL_ICON_EXTS.iter().any(|k| k.eq_ignore_ascii_case(ext)))
}

/// The type column's label, from the extension and the family.
pub fn type_label(name: &str, kind: FileKind) -> String {
    let extension = name
        .rsplit_once('.')
        .map(|(_, tail)| tail.to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "lnk" => return "快捷方式".into(),
        "url" => return "网页快捷方式".into(),
        "exe" => return "应用程序".into(),
        "msi" => return "安装程序".into(),
        "bat" | "cmd" => return "批处理脚本".into(),
        _ => {}
    }
    match kind {
        FileKind::Folder => "文件夹".into(),
        FileKind::Image => match extension.as_str() {
            "png" => "PNG 图片".into(),
            "jpg" | "jpeg" => "JPEG 图片".into(),
            "gif" => "GIF 图片".into(),
            "webp" => "WebP 图片".into(),
            "svg" => "SVG 图片".into(),
            _ => "图片".into(),
        },
        FileKind::Video => "视频".into(),
        FileKind::Audio => "音频".into(),
        FileKind::Pdf => "PDF 文档".into(),
        FileKind::Code => match extension.as_str() {
            "md" | "markdown" => "Markdown".into(),
            "rs" => "Rust 源码".into(),
            "js" => "JavaScript".into(),
            "ts" => "TypeScript".into(),
            "json" => "JSON".into(),
            "html" => "HTML".into(),
            "css" => "样式表".into(),
            "py" => "Python".into(),
            _ => "代码".into(),
        },
        FileKind::Archive => "压缩包".into(),
        FileKind::Design => match extension.as_str() {
            "psd" => "Photoshop".into(),
            "ai" => "Illustrator".into(),
            "sketch" => "Sketch".into(),
            "fig" => "Figma".into(),
            _ => "设计稿".into(),
        },
        FileKind::Sheet => match extension.as_str() {
            "csv" => "CSV 表格".into(),
            "xls" => "Excel 97-2003".into(),
            _ => "Excel 表格".into(),
        },
        FileKind::Doc => match extension.as_str() {
            "docx" => "Word 文档".into(),
            "doc" => "Word 97-2003".into(),
            "txt" => "文本文档".into(),
            "rtf" => "RTF 文档".into(),
            _ => "文档".into(),
        },
    }
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// A destination: home, a pinned folder, the recycle bin.
    Place,
    /// A section heading.
    Group,
    /// A drive, with its fill level.
    Disk,
    /// The hairline between sections.
    Divider,
}

pub struct SidebarRow {
    pub kind: RowKind,
    pub label: String,
    pub icon: Option<Ico>,
    pub path: Option<PathBuf>,
    pub badge: String,
    pub used: String,
    pub ratio: f32,
    /// Top of the row, measured from the sidebar's own top (below the title bar).
    pub y: f32,
    pub h: f32,
    pub selected: bool,
    /// True for user-pinned folders (can be unpinned/reordered via context menu).
    pub pinned: bool,
}

fn pins_file_path() -> Option<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(dir).join("Winova").join("fileman-pins.json"))
}

/// Loads user-pinned sidebar folders from `%LOCALAPPDATA%\Winova\fileman-pins.json`.
#[must_use]
pub fn load_sidebar_pins() -> Vec<PathBuf> {
    let Some(path) = pins_file_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text)
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

/// Persists user-pinned sidebar folders atomically to `fileman-pins.json`.
pub fn save_sidebar_pins(pins: &[PathBuf]) {
    let Some(path) = pins_file_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let list: Vec<String> = pins
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Builds the sidebar in macOS Finder order: Recents + Favorites (defaults +
/// user-pinned folders), Devices (drives with usage bars), Recycle Bin, and
/// Settings pinned at the bottom.
pub fn sidebar(home: &Path, cwd: &Path, height: f32, pins: &[PathBuf]) -> Vec<SidebarRow> {
    let mut rows: Vec<SidebarRow> = Vec::new();
    let mut y = 9.0f32;
    let mk = |kind: RowKind, label: &str, h: f32, y: f32| SidebarRow {
        kind,
        label: label.to_string(),
        icon: None,
        path: None,
        badge: String::new(),
        used: String::new(),
        ratio: 0.0,
        y,
        h,
        selected: false,
        pinned: false,
    };

    rows.push(mk(RowKind::Group, "个人收藏", 24.0, y));
    y += 24.0;

    let mut recents = mk(RowKind::Place, "最近使用", 30.0, y);
    recents.icon = Some(Ico::Doc);
    recents.path = Some(PathBuf::from(RECENTS_PATH));
    recents.selected = is_recents(cwd);
    rows.push(recents);
    y += 30.0;

    let mut inbox = mk(RowKind::Place, "暂存与大文件", 30.0, y);
    inbox.icon = Some(Ico::Folder);
    inbox.path = Some(PathBuf::from(INBOX_PATH));
    inbox.selected = is_inbox(cwd);
    rows.push(inbox);
    y += 30.0;

    let mut top = mk(RowKind::Place, "首页", 30.0, y);
    top.icon = Some(Ico::Home);
    top.path = Some(home.to_path_buf());
    top.selected = cwd == home;
    rows.push(top);
    y += 30.0;

    for (label, icon, folder) in [
        ("桌面", Ico::Folder, "Desktop"),
        ("下载", Ico::Download, "Downloads"),
        ("文档", Ico::Doc, "Documents"),
        ("图片", Ico::Image, "Pictures"),
        ("音乐", Ico::Music, "Music"),
    ] {
        let mut row = mk(RowKind::Place, label, 30.0, y);
        row.icon = Some(icon);
        let path = home.join(folder);
        row.selected = cwd == path && path.exists();
        row.path = Some(path);
        rows.push(row);
        y += 30.0;
    }

    for pin in pins {
        let label = pin
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| pin.to_string_lossy().into_owned());
        let mut row = mk(RowKind::Place, &label, 30.0, y);
        row.icon = Some(Ico::Folder);
        row.selected = cwd == pin;
        row.path = Some(pin.clone());
        row.pinned = true;
        rows.push(row);
        y += 30.0;
    }

    y += 8.0;
    rows.push(mk(RowKind::Group, "设备", 26.0, y));
    y += 26.0;

    let special = is_recents(cwd)
        || is_inbox(cwd)
        || muelle_shell::recycle_bin::is_bin(&cwd.to_string_lossy());
    for root in drive_roots() {
        let letter = root.to_string_lossy().trim_end_matches('\\').to_string();
        let label = format!("{} ({letter})", volume_label(&root));
        let mut row = mk(RowKind::Disk, &label, 38.0, y);
        if let Some((free, total)) = free_space(&root) {
            let used = total.saturating_sub(free);
            row.used = format!("{} / {}", format_size(used), format_size(total));
            row.ratio = if total > 0 {
                used as f32 / total as f32
            } else {
                0.0
            };
        }
        row.selected = !special && cwd.starts_with(&root);
        row.path = Some(root);
        rows.push(row);
        y += 38.0;
    }

    y += 10.0;
    rows.push(mk(RowKind::Divider, "", 1.0, y));
    y += 12.0;
    let mut bin = mk(RowKind::Place, "回收站", 30.0, y);
    bin.icon = Some(Ico::Trash);
    bin.path = Some(PathBuf::from(muelle_shell::recycle_bin::PARSING_NAME));
    bin.selected = muelle_shell::recycle_bin::is_bin(&cwd.to_string_lossy());
    rows.push(bin);

    // Settings belongs to the bottom edge, above the merged bottom bar.
    let settings_y = (height - 40.0).max(y + 38.0);
    let mut settings = mk(RowKind::Place, "设置", 30.0, settings_y);
    settings.icon = Some(Ico::Settings);
    rows.push(settings);
    rows
}

/// `C:\`, `D:\`, … in the order Windows reports them.
pub fn drive_roots() -> Vec<PathBuf> {
    // SAFETY: the call takes no arguments and has no side effects.
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| PathBuf::from(format!("{}:\\", (b'A' + bit as u8) as char)))
        .collect()
}

pub fn volume_label(root: &Path) -> String {
    let wide = HSTRING::from(root.as_os_str());
    let mut buffer = [0u16; 64];
    // SAFETY: the path and buffer outlive the call; the buffer's length is
    // handed to Windows rather than its capacity.
    let label = unsafe {
        GetVolumeInformationW(&wide, Some(&mut buffer), None, None, None, None)
            .map(|()| {
                let end = buffer.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&buffer[..end])
            })
            .unwrap_or_default()
    };
    if label.is_empty() {
        "本地磁盘".into()
    } else {
        label
    }
}

pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    let wide = HSTRING::from(path.as_os_str());
    let mut free = 0u64;
    let mut total = 0u64;
    // SAFETY: every out-parameter is a live stack slot for the call's duration.
    unsafe {
        GetDiskFreeSpaceExW(&wide, Some(&mut free), Some(&mut total), None).ok()?;
    }
    (total > 0).then_some((free, total))
}

// ---------------------------------------------------------------------------
// Breadcrumbs
// ---------------------------------------------------------------------------

pub struct Crumb {
    pub label: String,
    pub path: Option<PathBuf>,
    /// The separator between two crumbs, which is one crumb of its own.
    pub separator: bool,
}

/// The path split into clickable pieces, with the drive label resolved.
pub fn crumbs(path: &Path) -> Vec<Crumb> {
    if is_recents(path) {
        return vec![Crumb {
            label: "最近使用".into(),
            path: Some(path.to_path_buf()),
            separator: false,
        }];
    }
    if is_inbox(path) {
        return vec![Crumb {
            label: "暂存与大文件".into(),
            path: Some(path.to_path_buf()),
            separator: false,
        }];
    }
    if muelle_shell::recycle_bin::is_bin(&path.to_string_lossy()) {
        // A shell namespace has no components to walk: one pill, its own name.
        return vec![Crumb {
            label: "回收站".into(),
            path: Some(path.to_path_buf()),
            separator: false,
        }];
    }
    let mut out = Vec::new();
    let mut accumulated = PathBuf::new();
    // An archive is a place with two halves: the file on disk, then the path
    // inside it. `Path::iter` would read the `!` as part of one long name.
    let (outer, inner) = match crate::archive::archive_of(path) {
        Some((archive, inner)) => (archive, inner),
        None => (path.to_path_buf(), String::new()),
    };    let parts: Vec<PathBuf> = outer.iter().map(PathBuf::from).collect();
    let last = parts.len().saturating_sub(1);
    for (index, part) in parts.iter().enumerate() {
        accumulated.push(part);
        // `Path::iter` yields the drive prefix ("G:") and the root directory
        // ("\") as separate components. The root belongs to the drive crumb,
        // not to a crumb of its own.
        if index > 0 && part.to_string_lossy() == "\\" {
            continue;
        }
        let (label, crumb_path) = if index == 0 {
            let root = PathBuf::from(format!("{}\\", accumulated.display()));
            let letter = accumulated.display().to_string();
            let letter = letter.trim_end_matches('\\');
            (format!("{} ({letter})", volume_label(&root)), root)
        } else {
            (part.to_string_lossy().into_owned(), accumulated.clone())
        };
        out.push(Crumb {
            label,
            path: Some(crumb_path),
            separator: false,
        });
        if index < last {
            out.push(Crumb {
                label: "›".into(),
                path: None,
                separator: true,
            });
        }
    }
    // The archive's own path, one crumb per level: each clickable, each with
    // a separator before it.
    let mut inside = String::new();
    for part in inner.split('/').filter(|part| !part.is_empty()) {
        out.push(Crumb {
            label: "›".into(),
            path: None,
            separator: true,
        });
        if !inside.is_empty() {
            inside.push('/');
        }
        inside.push_str(part);
        out.push(Crumb {
            label: part.to_owned(),
            path: Some(crate::archive::join(&outer, &inside)),
            separator: false,
        });
    }
    // The last separator belongs to nothing: the crumb before it is the place.
    if out.last().is_some_and(|crumb| crumb.separator) {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// Time conversion
// ---------------------------------------------------------------------------

/// Seconds since the Unix epoch from a FILETIME (100 ns ticks since 1601).
fn file_time_seconds(stamp: FILETIME) -> u64 {
    let ticks = ((stamp.dwHighDateTime as u64) << 32) | stamp.dwLowDateTime as u64;
    ticks
        .saturating_div(10_000_000)
        .saturating_sub(11_644_473_600)
}

/// Year, month, day, hour, minute in local time.
fn local_parts(seconds: u64) -> Option<(u16, u16, u16, u16, u16)> {
    use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows::Win32::System::Time::FileTimeToSystemTime;

    let ticks = seconds
        .saturating_add(11_644_473_600)
        .saturating_mul(10_000_000);
    let stamp = FILETIME {
        dwLowDateTime: (ticks & 0xffff_ffff) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME::default();
    let mut parts = windows::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: both calls fill the out-parameter they are given.
    unsafe {
        FileTimeToLocalFileTime(&stamp, &mut local).ok()?;
        FileTimeToSystemTime(&local, &mut parts).ok()?;
    }
    Some((
        parts.wYear,
        parts.wMonth,
        parts.wDay,
        parts.wHour,
        parts.wMinute,
    ))
}

/// A parent level in the column view.
///
/// The live folder is not stored here — it stays in `App`'s own fields, so
/// everything that already works on the listing (selection, rename, search,
/// drag) keeps working unchanged. These are the levels behind it, and they are
/// derived from the live folder's path on load rather than carried across
/// navigations: whatever is in this vector is an ancestor of what is on screen.
#[derive(Clone)]
pub struct ColumnView {
    pub entries: Vec<Entry>,
    /// The row the user came through — the live folder's own entry, drawn as a
    /// trail rather than as a selection: the live column owns the real one.
    pub focus: Option<usize>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_path_prefixes_disk_and_unc_only_past_threshold() {
        use super::long_path;
        let short = std::path::Path::new(r"C:\Users\test\a.txt");
        assert_eq!(long_path(short).as_ref(), short);

        // 240+ chars absolute disk path gains \\?\ verbatim prefix.
        let deep = format!(r"C:\deep\{}\file.txt", "a".repeat(240));
        let lp = long_path(std::path::Path::new(&deep));
        assert!(lp.to_string_lossy().starts_with(r"\\?\C:\deep\"));
        // Idempotent on already verbatim paths.
        let twice = long_path(lp.as_ref());
        assert_eq!(twice, lp);
        assert_eq!(lp.to_string_lossy().matches(r"\\?\").count(), 1);

        // UNC path uses \\?\UNC\ prefix; relative path is never rewritten.
        let unc = format!(r"\\server\share\{}\f.bin", "d".repeat(240));
        let lu = long_path(std::path::Path::new(&unc));
        assert!(lu.to_string_lossy().starts_with(r"\\?\UNC\server\share\"));
        let rel = format!(r"rel\folder\{}\f.bin", "d".repeat(240));
        assert_eq!(
            long_path(std::path::Path::new(&rel)).as_ref(),
            std::path::Path::new(&rel)
        );
    }

    #[test]
    fn shortcut_display_hides_only_lnk_and_keeps_real_name() {
        let entry = super::Entry {
            name: "Photoshop.lnk".into(),
            path: std::path::PathBuf::from("C:\\Tools\\Photoshop.lnk"),
            folder: false,
            hidden: false,
            size: 0,
            modified: None,
            kind: muelle_ui::FileKind::Code,
            origin: None,
        };
        assert!(entry.is_shortcut());
        assert!(entry.uses_shell_icon());
        assert_eq!(entry.display_name(), "Photoshop");
        assert_eq!(entry.type_text(), "快捷方式");
        assert_eq!(entry.name, "Photoshop.lnk");

        let folder = super::Entry {
            name: "v1.2.lnk".into(),
            folder: true,
            ..entry.clone()
        };
        assert!(!folder.is_shortcut());
        assert_eq!(folder.display_name(), "v1.2.lnk");
    }
    use super::*;

    #[test]
    fn sidebar_includes_recents_and_user_pins() {
        let home = std::env::temp_dir();
        let pin = home.clone();
        let rows = sidebar(&home, Path::new(RECENTS_PATH), 720.0, &[pin.clone()]);
        assert!(
            rows.iter()
                .any(|r| r.label == "最近使用" && r.selected && !r.pinned)
        );
        assert!(
            rows.iter()
                .any(|r| r.pinned && r.path.as_deref() == Some(pin.as_path()))
        );
    }

    #[test]
    fn recents_crumbs_show_single_label() {
        let items = crumbs(Path::new(RECENTS_PATH));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "最近使用");
        assert!(is_recents(Path::new(RECENTS_PATH)));
    }

    #[test]
    fn inbox_sidebar_sits_below_recents_and_has_breadcrumb() {
        let home = std::env::temp_dir();
        let cwd = PathBuf::from(INBOX_PATH);
        assert!(is_inbox(&cwd) && is_inbox(Path::new("WINOVA:INBOX")));
        assert!(!is_inbox(Path::new(RECENTS_PATH)));

        let rows = sidebar(&home, &cwd, 720.0, &[]);
        let rec_pos = rows.iter().position(|r| r.label == "最近使用").unwrap();
        let inbox_pos = rows.iter().position(|r| r.label == "暂存与大文件").unwrap();
        assert_eq!(inbox_pos, rec_pos + 1, "inbox sits immediately below recents");
        let row = &rows[inbox_pos];
        assert!(row.selected);
        assert_eq!(row.path.as_deref(), Some(Path::new(INBOX_PATH)));

        let items = crumbs(&cwd);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "暂存与大文件");
    }

    fn fake_file(name: &str, size: u64, modified: Option<u64>) -> Entry {
        Entry {
            name: name.to_string(),
            path: PathBuf::from(format!("C:\\tmp\\{name}")),
            folder: false,
            hidden: false,
            size,
            modified,
            kind: FileKind::of(name, false),
            origin: None,
        }
    }

    #[test]
    fn inbox_filter_rules_match_spec() {
        let now = 1_000_000_000u64;
        assert!(InboxFilter::All.accepts(&fake_file("notes.txt", 10, None), now));
        for name in ["a.exe", "b.MSI", "c.zip", "d.Rar", "e.7z"] {
            assert!(InboxFilter::Installers.accepts(&fake_file(name, 10, None), now), "{name}");
        }
        assert!(!InboxFilter::Installers.accepts(&fake_file("f.dmg", 10, None), now));
        assert!(!InboxFilter::Installers.accepts(&fake_file("doc.pdf", 10, None), now));

        assert!(!InboxFilter::Large.accepts(&fake_file("eq.exe", 50 * 1024 * 1024, None), now));
        assert!(InboxFilter::Large.accepts(&fake_file("gt.exe", 50 * 1024 * 1024 + 1, None), now));

        assert!(InboxFilter::Stale.accepts(
            &fake_file("old.txt", 10, Some(now - 14 * 86_400 - 60)),
            now
        ));
        assert!(!InboxFilter::Stale.accepts(
            &fake_file("recent.txt", 10, Some(now - 10 * 86_400)),
            now
        ));
        assert!(!InboxFilter::Stale.accepts(&fake_file("unknown.txt", 10, None), now));
    }

    #[test]
    fn collect_inbox_dir_caps_depth_two_and_skips_hidden_and_desktop_ini() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW,
        };
        let root = std::env::temp_dir().join(format!(
            "winova-inbox-model-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        std::fs::create_dir_all(root.join("hdir")).unwrap();
        std::fs::write(root.join("top.exe"), b"1").unwrap();
        std::fs::write(root.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        std::fs::write(root.join("sub").join("mid.zip"), b"2").unwrap();
        std::fs::write(root.join("sub").join("deep").join("low.exe"), b"3").unwrap();
        std::fs::write(root.join("hdir").join("inside.exe"), b"4").unwrap();
        std::fs::write(root.join("hfile.txt"), b"5").unwrap();

        // SAFETY: valid paths in this test's own temp folder.
        unsafe {
            let hdir_w = HSTRING::from(root.join("hdir").as_os_str());
            let hfile_w = HSTRING::from(root.join("hfile.txt").as_os_str());
            let _ = SetFileAttributesW(&hdir_w, FILE_ATTRIBUTE_HIDDEN);
            let _ = SetFileAttributesW(&hfile_w, FILE_ATTRIBUTE_HIDDEN);
        }

        let mut found = Vec::new();
        collect_inbox_dir(&root, 1, 2, &mut found);
        let mut names: Vec<&str> = found.iter().map(|e| e.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["mid.zip", "top.exe"], "depth<=2, hidden & desktop.ini skipped");
        let _ = std::fs::remove_dir_all(&root);
    }
}
