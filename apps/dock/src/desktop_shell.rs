#![allow(dead_code)]
//! Shell behavior for the desktop icon layer: enumerating the two desktop
//! folders plus the virtual "This PC" / "Recycle Bin" items, opening them,
//! the system context menu, and file operations through `IFileOperation`.
//!
//! The layout math (grid, hit test, rubber band, selection, persistence) is
//! pure and unit-tested; the COM calls need an initialized STA on the calling
//! thread and are exercised for real by the main agent with Explorer stopped.
//!
//! User-facing strings live here as constants for now: `strings.rs` is owned
//! by another agent and will absorb them at wiring time.

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};
use muelle_shell::{icon_cache::IconCache, icons::IconImage, recycle_bin};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
            MOVEFILE_COPY_ALLOWED, MoveFileExW,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER},
        },
        UI::{
            Shell::{
                FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOFX_RECYCLEONDELETE, FOLDERID_Desktop,
                FOLDERID_PublicDesktop, FileOperation, IContextMenu3, IFileOperation, IShellItem,
                KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName, SHGetKnownFolderPath,
                SIGDN_NORMALDISPLAY, ShellExecuteW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, HWND_TOPMOST, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SetWindowPos, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{HSTRING, w},
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Shell namespace path of "This PC".
pub const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
/// Shell namespace path of the Recycle Bin (shared with `muelle-shell`).
pub const RECYCLE_BIN: &str = recycle_bin::PARSING_NAME;
/// Base name for Ctrl+Shift+N. Localized strings move to `strings.rs` later.
pub const NEW_FOLDER_BASE: &str = "新建文件夹";

/// Grid cell metrics in logical pixels (96 DPI). The renderer and the hit
/// test share them so a click can never land on a different cell than drawn.
pub const CELL_W: f32 = 96.0;
pub const CELL_H: f32 = 104.0;
pub const ORIGIN_X: f32 = 6.0;
pub const ORIGIN_Y: f32 = 6.0;
/// Icon side in logical pixels; the shell is asked for 2× for high DPI.
pub const ICON_LOGICAL: f32 = 48.0;
pub const ICON_PX: u32 = 96;
/// Label font size in logical points.
///
/// 11 read as a size class too small on a dense desktop: at 96 DPI the glyphs
/// came out 15 px tall with a 14 px line gap, so two lines of a Chinese name
/// touched and the whole column looked like a smudge of grey. 12.5 is what
/// Explorer's 9 pt sits at once its icon text is measured in points rather
/// than pixels, and it keeps two lines inside the cell.
pub const LABEL_FONT: f32 = crate::type_scale::BODY;
/// How far apart two label lines sit, as a multiple of the font size.
///
/// At 11 pt the desktop's labels were stacked at 1.28 — 14 px apart — which is
/// a body-copy leading, not a caption's: two lines of a long Chinese name read
/// as one block. 1.30 of 12.5 is 16 px, enough air for the smaller of the two
/// scripts.
pub const LABEL_LINE: f32 = 1.26;
/// Width a label wraps in: the cell less a gutter, so the widest glyph never
/// touches the column beside it.
pub const LABEL_WIDTH: f32 = CELL_W - 10.0;
/// Distance from the cell's top edge to the first label line.
pub const LABEL_TOP: f32 = 8.0 + ICON_LOGICAL + 6.0;

/// First menu command id handed to `QueryContextMenu`.
const CMD_FIRST: u32 = 1;
const CMD_LAST: u32 = 0x7FFF;

thread_local! {
    /// The context menu being tracked right now. Kept in its own cell (not in
    /// the window state) because `TrackPopupMenuEx` runs a modal loop that
    /// re-enters the window procedure while the state is still borrowed.
    static MENU_CTX: std::cell::RefCell<Option<IContextMenu3>> = const { std::cell::RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

/// One desktop icon. `parsing` is a filesystem path or a `::{GUID}` namespace
/// path; everything the shell does with the item goes through it.
#[derive(Clone, Debug)]
pub struct DesktopItem {
    pub name: String,
    pub parsing: String,
    pub is_folder: bool,
    pub icon: Option<IconImage>,
}

impl DesktopItem {
    /// Virtual items (This PC, Recycle Bin) have no filesystem path: they can
    /// be opened but not renamed, recycled or dragged.
    #[must_use]
    pub fn is_virtual(&self) -> bool {
        is_virtual(&self.parsing)
    }
}

#[must_use]
pub fn is_virtual(parsing: &str) -> bool {
    parsing.starts_with("::")
}

// ---------------------------------------------------------------------------
// Grid layout (pure)
// ---------------------------------------------------------------------------

/// Placement rules live in `muelle-files-view`, shared with every other surface
/// that puts files on a grid. They used to be written here and again in the
/// browse window; only the numbers differ, so only the numbers stay here.
pub use muelle_files_view::Cell;

/// The desktop's grid: 96 × 104 cells starting 6 px in from the work area.
const GRID: muelle_files_view::Metrics =
    muelle_files_view::Metrics::new(CELL_W, CELL_H, ORIGIN_X, ORIGIN_Y);

/// How many rows fit in a window of `height` logical pixels. At least one,
/// so a tiny preview still places items instead of dividing by zero.
#[must_use]
pub fn grid_rows(height: f32) -> usize {
    GRID.rows(height)
}

/// Column-major auto arrangement, as the Windows desktop fills: top to
/// bottom, then the next column to the right.
#[must_use]
pub fn auto_cell(index: usize, rows: usize) -> Cell {
    muelle_files_view::auto(index, rows, muelle_files_view::Dir::Column)
}

/// Left/top/right/bottom of a cell in logical pixels.
#[must_use]
pub fn cell_rect(cell: Cell) -> (f32, f32, f32, f32) {
    GRID.rect(cell)
}

/// The cell under a point, clamped to the grid (a drop past the last row
/// lands on the last row instead of nowhere).
#[must_use]
pub fn cell_at(x: f32, y: f32, rows: usize) -> Cell {
    GRID.at(x, y, rows)
}

/// Which item a point lands on, if any.
#[must_use]
pub fn hit_test(x: f32, y: f32, cells: &[Cell]) -> Option<usize> {
    GRID.hit(x, y, cells)
}

/// Item indices in visual reading order (column-major), the order a Shift
/// range or an arrow key walks.
#[must_use]
pub fn visual_order(cells: &[Cell]) -> Vec<usize> {
    muelle_files_view::order(cells)
}

/// Places every item: saved cells first (when still on screen and not taken
/// twice), then the remaining items in column-major order around them.
#[must_use]
pub fn assign_cells(names: &[String], saved: &HashMap<String, Cell>, rows: usize) -> Vec<Cell> {
    muelle_files_view::assign(names, saved, rows)
}

/// True when `cell`'s logical rectangle overlaps any blocked widget rectangle.
#[must_use]
pub fn cell_overlaps_any(cell: Cell, blocked: &[(f32, f32, f32, f32)]) -> bool {
    if blocked.is_empty() {
        return false;
    }
    let (cl, ct, cw, ch) = cell_rect(cell);
    let (cr, cb) = (cl + cw, ct + ch);
    blocked
        .iter()
        .any(|&(bl, bt, br, bb)| cr > bl && cl < br && cb > bt && ct < bb)
}

/// Assigns desktop grid cells while skipping cells occluded by desktop widgets.
/// Saved positions that fall under a widget are smoothly moved to the nearest
/// unblocked free cell (without overwriting the saved file until dragged).
#[must_use]
pub fn assign_cells_avoiding(
    names: &[String],
    saved: &HashMap<String, Cell>,
    rows: usize,
    blocked: &[(f32, f32, f32, f32)],
) -> Vec<Cell> {
    let base = muelle_files_view::assign(names, saved, rows);
    if blocked.is_empty() || rows == 0 {
        return base;
    }
    let mut occupied: HashSet<Cell> = HashSet::new();
    let mut out = Vec::with_capacity(base.len());
    for cell in base {
        let mut target = cell;
        if cell_overlaps_any(target, blocked) || occupied.contains(&target) {
            let mut found = None;
            'search: for col in 0..64 {
                for row in 0..rows {
                    let candidate = Cell {
                        col,
                        row: row as u32,
                    };
                    if !occupied.contains(&candidate) && !cell_overlaps_any(candidate, blocked) {
                        found = Some(candidate);
                        break 'search;
                    }
                }
            }
            if let Some(c) = found {
                target = c;
            }
        }
        occupied.insert(target);
        out.push(target);
    }
    out
}

/// The free cell closest to `target` for a drag drop: rings of growing
/// Chebyshev radius, deterministic order inside each ring.
#[must_use]
pub fn nearest_free(target: Cell, occupied: &HashSet<Cell>, rows: usize) -> Cell {
    muelle_files_view::nearest_free(target, occupied, rows)
}

// ---------------------------------------------------------------------------
// Selection (pure)
// ---------------------------------------------------------------------------

pub use muelle_files_view::{band_rect, click_selection};

/// Items whose cell intersects the rubber band.
#[must_use]
pub fn band_hits(cells: &[Cell], band: (f32, f32, f32, f32)) -> Vec<usize> {
    GRID.band_hits(cells, band)
}

// ---------------------------------------------------------------------------
// Labels (pure)
// ---------------------------------------------------------------------------

/// Whether a character occupies a full em (CJK and other wide scripts).
fn is_wide(ch: char) -> bool {
    matches!(ch as u32,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFD)
}

/// Estimated width of one character, for layout that has to stay pure.
///
/// A full em for a wide (CJK) character and 0.55 em otherwise. Deliberately on
/// the generous side: an overestimate elides a little early, an underestimate
/// lets the renderer cut the end of the text instead.
pub(crate) fn char_width(ch: char, font: f32) -> f32 {
    if is_wide(ch) { font } else { font * 0.55 }
}

pub(crate) fn text_width(text: &str, font: f32) -> f32 {
    text.chars().map(|ch| char_width(ch, font)).sum()
}

/// Wraps a label into at most two lines of `max_width` logical pixels,
/// ellipsizing the second line when the name is longer. Widths are estimated
/// per character (a full em for CJK, 0.55 em otherwise) so the function stays
/// pure; the renderer elides each line again with DirectWrite metrics.
#[must_use]
pub fn wrap_label(text: &str, max_width: f32, font: f32) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    if text_width(text, font) <= max_width {
        return vec![text.to_owned()];
    }
    let mut first = String::new();
    let mut width = 0.0;
    let mut rest = text;
    for (byte, ch) in text.char_indices() {
        let w = char_width(ch, font);
        if width + w > max_width {
            rest = &text[byte..];
            break;
        }
        first.push(ch);
        width += w;
        rest = &text[byte + ch.len_utf8()..];
    }
    // Prefer breaking after a space when one sits near the end of the line.
    if let Some(space) = first.rfind(' ')
        && first.len() - space <= first.len() / 2
    {
        rest = &text[space + 1..];
        first.truncate(space);
    }
    let mut second: String = rest.chars().take_while(|&ch| ch != '\n').collect();
    if text_width(&second, font) > max_width {
        let ellipsis = '…';
        let budget = max_width - char_width(ellipsis, font);
        let mut cut = String::new();
        let mut w = 0.0;
        for ch in second.chars() {
            let cw = char_width(ch, font);
            if w + cw > budget {
                break;
            }
            cut.push(ch);
            w += cw;
        }
        cut.push(ellipsis);
        second = cut;
    }
    vec![first, second]
}

// ---------------------------------------------------------------------------
// Names (pure)
// ---------------------------------------------------------------------------

/// Whether `name` is a legal file name for a rename: Explorer's rules.
/// Lives in `muelle-files-view`, which the browse window calls too.
pub use muelle_files_view::valid_rename;

/// A folder name that does not collide with `existing`: the base name, then
/// "base (2)", "base (3)", … as Explorer numbers them.
#[must_use]
pub fn unique_folder_name(existing: &[String]) -> String {
    let taken = |name: &str| {
        existing
            .iter()
            .any(|other| other.eq_ignore_ascii_case(name))
    };
    if !taken(NEW_FOLDER_BASE) {
        return NEW_FOLDER_BASE.to_owned();
    }
    for n in 2..=u32::MAX {
        let candidate = format!("{NEW_FOLDER_BASE} ({n})");
        if !taken(&candidate) {
            return candidate;
        }
    }
    NEW_FOLDER_BASE.to_owned()
}

/// Merges the user and the public desktop listings, deduplicating by file
/// name (case-insensitive, as NTFS sees them). The user's copy wins.
#[must_use]
pub fn merge_entries(
    user: Vec<(String, String)>,
    public: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut merged = Vec::new();
    for (name, path) in user.into_iter().chain(public) {
        if seen.insert(name.to_lowercase()) {
            merged.push((name, path));
        }
    }
    merged
}

/// The volume a path lives on: a drive root, or a UNC server+share. Used to
/// decide whether a drop moves (same volume) or copies (across volumes).
fn volume_root(path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        let server = parts.next().filter(|s| !s.is_empty())?;
        let share = parts.next().filter(|s| !s.is_empty())?;
        Some(format!("\\\\{server}\\{share}").to_lowercase())
    } else {
        let root = path.get(..3)?;
        let bytes = root.as_bytes();
        if bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
            Some(root.replace('/', "\\").to_lowercase())
        } else {
            None
        }
    }
}

#[must_use]
pub fn same_volume(a: &str, b: &str) -> bool {
    volume_root(a).is_some() && volume_root(a) == volume_root(b)
}

// ---------------------------------------------------------------------------
// Layout persistence
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct LayoutFile {
    #[serde(default)]
    cells: HashMap<String, Cell>,
    /// Where a free-arrangement icon was dropped, logical work-area pixels.
    #[serde(default)]
    free: HashMap<String, (f32, f32)>,
    #[serde(default)]
    arrange: Arrange,
    /// File-menu rows the user hid (`open`, `print`, `extensions`, `verb:<x>`).
    #[serde(default)]
    hidden: Vec<String>,
    /// Third-party menu verbs met so far, so the customizer can list them
    /// even when the file that carries them is not the one being clicked.
    #[serde(default)]
    verbs: std::collections::BTreeMap<String, String>,
    #[serde(default = "visible_by_default")]
    show_icons: bool,
}

fn visible_by_default() -> bool {
    true
}

/// How the icons are placed.
///
/// `Auto` is the Windows default: icons sit on the grid, in column order, and a
/// drop lands in the nearest free cell. `Free` keeps whatever position the
/// user dropped an icon at, which is what "自由排列" means and what macOS does
/// all the time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arrange {
    #[default]
    Auto,
    Free,
}

/// Everything the desktop remembers between runs.
#[derive(Clone, Debug)]
pub struct DesktopState {
    pub cells: HashMap<String, Cell>,
    pub free: HashMap<String, (f32, f32)>,
    pub arrange: Arrange,
    pub hidden: HashSet<String>,
    pub verbs: std::collections::BTreeMap<String, String>,
    pub show_icons: bool,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            cells: HashMap::new(),
            free: HashMap::new(),
            arrange: Arrange::Auto,
            hidden: HashSet::new(),
            verbs: std::collections::BTreeMap::new(),
            show_icons: true,
        }
    }
}

impl DesktopState {
    fn from_file(file: LayoutFile) -> Self {
        Self {
            cells: file.cells,
            free: file.free,
            arrange: file.arrange,
            hidden: file.hidden.into_iter().collect(),
            verbs: file.verbs,
            show_icons: file.show_icons,
        }
    }

    fn to_file(&self) -> LayoutFile {
        LayoutFile {
            cells: self.cells.clone(),
            free: self.free.clone(),
            arrange: self.arrange,
            hidden: {
                let mut hidden: Vec<String> = self.hidden.iter().cloned().collect();
                hidden.sort();
                hidden
            },
            verbs: self.verbs.clone(),
            show_icons: self.show_icons,
        }
    }
}

/// `%LOCALAPPDATA%\Winova\desktop.json`.
#[must_use]
pub fn layout_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("desktop.json"),
    )
}

/// Reads the saved state; a missing or corrupt file is the default state.
#[must_use]
pub fn load_state_from(path: &Path) -> DesktopState {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LayoutFile>(&bytes).ok())
        .map(DesktopState::from_file)
        .unwrap_or_default()
}

pub fn save_state_to(path: &Path, state: &DesktopState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("no se pudo crear la carpeta de diseño")?;
    }
    let bytes = serde_json::to_vec_pretty(&state.to_file()).context("diseño no serializable")?;
    fs::write(path, bytes).context("no se pudo guardar el diseño del escritorio")
}

#[must_use]
pub fn load_state() -> DesktopState {
    layout_path()
        .map(|path| load_state_from(&path))
        .unwrap_or_default()
}

pub fn save_state(state: &DesktopState) -> Result<()> {
    match layout_path() {
        Some(path) => save_state_to(&path, state),
        None => Err(anyhow!("LOCALAPPDATA no está definido")),
    }
}

/// Reads saved cells; a missing or corrupt file means "arrange automatically".
#[must_use]
pub fn load_layout_from(path: &Path) -> HashMap<String, Cell> {
    load_state_from(path).cells
}

pub fn save_layout_to(path: &Path, cells: &HashMap<String, Cell>) -> Result<()> {
    // Read first: the file also carries the arrangement mode and the menu
    // settings, and writing the cells alone would throw those away.
    let mut state = load_state_from(path);
    state.cells = cells.clone();
    save_state_to(path, &state)
}

#[must_use]
pub fn load_layout() -> HashMap<String, Cell> {
    layout_path()
        .map(|path| load_layout_from(&path))
        .unwrap_or_default()
}

pub fn save_layout(cells: &HashMap<String, Cell>) -> Result<()> {
    match layout_path() {
        Some(path) => save_layout_to(&path, cells),
        None => Err(anyhow!("LOCALAPPDATA no está definido")),
    }
}

// ---------------------------------------------------------------------------
// Shell enumeration (COM; needs an initialized STA)
// ---------------------------------------------------------------------------

/// The user and the public desktop folders, via the known-folder API so a
/// redirected Desktop (OneDrive) is followed.
pub fn desktop_dirs() -> Result<(PathBuf, PathBuf)> {
    let user =
        known_folder(&FOLDERID_Desktop).context("no se encontró el escritorio del usuario")?;
    let public =
        known_folder(&FOLDERID_PublicDesktop).context("no se encontró el escritorio público")?;
    Ok((user, public))
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: The returned string is copied and freed with the allocator
    // that created it.
    unsafe {
        let raw = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        path
    }
}

/// Directory listing as (file name, full path) pairs, skipping hidden and
/// system entries the way Explorer's default view does.
fn read_entries(dir: &Path) -> Vec<(String, String)> {
    use std::os::windows::fs::MetadataExt;
    let Ok(listing) = fs::read_dir(dir) else {
        return Vec::new();
    };
    listing
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == "desktop.ini" {
                return false;
            }
            entry
                .metadata()
                .map(|meta| {
                    let attrs = meta.file_attributes();
                    attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) == 0
                })
                .unwrap_or(false)
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path().to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Every desktop item: This PC and the Recycle Bin first, then the merged
/// folders/files with folders before files, each group by name. Icons come
/// from the shared on-disk cache (the same pipeline as the dock).
///
/// Requires COM on the calling thread; run it off the UI thread.
#[must_use]
pub fn enumerate() -> Vec<DesktopItem> {
    let cache = IconCache::default();
    let mut items = Vec::new();
    let bin_tier = crate::desktop::known_bin_tier()
        .map(usize::from)
        .unwrap_or_else(|| crate::trash::tier_for(recycle_bin::item_count()));
    for (parsing, variant) in [
        (THIS_PC, ""),
        (RECYCLE_BIN, crate::trash::variant(bin_tier)),
    ] {
        if let Some(item) = shell_item(&cache, parsing, variant) {
            items.push(item);
        }
    }
    let mut files = Vec::new();
    if let Ok((user, public)) = desktop_dirs() {
        for (_, path) in merge_entries(read_entries(&user), read_entries(&public)) {
            if let Some(item) = shell_item(&cache, &path, "") {
                files.push(item);
            }
        }
    }
    files.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    items.extend(files);
    items
}

fn shell_item(cache: &IconCache, parsing: &str, variant: &str) -> Option<DesktopItem> {
    // SAFETY: The shell item and its display string live for this call; the
    // string is freed with the shell allocator.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(parsing), None).ok()?;
        let name = item
            .GetDisplayName(SIGDN_NORMALDISPLAY)
            .ok()
            .and_then(|raw| {
                let text = raw.to_string().ok();
                CoTaskMemFree(Some(raw.as_ptr().cast()));
                text
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                Path::new(parsing).file_stem().map_or_else(
                    || parsing.to_owned(),
                    |stem| stem.to_string_lossy().into_owned(),
                )
            });
        let is_folder = item
            .GetAttributes(SFGAO_FOLDER)
            .map(|attrs| attrs.0 & SFGAO_FOLDER.0 != 0)
            .unwrap_or(false);
        // Real filesystem folders wear the file manager's own artwork, so the
        // dock tile and the desktop read as one app. Namespace items (This PC,
        // Recycle Bin) keep their shell icon: they are not folders on disk.
        let folder_art = if is_folder
            && !parsing.starts_with("::")
            && Path::new(parsing).is_dir()
        {
            crate::file_manager::icon().cloned()
        } else {
            None
        };
        let icon = folder_art.or_else(|| {
            // The recycle bin wears Winova's own macOS-style artwork, with a
            // fill level, rather than the shell's system icon.
            if recycle_bin::is_bin(parsing) && crate::trash::is_trash_variant(variant) {
                return crate::trash::icon(crate::trash::tier_of_variant(variant)).cloned();
            }
            cache
                .get_variant(parsing, variant, ICON_PX)
                .ok()
                .map(|visual| visual.icon)
        });
        Some(DesktopItem {
            name,
            parsing: parsing.to_owned(),
            is_folder,
            icon,
        })
    }
}

// ---------------------------------------------------------------------------
// Opening
// ---------------------------------------------------------------------------

/// Opens an item with its registered handler; namespace paths still go through
/// the shell, which is the only thing that can resolve them.
pub fn open(parsing: &str) {
    let parsing = parsing.to_owned();
    // A launch is a registry read plus `CreateProcessW`, but starting a package
    // still takes long enough to be felt, and the dock paints from this thread.
    // The launch gets its own STA so it never has to borrow the UI thread's.
    let spawned = std::thread::Builder::new()
        .name("winova-open".into())
        .spawn(move || {
            // SAFETY: this thread owns its COM apartment for its whole life.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            (|| {
                // The recycle bin is a shell namespace with no host process
                // once Explorer is gone: `ShellExecute` on its class id finds
                // nothing and the double click does nothing at all.
                if muelle_shell::recycle_bin::is_bin(&parsing) {
                    match crate::file_manager::open_recycle_bin() {
                        Ok(()) => return,
                        Err(error) => eprintln!("winova: 回收站未能打开：{error:#}"),
                    }
                }
                match crate::file_manager::open_directory(&parsing) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => {
                        eprintln!("winova: 文件夹未能交给寻访：{error:#}");
                        return;
                    }
                }
                let path = Path::new(&parsing);
                // A packaged app is addressed by its AUMID, not by a file: the
                // shell namespace is what turned that id into an activation, and
                // so does the activation manager — no Explorer involved.
                if let Some(aumid) = parsing.strip_prefix("shell:AppsFolder\\") {
                    match muelle_shell::open::activate_app(aumid, "") {
                        Ok(_) => return,
                        Err(error) => {
                            eprintln!("winova: 无法启动 {aumid}：{error:#}");
                            return;
                        }
                    }
                }
                match muelle_shell::open::open(path) {
                    Ok(_) => {}
                    // A shell namespace item (`::{CLSID}`) has no association
                    // in the registry: the shell's own namespace handler is the
                    // only thing that knows what it is.
                    Err(error) if parsing.starts_with("::") => {
                        // SAFETY: the string lives for the call.
                        unsafe {
                            ShellExecuteW(
                                None,
                                w!("open"),
                                &HSTRING::from(&parsing),
                                None,
                                None,
                                SW_SHOWNORMAL,
                            );
                        }
                        let _ = error;
                    }
                    Err(error) => {
                        eprintln!("winova: 无法打开 {parsing}：{error:#}");
                    }
                }
            })();
            // SAFETY: matching the CoInitializeEx above.
            unsafe {
                CoUninitialize();
            }
        });
    if let Err(error) = spawned {
        eprintln!("winova: 无法启动打开任务：{error}");
    }
}

// ---------------------------------------------------------------------------
// Context menu (the system's own, on our window)
// ---------------------------------------------------------------------------

/// Shows the shell context menu for `parsings` at screen coordinates, and
/// invokes the chosen verb. An empty slice asks for the desktop folder's
/// background menu (New, Display settings, Personalize, …).
///
/// The menu is built by `win_context_menu`: it resolves the shell items, fills
/// an `HMENU` through `IContextMenu::QueryContextMenu` and runs the modal loop
/// in this process. Nothing is injected anywhere.
///
/// Almost all of the cost is third-party shell extensions initialising inside
/// `QueryContextMenu` (measured: 1.7 s cold, 340 ms warm), which is why the
/// caller guards re-entry and reloads the desktop afterwards.
pub fn context_menu(_hwnd: HWND, parsings: &[String], x: i32, y: i32) {
    let started = std::time::Instant::now();
    let items = if parsings.is_empty() {
        match desktop_dirs() {
            Ok((user, _)) => win_context_menu::ShellItems::folder_background(&user),
            Err(error) => {
                eprintln!("[menu] desktop folder: {error:#}");
                return;
            }
        }
    } else {
        win_context_menu::ShellItems::from_paths(parsings)
    };
    let items = match items {
        Ok(items) => items,
        Err(error) => {
            eprintln!("[menu] shell items for {} path(s): {error}", parsings.len());
            return;
        }
    };
    let menu = match win_context_menu::ContextMenu::new(items) {
        Ok(menu) => menu,
        Err(error) => {
            eprintln!("[menu] builder: {error}");
            return;
        }
    };
    match menu.show_at(x, y) {
        Ok(Some(selected)) => {
            let label = selected.menu_item().label_raw.clone();
            match selected.execute() {
                Ok(()) => eprintln!("[menu] {label:?} after {:?}", started.elapsed()),
                Err(error) => eprintln!("[menu] invoke {label:?}: {error}"),
            }
        }
        Ok(None) => eprintln!("[menu] dismissed after {:?}", started.elapsed()),
        Err(error) => eprintln!("[menu] show: {error}"),
    }
}

/// A shell context menu that stays open while Winova draws it.
///
/// The native menu is one `TrackPopupMenuEx` call; a drawn one needs the
/// shell's `IContextMenu` alive from the first frame to the chosen command, so
/// this keeps the session and the rows to draw together.
pub struct DrawnMenu {
    live: win_context_menu::LiveMenu,
    /// Rows for `crate::menu`: shell commands, as Winova draws menus.
    pub items: Vec<crate::menu::MenuItem>,
}

impl DrawnMenu {
    /// Runs the command behind a row's id, as picking it in the native menu
    /// would. `IFileOperation` runs on the shell's worker, so this returns
    /// before the file has moved.
    pub fn invoke(&self, id: u32) {
        if let Err(error) = self.live.invoke(id, None) {
            eprintln!("[menu] invoke {id}: {error}");
        }
    }
}

/// Opens the shell menu for `parsings` and reads it into rows. The caller
/// draws them and, if a row is picked, hands its id back through `invoke`.
pub fn open_drawn_menu(parsings: &[String]) -> Result<DrawnMenu> {
    let items = if parsings.is_empty() {
        let (user, _) = desktop_dirs()?;
        win_context_menu::ShellItems::folder_background(&user)?
    } else {
        win_context_menu::ShellItems::from_paths(parsings)?
    };
    let live = win_context_menu::LiveMenu::open(items, false)?;
    Ok(DrawnMenu {
        items: build_rows(live.items()),
        live,
    })
}

/// Development aid: the background menu as the shell hands it over, one line
/// per row with the command id and verb. The designed groups are keyed on
/// those ids and verbs, so they are read from the shell rather than guessed
/// from localized labels.
pub fn dump_rows() -> anyhow::Result<Vec<String>> {
    let (user, _) = desktop_dirs()?;
    let items = win_context_menu::ShellItems::folder_background(&user)?;
    let live = win_context_menu::LiveMenu::open(items, false)?;
    let mut out = Vec::new();
    dump_items(live.items(), 0, &mut out);
    Ok(out)
}

fn dump_items(items: &[win_context_menu::MenuItem], depth: usize, out: &mut Vec<String>) {
    for item in items {
        if item.is_separator {
            out.push(format!("{}-", "  ".repeat(depth)));
            continue;
        }
        out.push(format!(
            "{}{:#06x} verb={:?} label={:?}{}{}{}",
            "  ".repeat(depth),
            item.id,
            item.command_string,
            item.label,
            if item.is_disabled { " disabled" } else { "" },
            if item.is_checked { " checked" } else { "" },
            if item.is_owner_draw { " owner-draw" } else { "" },
        ));
        if let Some(children) = item.submenu.as_deref() {
            dump_items(children, depth + 1, out);
        }
    }
}

/// Turns shell menu items into menu rows: separators collapsed, accelerator
/// column dropped, and submenus that the shell left empty removed — an empty
/// panel reads as a bug.
fn build_rows(items: &[win_context_menu::MenuItem]) -> Vec<crate::menu::MenuItem> {
    let mut rows: Vec<crate::menu::MenuItem> = Vec::new();
    for item in items {
        if item.is_separator {
            if rows.is_empty() || matches!(rows.last(), Some(crate::menu::MenuItem::Separator)) {
                continue;
            }
            rows.push(crate::menu::MenuItem::Separator);
            continue;
        }
        let label = menu_label(&item.label_raw);
        if label.is_empty() {
            // Owner-drawn rows carry no text in the menu handle; the shell
            // draws them itself, which a drawn menu cannot reproduce.
            if item.is_owner_draw && std::env::var_os("WINOVA_MENU_TRACE").is_some() {
                eprintln!("[menu] skipped an owner-drawn row (id {})", item.id);
            }
            continue;
        }
        match item.submenu.as_deref() {
            Some(children) => {
                let children = build_rows(children);
                if children.is_empty() {
                    continue;
                }
                rows.push(crate::menu::MenuItem::Submenu {
                    label,
                    items: children,
                    enabled: !item.is_disabled,
                    icon: None,
                });
            }
            None => rows.push(crate::menu::MenuItem::Action {
                command: item.id,
                label,
                checked: item.is_checked,
                enabled: !item.is_disabled,
                icon: None,
            }),
        }
    }
    while matches!(rows.last(), Some(crate::menu::MenuItem::Separator)) {
        rows.pop();
    }
    rows
}

/// The row's text: everything before the accelerator column.
fn menu_label(raw: &str) -> String {
    raw.split('\t').next().unwrap_or(raw).trim().to_owned()
}

/// Forwards a menu message to the context menu being tracked, if any. The/// window procedure calls this for `WM_INITMENUPOPUP`, `WM_MEASUREITEM`,
/// `WM_DRAWITEM` and `WM_MENUCHAR`; `None` means "not ours, use DefWindowProc".
pub fn forward_menu_message(msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    MENU_CTX.with(|cell| {
        let borrowed = cell.borrow();
        let context = borrowed.as_ref()?;
        let mut result = LRESULT(0);
        // SAFETY: The context menu is alive while the modal loop runs.
        unsafe {
            context.HandleMenuMsg2(msg, w, l, Some(&mut result)).ok()?;
        }
        Some(result)
    })
}

// ---------------------------------------------------------------------------
// File operations (IFileOperation: progress UI, undo, recycle bin)
// ---------------------------------------------------------------------------

fn file_operation(
    hwnd: HWND,
    flags: windows::Win32::UI::Shell::FILEOPERATION_FLAGS,
) -> Result<IFileOperation> {
    // SAFETY: A standard in-process COM object; every parameter lives for
    // its call.
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        // An ownerless dialog never comes forward (see `dialog_owner`), and it
        // must never be a dock window: the desktop layer lives at the bottom of
        // the Z order and an owned dialog inherits that band.
        let owner = if hwnd.0.is_null() {
            dialog_owner()
        } else {
            hwnd
        };
        if !owner.0.is_null() {
            operation.SetOwnerWindow(owner)?;
        }
        operation.SetOperationFlags(flags)?;
        Ok(operation)
    }
}

/// A hidden 0×0 topmost window that only exists to own the shell's dialogs.
///
/// The shell worker has no window of its own, and an *ownerless* dialog is not
/// brought forward by a process that is not the foreground one: measured on
/// 2026-12-03, "删除文件" opened at the bottom of the stack, right under the
/// window the user was working in, and never surfaced. A topmost owner puts
/// the dialog in the topmost band, because an owned window is stacked directly
/// above its owner.
///
/// It must never be a dock window: the desktop layer lives at the bottom of
/// the Z order, and an owned dialog inherits that band.
pub fn dialog_owner() -> HWND {
    // SAFETY: System window class, no parent, never shown; the worker process
    // exits when the operation is over, which destroys it.
    unsafe {
        let owner = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            windows::core::PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if !owner.0.is_null() {
            let _ = SetWindowPos(
                owner,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        owner
    }
}

fn shell_item_of(parsing: &str) -> Result<IShellItem> {
    // SAFETY: The parsing string lives for the call.
    unsafe {
        SHCreateItemFromParsingName(&HSTRING::from(parsing), None)
            .context("el elemento del shell no se pudo resolver")
    }
}

/// Renames a file or folder. The new name is the display name Explorer shows
/// (extensions stay hidden), which is what `IFileOperation::RenameItem` wants.
pub fn rename(hwnd: HWND, parsing: &str, new_name: &str) -> Result<()> {
    if is_virtual(parsing) || !valid_rename(new_name) {
        return Err(anyhow!("nombre no válido para renombrar"));
    }
    // SAFETY: The item and name live for the call; PerformOperations runs the
    // queued rename with the shell's progress and undo behavior.
    unsafe {
        let operation = file_operation(hwnd, FOF_ALLOWUNDO | FOF_NOCONFIRMATION)?;
        operation.RenameItem(&shell_item_of(parsing)?, &HSTRING::from(new_name), None)?;
        operation.PerformOperations()?;
    }
    Ok(())
}

/// Sends items to the recycle bin (never a permanent delete).
pub fn recycle(hwnd: HWND, parsings: &[String]) -> Result<()> {
    let files: Vec<&String> = parsings.iter().filter(|p| !is_virtual(p)).collect();
    if files.is_empty() {
        return Ok(());
    }
    // SAFETY: Items live for the calls. Keep the shell's own confirmation —
    // deleting must be a deliberate act, not a silent one-keypress send to the
    // bin. `FOF_NOCONFIRMATION` was removed for that reason.
    unsafe {
        let operation = file_operation(hwnd, FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)?;
        for parsing in files {
            operation.DeleteItem(&shell_item_of(parsing)?, None)?;
        }
        operation.PerformOperations()?;
    }
    Ok(())
}

/// Creates a folder inside `dir`, without confirmation (the caller picked
/// the name and enters rename mode right after).
pub fn new_folder(hwnd: HWND, dir: &Path, name: &str) -> Result<()> {
    // SAFETY: The destination item and name live for the call.
    unsafe {
        let operation = file_operation(hwnd, FOF_NOCONFIRMATION)?;
        let destination = shell_item_of(&dir.to_string_lossy())?;
        operation.NewItem(
            &destination,
            FILE_ATTRIBUTE_DIRECTORY.0,
            &HSTRING::from(name),
            None,
            None,
        )?;
        operation.PerformOperations()?;
    }
    Ok(())
}

/// How a transfer treats a name already taken in the destination.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clash {
    /// Replace whatever holds the name.
    Replace,
    /// Leave the clashing items where they are.
    Skip,
    /// Give them the next free " (2)", " (3)"… name.
    KeepBoth,
}

/// Whether `folder` already holds an item under `source`'s name.
#[must_use]
pub fn taken_at(folder: &Path, source: &Path) -> bool {
    source
        .file_name()
        .is_some_and(|name| folder.join(name).exists())
}

/// The name a clash is about, for the prompt's body text.
#[must_use]
pub fn clash_name(source: &Path) -> String {
    source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Lands an external drop on the desktop: move within a volume, copy across
/// volumes, as Explorer does.
///
/// Not through `IFileOperation`: with no running shell its copy engine answers
/// `S_OK` and moves nothing. Measured on 2026-11-27 with Explorer stopped — the
/// log read `[drop] transfer ok` and the file was still in its source folder.
/// `MoveFileExW` is the operation Explorer performs, it needs no shell, and
/// `MOVEFILE_COPY_ALLOWED` gives the same cross-volume behaviour. A name that
/// is already taken gets the " (2)" suffix instead of overwriting.
pub fn drop_transfer(_hwnd: HWND, files: &[String], destination: &Path) -> Result<()> {
    transfer_into(files, destination, false, Clash::KeepBoth)
}

/// Lands a copy of `files` in `destination`, numbering any name already taken
/// (" (2)", " (3)"…) instead of overwriting — the mirror of `drop_transfer`.
///
/// Copies are done here rather than through `IFileOperation`: with no running
/// shell its copy engine answers `S_OK` and moves nothing. Files go through
/// `fs::copy` and folders are walked, so a copy never needs Explorer.
pub fn drop_copy(files: &[String], destination: &Path) -> Result<()> {
    transfer_into(files, destination, true, Clash::KeepBoth)
}

/// Copies or moves `files` into `destination`, applying `policy` to names
/// already taken there. A file already in `destination` is left alone.
///
/// This is the desktop's half of the file browser's "替换 / 跳过 / 保留两者":
/// replacing parks the existing entry at a sibling backup name first and only
/// deletes it after the transfer succeeds (restoring it on failure); moving
/// uses `MoveFileExW` within a volume and falls back to recursive copy + delete
/// when moving a directory across volumes (`MOVEFILE_COPY_ALLOWED` rejects
/// cross-volume directories on Windows).
pub fn transfer_into(
    files: &[String],
    destination: &Path,
    copy: bool,
    policy: Clash,
) -> Result<()> {
    for file in files {
        let source = Path::new(file);
        let Some(name) = source.file_name() else {
            continue;
        };
        // Dropping a file back into the folder it already lives in is not a
        // move. Without this the drop created a " (2)" copy next to the
        // original — which is exactly what a drag that lands on the wallpaper
        // looks like, since the desktop is the source folder too.
        if source.parent().is_some_and(|from| same_folder(from, destination)) {
            continue;
        }
        if is_self_or_descendant(source, destination) {
            return Err(anyhow!(
                "no se puede copiar o mover «{file}» dentro de sí mismo"
            ));
        }
        let source_is_dir = fs::metadata(source).is_ok_and(|meta| meta.is_dir());
        let existing = destination.join(name);
        let mut backup: Option<PathBuf> = None;
        let target = if existing.exists() {
            match policy {
                Clash::Skip => continue,
                Clash::KeepBoth => free_name(destination, name, source_is_dir),
                Clash::Replace => {
                    let parked = park_for_replace(destination, &existing)?;
                    backup = Some(parked);
                    existing
                }
            }
        } else {
            existing
        };

        let result = if copy {
            copy_entry(source, &target)
                .with_context(|| format!("copiar «{file}» a «{}»", target.display()))
        } else {
            move_entry(source, &target, source_is_dir)
                .with_context(|| format!("mover «{file}» a «{}»", target.display()))
        };

        match result {
            Ok(()) => {
                if let Some(parked) = backup {
                    let _ = remove_entry(&parked);
                }
            }
            Err(error) => {
                if let Some(parked) = backup {
                    let _ = remove_entry(&target);
                    let _ = fs::rename(&parked, &target);
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Moves `source` to `target`, falling back to copy + remove when Windows
/// rejects a cross-volume directory move (`ERROR_NOT_SAME_DEVICE`).
fn move_entry(source: &Path, target: &Path, source_is_dir: bool) -> std::io::Result<()> {
    let from = HSTRING::from(source.as_os_str());
    let to = HSTRING::from(target.as_os_str());
    // SAFETY: Both strings outlive the call; the flag makes a cross-volume
    // file move a copy followed by a delete of the source.
    let moved = unsafe { MoveFileExW(&from, &to, MOVEFILE_COPY_ALLOWED) };
    if moved.is_ok() {
        return Ok(());
    }
    let error = moved.unwrap_err();
    const ERROR_NOT_SAME_DEVICE: i32 = 17;
    if source_is_dir && (error.code().0 & 0xFFFF) == ERROR_NOT_SAME_DEVICE {
        copy_entry(source, target)?;
        fs::remove_dir_all(source)?;
        return Ok(());
    }
    Err(std::io::Error::other(error))
}

/// Renames `existing` to a unique sibling name in `folder` so a failed replace
/// can roll back cleanly instead of leaving the user's original gone.
fn park_for_replace(folder: &Path, existing: &Path) -> Result<PathBuf> {
    let pid = std::process::id();
    for attempt in 0..1000u32 {
        let candidate = folder.join(format!(".winova-replace-{pid}-{attempt}"));
        if !candidate.exists() {
            fs::rename(existing, &candidate)
                .with_context(|| format!("reemplazar «{}»", existing.display()))?;
            return Ok(candidate);
        }
    }
    Err(anyhow!(
        "no se encontró nombre temporal para reemplazar «{}»",
        existing.display()
    ))
}

fn remove_entry(path: &Path) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else if meta.is_symlink() {
        // Directory symlinks/junctions on Windows require `remove_dir`.
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    } else {
        fs::remove_file(path)
    }
}

/// True when `destination` is `source` itself or lives inside `source`.
fn is_self_or_descendant(source: &Path, destination: &Path) -> bool {
    let Ok(src) = source.canonicalize() else {
        return false;
    };
    let Ok(dst) = destination.canonicalize() else {
        return false;
    };
    dst == src || dst.starts_with(&src)
}

fn copy_entry(source: &Path, target: &Path) -> std::io::Result<()> {
    let meta = fs::metadata(source)?;
    if meta.is_dir() {
        fs::create_dir_all(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(&entry.path(), &target.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(source, target).map(drop)
    }
}

/// Whether two paths name the same folder.
pub(crate) fn same_folder(a: &Path, b: &Path) -> bool {
    muelle_files_view::same_folder(a, b)
}

/// `name` inside `folder`, suffixed " (2)", " (3)"… until nothing uses it.
/// Folders keep dotted names whole (`v1.0` → `v1.0 (2)`).
fn free_name(folder: &Path, name: &std::ffi::OsStr, is_dir: bool) -> PathBuf {
    let text = name.to_string_lossy();
    muelle_files_view::unique_path_in(folder, &text, is_dir)
}

/// Whether an item can take part in file operations (virtual items cannot).
#[must_use]
pub fn is_filesystem(parsing: &str) -> bool {
    if is_virtual(parsing) {
        return false;
    }
    // SAFETY: The item lives for the call.
    unsafe {
        shell_item_of(parsing)
            .ok()
            .and_then(|item| item.GetAttributes(SFGAO_FILESYSTEM).ok())
            .is_some_and(|attrs| attrs.0 & SFGAO_FILESYSTEM.0 != 0)
    }
}

/// Screen coordinates of a client point, for the context menu.
#[must_use]
pub fn to_screen(hwnd: HWND, x: f32, y: f32) -> POINT {
    let mut point = POINT {
        x: x.round() as i32,
        y: y.round() as i32,
    };
    // SAFETY: Our own window; the point lives for the call.
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut point);
    }
    point
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn layout_round_trips_through_json() {
        let path =
            env::temp_dir().join(format!("winova-desktop-layout-{}.json", std::process::id()));
        let mut cells = HashMap::new();
        cells.insert("此电脑".to_owned(), Cell { col: 0, row: 0 });
        cells.insert("notes.txt".to_owned(), Cell { col: 2, row: 3 });
        assert!(save_layout_to(&path, &cells).is_ok());
        assert_eq!(load_layout_from(&path), cells);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_layout_file_means_auto_arrange() {
        let path = env::temp_dir().join(format!("winova-desktop-bad-{}.json", std::process::id()));
        assert!(fs::write(&path, b"{ not json").is_ok());
        assert!(load_layout_from(&path).is_empty());
        let _ = fs::remove_file(&path);
        assert!(load_layout_from(Path::new("Z:/no/such/file.json")).is_empty());
    }

    #[test]
    fn merge_deduplicates_by_name_and_user_wins() {
        let user = vec![
            (
                "Notes.txt".to_owned(),
                "C:/Users/u/Desktop/Notes.txt".to_owned(),
            ),
            (
                "Only user".to_owned(),
                "C:/Users/u/Desktop/Only user".to_owned(),
            ),
        ];
        let public = vec![
            (
                "notes.txt".to_owned(),
                "C:/Users/Public/Desktop/notes.txt".to_owned(),
            ),
            (
                "Public link.lnk".to_owned(),
                "C:/Users/Public/Desktop/Public link.lnk".to_owned(),
            ),
        ];
        let merged = merge_entries(user, public);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].1, "C:/Users/u/Desktop/Notes.txt");
        assert!(merged.iter().any(|(_, path)| path.contains("Public link")));
    }

    #[test]
    fn labels_wrap_to_two_lines_and_ellipsize() {
        // Short names stay on one line.
        assert_eq!(wrap_label("Notes", 88.0, 11.0), vec!["Notes".to_owned()]);
        // A long CJK name wraps, and the second line is ellipsized.
        let long = "一个非常非常非常非常非常长的中文文件夹名称";
        let lines = wrap_label(long, 88.0, 11.0);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'));
        assert!(text_width(&lines[0], 11.0) <= 88.0);
        assert!(text_width(&lines[1], 11.0) <= 88.0 + 11.0);
        // Latin names break at a space when one is near the end.
        let lines = wrap_label("Microsoft Edge Backup", 88.0, 11.0);
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].ends_with(' '));
    }

    #[test]
    fn new_folder_names_are_numbered_like_explorer() {
        assert_eq!(unique_folder_name(&[]), NEW_FOLDER_BASE);
        let existing = names(&[NEW_FOLDER_BASE]);
        assert_eq!(
            unique_folder_name(&existing),
            format!("{NEW_FOLDER_BASE} (2)")
        );
        let existing = names(&[NEW_FOLDER_BASE, &format!("{NEW_FOLDER_BASE} (2)")]);
        assert_eq!(
            unique_folder_name(&existing),
            format!("{NEW_FOLDER_BASE} (3)")
        );
    }

    #[test]
    fn volume_comparison_drives_and_unc() {
        assert!(same_volume("C:/Users/u/Desktop", "c:\\Downloads"));
        assert!(!same_volume("D:/x", "C:/Users/u/Desktop"));
        assert!(same_volume("\\\\NAS\\Share\\a", "\\\\nas\\share\\b"));
        assert!(!same_volume("\\\\NAS\\Share\\a", "\\\\NAS\\Other\\b"));
        assert!(!same_volume("relative/path", "C:/x"));
    }

}
#[cfg(test)]
mod drawn_menu_tests {
    use super::{
        Clash, build_rows, clash_name, drop_copy, menu_label, taken_at, transfer_into,
    };
    use crate::menu::MenuItem;
    use std::{env, fs};
    use win_context_menu::MenuItem as ShellItem;

    fn row(item: &ShellItem) -> crate::menu::MenuItem {
        let rows = build_rows(std::slice::from_ref(item));
        rows.into_iter().next().expect("one row")
    }

    fn command(id: u32, label: &str) -> ShellItem {
        ShellItem {
            id,
            label: label.replace('&', ""),
            label_raw: label.to_owned(),
            command_string: None,
            is_separator: false,
            is_disabled: false,
            is_checked: false,
            is_owner_draw: false,
            is_default: false,
            submenu: None,
        }
    }

    fn separator() -> ShellItem {
        ShellItem {
            id: 0,
            label: String::new(),
            label_raw: String::new(),
            command_string: None,
            is_separator: true,
            is_disabled: false,
            is_checked: false,
            is_owner_draw: false,
            is_default: false,
            submenu: None,
        }
    }

    #[test]
    fn the_accelerator_column_is_dropped_but_the_mnemonic_stays() {
        assert_eq!(menu_label("&Copiar\tCtrl+C"), "&Copiar");
        assert_eq!(menu_label("&Copy"), "&Copy");
        assert_eq!(menu_label("  Open  "), "Open");
    }

    #[test]
    fn a_command_keeps_its_id_and_state() {
        let mut item = command(42, "&Propiedades");
        item.is_disabled = true;
        match row(&item) {
            MenuItem::Action {
                command,
                label,
                checked,
                enabled,
                ..
            } => {
                assert_eq!(command, 42);
                assert_eq!(label, "&Propiedades");
                assert!(!checked);
                assert!(!enabled);
            }
            _ => panic!("expected an action"),
        }
    }

    #[test]
    fn separators_are_collapsed_and_never_trail() {
        let rows = build_rows(&[
            separator(),
            command(1, "Open"),
            separator(),
            separator(),
            command(2, "Copy"),
            separator(),
        ]);
        assert_eq!(rows.len(), 3);
        assert!(matches!(rows[0], MenuItem::Action { command: 1, .. }));
        assert!(matches!(rows[1], MenuItem::Separator));
        assert!(matches!(rows[2], MenuItem::Action { command: 2, .. }));
    }

    #[test]
    fn a_submenu_with_nothing_to_show_is_dropped() {
        let mut parent = command(0, "&New");
        parent.submenu = Some(vec![separator()]);
        let rows = build_rows(&[parent]);
        assert!(rows.is_empty());
    }

    #[test]
    fn a_submenu_keeps_its_children() {
        let mut parent = command(0, "&New");
        parent.submenu = Some(vec![command(7, "Folder"), command(8, "Text file")]);
        match row(&parent) {
            MenuItem::Submenu {
                label,
                items,
                enabled,
                ..
            } => {
                assert_eq!(label, "&New");
                assert!(enabled);
                assert_eq!(items.len(), 2);
            }
            _ => panic!("expected a submenu"),
        }
    }

    #[test]
    fn an_owner_drawn_row_without_text_is_left_out() {
        let mut item = command(9, "");
        item.is_owner_draw = true;
        assert!(build_rows(&[item]).is_empty());
    }

    #[test]
    fn drop_copy_copies_files_and_folders_without_overwriting() {
        let root = env::temp_dir().join(format!("winova-dropcopy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source = root.join("source");
        let dest = root.join("dest");
        fs::create_dir_all(source.join("folder")).expect("fixture");
        fs::create_dir_all(&dest).expect("fixture");
        fs::write(source.join("a.txt"), b"new").expect("fixture");
        fs::write(source.join("folder/inner.txt"), b"deep").expect("fixture");
        fs::write(dest.join("a.txt"), b"old").expect("fixture");
        fs::create_dir_all(dest.join("folder")).expect("fixture");
        fs::write(dest.join("folder/inner.txt"), b"old").expect("fixture");

        drop_copy(
            &[
                source.join("a.txt").to_string_lossy().into_owned(),
                source.join("folder").to_string_lossy().into_owned(),
            ],
            &dest,
        )
        .expect("copy");

        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"old");
        assert_eq!(fs::read(dest.join("a (2).txt")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("folder/inner.txt")).unwrap(), b"old");
        assert_eq!(
            fs::read(dest.join("folder (2)/inner.txt")).unwrap(),
            b"deep"
        );
        // The sources stay where they were.
        assert_eq!(fs::read(source.join("a.txt")).unwrap(), b"new");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn transfer_into_honours_replace_skip_and_keep_both() {
        let root = env::temp_dir().join(format!("winova-transfer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source = root.join("source");
        let dest = root.join("dest");
        fs::create_dir_all(&source).expect("fixture");
        fs::create_dir_all(&dest).expect("fixture");
        fs::write(source.join("a.txt"), b"new").expect("fixture");
        fs::write(source.join("b.txt"), b"new").expect("fixture");
        fs::write(dest.join("a.txt"), b"old").expect("fixture");
        fs::write(dest.join("b.txt"), b"old").expect("fixture");
        let both = vec![
            source.join("a.txt").to_string_lossy().into_owned(),
            source.join("b.txt").to_string_lossy().into_owned(),
        ];

        transfer_into(&both, &dest, true, Clash::Skip).expect("skip");
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"old");
        assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"old");
        assert!(!dest.join("a (2).txt").exists());

        transfer_into(&both, &dest, true, Clash::KeepBoth).expect("keep both");
        assert_eq!(fs::read(dest.join("a (2).txt")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("b (2).txt")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"old");

        transfer_into(&both, &dest, true, Clash::Replace).expect("replace");
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"new");

        assert!(taken_at(&dest, &source.join("a.txt")));
        assert!(!taken_at(&dest, &source.join("c.txt")));
        assert_eq!(clash_name(&source.join("a.txt")), "a.txt");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keep_both_preserves_dots_in_folder_names_and_replace_rolls_back_on_error() {
        let root = env::temp_dir().join(format!("winova-transfer-edge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source = root.join("source");
        let dest = root.join("dest");
        fs::create_dir_all(source.join("v1.0")).expect("fixture");
        fs::write(source.join("v1.0/note.txt"), b"v2").expect("fixture");
        fs::create_dir_all(dest.join("v1.0")).expect("fixture");
        fs::write(dest.join("v1.0/note.txt"), b"v1").expect("fixture");

        transfer_into(
            &[source.join("v1.0").to_string_lossy().into_owned()],
            &dest,
            true,
            Clash::KeepBoth,
        )
        .expect("keep both dotted dir");
        assert_eq!(fs::read(dest.join("v1.0 (2)/note.txt")).unwrap(), b"v2");
        assert!(!dest.join("v1 (2).0").exists());

        // Replacing with a missing source must fail and restore the original.
        fs::write(dest.join("keep.txt"), b"precious").expect("fixture");
        let missing = source.join("keep.txt").to_string_lossy().into_owned();
        assert!(transfer_into(&[missing], &dest, true, Clash::Replace).is_err());
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"precious");

        // Copying a folder into its own descendant must be rejected.
        let nested = source.join("v1.0/sub");
        fs::create_dir_all(&nested).expect("fixture");
        assert!(
            transfer_into(
                &[source.join("v1.0").to_string_lossy().into_owned()],
                &nested,
                true,
                Clash::KeepBoth,
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&root);
    }
}
