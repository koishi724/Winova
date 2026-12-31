//! Where the items of a folder sit on a grid, and which one the pointer is on.
//!
//! Two surfaces in this shell draw files on a grid of equally sized cells: the
//! desktop's icon layer (`apps/dock`) and the browse window (`apps/fileman`).
//! Both need the same four answers — which cell an item occupies, which item a
//! point lands on, which items a rubber band touches, and where a drop that
//! missed its target goes instead. Written twice, those answers drift apart:
//! the two surfaces then disagree about what "the cell under the cursor" means,
//! and a fix on one side silently leaves the other broken.
//!
//! So the rules live here, once. The surfaces keep what must not be shared:
//! their own windows, their own processes, and their own crash boundaries.
//!
//! Not in here, deliberately:
//! - **Scrolling and the selected set** — both already come from `muelle-ui`
//!   (`Scroll`, `Selection`). A third copy would be the same bug again.
//! - **Painting** — belongs to whoever owns the window.
//! - **Anything Windows-specific** — this crate has no `windows` dependency,
//!   so it compiles and tests anywhere, and it cannot start doing shell work by
//!   accident.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// The direction an auto arrangement fills in.
///
/// The Windows desktop fills a column top to bottom before moving right, and
/// so does Explorer's icon view; a Finder-style grid fills a row left to right
/// before moving down. Both are the same arithmetic with the axes swapped, so
/// the direction is a parameter rather than two copies of the loop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dir {
    /// Top to bottom, then the next column: the Windows desktop.
    #[default]
    Column,
    /// Left to right, then the next row: a window's icon grid.
    Row,
}

/// A grid position: column and row, counted from the top-left origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    pub col: u32,
    pub row: u32,
}

impl Cell {
    #[must_use]
    pub const fn new(col: u32, row: u32) -> Self {
        Self { col, row }
    }
}

/// Cell size and the margin the grid starts at, in logical pixels.
///
/// Held as one value so a caller cannot pass the width of one grid with the
/// origin of another; the two surfaces differ only in the numbers they hand in.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub cell_w: f32,
    pub cell_h: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

impl Metrics {
    #[must_use]
    pub const fn new(cell_w: f32, cell_h: f32, origin_x: f32, origin_y: f32) -> Self {
        Self {
            cell_w,
            cell_h,
            origin_x,
            origin_y,
        }
    }

    /// How many rows fit in a surface of `height` logical pixels. At least one,
    /// so a tiny preview still places items instead of dividing by zero.
    #[must_use]
    pub fn rows(self, height: f32) -> usize {
        (((height - 2.0 * self.origin_y) / self.cell_h).floor() as usize).max(1)
    }

    /// Left/top/right/bottom of a cell in logical pixels.
    #[must_use]
    pub fn rect(self, cell: Cell) -> (f32, f32, f32, f32) {
        let left = self.origin_x + cell.col as f32 * self.cell_w;
        let top = self.origin_y + cell.row as f32 * self.cell_h;
        (left, top, left + self.cell_w, top + self.cell_h)
    }

    /// The cell under a point, clamped to the grid: a drop past the last row
    /// lands on the last row instead of nowhere.
    #[must_use]
    pub fn at(self, x: f32, y: f32, rows: usize) -> Cell {
        let rows = rows.max(1);
        let col = ((x - self.origin_x) / self.cell_w).floor().max(0.0) as u32;
        let row = (((y - self.origin_y) / self.cell_h).floor().max(0.0) as usize).min(rows - 1);
        Cell {
            col,
            row: row as u32,
        }
    }

    /// Which item a point lands on, if any. The right edge belongs to the cell
    /// to its right, so a click on the seam never selects the left one.
    ///
    /// `cells` is in the caller's own order — the desktop stores items in
    /// enumeration order, and asks with the topmost first when that matters.
    #[must_use]
    pub fn hit(self, x: f32, y: f32, cells: &[Cell]) -> Option<usize> {
        cells.iter().position(|&cell| {
            let (left, top, right, bottom) = self.rect(cell);
            x >= left && x < right && y >= top && y < bottom
        })
    }
}

/// The cell item `index` takes when nothing is saved: column-major by default,
/// as the Windows desktop fills.
#[must_use]
pub fn auto(index: usize, rows: usize, dir: Dir) -> Cell {
    let rows = rows.max(1);
    match dir {
        Dir::Column => Cell {
            col: (index / rows) as u32,
            row: (index % rows) as u32,
        },
        Dir::Row => Cell {
            col: (index % rows) as u32,
            row: (index / rows) as u32,
        },
    }
}

/// Item indices in visual reading order, the order a Shift range or an arrow
/// key walks.
///
/// The tie-break on `i` matters: two items can share a cell after a bad save,
/// and a sort that is not total would let the selection jump between frames.
#[must_use]
pub fn order(cells: &[Cell]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&i| (cells[i].col, cells[i].row, i));
    order
}

/// Places every item: saved cells first (when still on screen and not taken
/// twice), then the remaining items in column-major order around them.
///
/// A saved cell that is off screen or claimed twice is dropped rather than
/// clamped: two icons on one spot is worse than one icon moving.
#[must_use]
pub fn assign(names: &[String], saved: &HashMap<String, Cell>, rows: usize) -> Vec<Cell> {
    let rows = rows.max(1);
    let mut cells: Vec<Option<Cell>> = vec![None; names.len()];
    let mut used: HashSet<Cell> = HashSet::new();
    for (slot, name) in cells.iter_mut().zip(names) {
        if let Some(&cell) = saved.get(name)
            && (cell.row as usize) < rows
            && used.insert(cell)
        {
            *slot = Some(cell);
        }
    }
    let mut next = 0usize;
    for slot in &mut cells {
        if slot.is_some() {
            continue;
        }
        loop {
            let cell = auto(next, rows, Dir::Column);
            next += 1;
            if used.insert(cell) {
                *slot = Some(cell);
                break;
            }
        }
    }
    cells.into_iter().map(Option::unwrap_or_default).collect()
}

/// The free cell closest to `target` for a drag drop: rings of growing
/// Chebyshev radius, deterministic order inside each ring.
///
/// Chebyshev rather than Euclidean because the rings then match what the eye
/// reads as "next to": a diagonal neighbour is one step away, not 1.41.
///
/// Deliberately **not** the rule the desktop's widget layer uses
/// (`apps/dock/src/widgets`): those cards carry a `span`, are bounded to a
/// column count, and pick by Manhattan distance, so a diagonal step there costs
/// two. Folding the two into one function would drop the span and the bound and
/// move every drop landing spot — the difference is by intent, not by drift.
/// Do not "deduplicate" them.
#[must_use]
pub fn nearest_free(target: Cell, occupied: &HashSet<Cell>, rows: usize) -> Cell {
    let rows = rows.max(1);
    let fits = |cell: Cell| (cell.row as usize) < rows && !occupied.contains(&cell);
    if fits(target) {
        return target;
    }
    for radius in 1..=64i32 {
        for drow in -radius..=radius {
            for dcol in -radius..=radius {
                if drow.abs().max(dcol.abs()) != radius {
                    continue;
                }
                let row = target.row.min(i32::MAX as u32) as i32 + drow;
                let col = target.col.min(i32::MAX as u32) as i32 + dcol;
                if row < 0 || col < 0 {
                    continue;
                }
                let cell = Cell::new(col as u32, row as u32);
                if fits(cell) {
                    return cell;
                }
            }
        }
    }
    // More than 64 rings of icons: fall back to the first free auto cell.
    let mut index = 0usize;
    loop {
        let cell = auto(index, rows, Dir::Column);
        if fits(cell) {
            return cell;
        }
        index += 1;
    }
}

impl Metrics {
    /// Items whose cell intersects the rubber band.
    ///
    /// Intersection, not containment: a band that only clips the corner of a
    /// cell still picks the item up, which is what every file browser does and
    /// what the eye expects from dragging across a row.
    #[must_use]
    pub fn band_hits(self, cells: &[Cell], band: (f32, f32, f32, f32)) -> Vec<usize> {
        cells
            .iter()
            .enumerate()
            .filter(|&(_, cell)| {
                let (left, top, right, bottom) = self.rect(*cell);
                left < band.2 && right > band.0 && top < band.3 && bottom > band.1
            })
            .map(|(index, _)| index)
            .collect()
    }
}

/// Normalized rectangle between two pointer positions.
///
/// Both corners arrive in whatever order the drag went; every consumer wants
/// left/top/right/bottom, and doing the swap in four places is how a band ends
/// up selecting nothing when dragged up and to the left.
#[must_use]
pub fn band_rect(a: (f32, f32), b: (f32, f32)) -> (f32, f32, f32, f32) {
    (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
}

/// What a click does to the selection.
///
/// `order` is the visual reading order (see [`order`]): Shift selects the range
/// between the anchor and the clicked item *in that order*, so a range that
/// runs down a column and across to the next one does not select the whole
/// rectangle between them. Ctrl toggles one item, a plain click replaces the
/// selection, and Shift keeps the anchor where it was so a second Shift click
/// can widen or narrow the same range.
#[must_use]
pub fn click_selection(
    current: &HashSet<usize>,
    anchor: Option<usize>,
    order: &[usize],
    index: usize,
    ctrl: bool,
    shift: bool,
) -> (HashSet<usize>, Option<usize>) {
    let position = |i: usize| order.iter().position(|&x| x == i);
    if shift
        && let Some(anchor) = anchor
        && let (Some(a), Some(b)) = (position(anchor), position(index))
    {
        let (lo, hi) = (a.min(b), a.max(b));
        let range: HashSet<usize> = order[lo..=hi].iter().copied().collect();
        let next = if ctrl {
            current.union(&range).copied().collect()
        } else {
            range
        };
        return (next, Some(anchor));
    }
    if ctrl {
        let mut next = current.clone();
        if !next.remove(&index) {
            next.insert(index);
        }
        (next, Some(index))
    } else {
        (HashSet::from([index]), Some(index))
    }
}

/// Whether `name` is a legal file name for a rename: Explorer's rules.
///
/// Both surfaces used to answer this differently — the desktop refused the name
/// up front, the browse window handed it to `fs::rename` and showed whatever the
/// system said (`参数不正确`, or a path error for a name with a slash in it).
/// The rules are Windows', not ours, so they live here and both call it.
#[must_use]
pub fn valid_rename(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 255 {
        return false;
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return false;
    }
    if trimmed.chars().any(|ch| {
        matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control()
    }) {
        return false;
    }
    // Device names are reserved with or without an extension, in any case, and
    // COM0/LPT0 are not reserved while COM1..COM9 are.
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
    {
        return false;
    }
    true
}

/// Splits a file or folder name into `(stem, extension_with_dot)` for numbered
/// "keep both" copies (`报告.docx` → `("报告", ".docx")`, `v1.0` folder →
/// `("v1.0", "")`).
///
/// Folders have no extension even when their name contains dots; dotfiles like
/// `.env` and names ending in `.` also stay whole. Multi-dot file names split
/// on the last dot (`archive.tar.gz` → `("archive.tar", ".gz")`), matching
/// Explorer.
#[must_use]
pub fn split_stem_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

/// Picks `name` if free, otherwise `stem (2)ext`, `stem (3)ext`, … according
/// to `taken`.
#[must_use]
pub fn next_free_name(name: &str, is_dir: bool, mut taken: impl FnMut(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let (stem, ext) = split_stem_ext(name, is_dir);
    let mut index = 2usize;
    loop {
        let candidate = format!("{stem} ({index}){ext}");
        if !taken(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// First unused path in `folder` for an item named `name` (`is_dir` keeps
/// dotted folder names like `v1.0` whole: `v1.0 (2)`).
#[must_use]
pub fn unique_path_in(folder: &Path, name: &str, is_dir: bool) -> PathBuf {
    let chosen = next_free_name(name, is_dir, |candidate| folder.join(candidate).exists());
    folder.join(chosen)
}

/// Body copy for the desktop and file browser's shared same-name clash prompt.
#[must_use]
pub fn clash_prompt_body(clash_count: usize, first_name: &str) -> String {
    match clash_count {
        0 | 1 => format!("已存在名为「{first_name}」的项目，要替换它吗？"),
        count => format!("已存在 {count} 个同名项目，包括「{first_name}」，要替换它们吗？"),
    }
}

/// Whether two folder paths refer to the same directory. Resolves canonical
/// paths when possible and falls back to ASCII case-insensitive comparison
/// (with trailing slashes ignored) for Windows paths that cannot be
/// canonicalized.
#[must_use]
pub fn same_folder(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) {
        return ca == cb;
    }
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\");
        let trimmed = s.trim_end_matches('\\');
        if trimmed.len() == 2 && trimmed.ends_with(':') {
            format!("{trimmed}\\")
        } else {
            trimmed.to_owned()
        }
    };
    norm(a).eq_ignore_ascii_case(&norm(b))
}

#[cfg(test)]
mod tests {
    use super::{
        Cell, Dir, Metrics, assign, auto, clash_prompt_body, nearest_free, next_free_name, order,
        same_folder, split_stem_ext, valid_rename,
    };
    use std::{
        collections::{HashMap, HashSet},
        path::Path,
    };

    /// The desktop's numbers: 96 x 104 cells starting 6 px in.
    const DESKTOP: Metrics = Metrics::new(96.0, 104.0, 6.0, 6.0);

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn auto_arrangement_fills_columns_top_to_bottom() {
        assert_eq!(auto(0, 3, Dir::Column), Cell::new(0, 0));
        assert_eq!(auto(2, 3, Dir::Column), Cell::new(0, 2));
        assert_eq!(auto(3, 3, Dir::Column), Cell::new(1, 0));
        assert_eq!(auto(7, 3, Dir::Column), Cell::new(2, 1));
        // A zero row count must not divide by zero.
        assert_eq!(auto(5, 0, Dir::Column), Cell::new(5, 0));
    }

    #[test]
    fn row_direction_swaps_the_axes() {
        assert_eq!(auto(0, 3, Dir::Row), Cell::new(0, 0));
        assert_eq!(auto(2, 3, Dir::Row), Cell::new(2, 0));
        assert_eq!(auto(3, 3, Dir::Row), Cell::new(0, 1));
        assert_eq!(auto(7, 4, Dir::Row), Cell::new(3, 1));
    }

    #[test]
    fn rows_always_fit_at_least_one() {
        assert_eq!(DESKTOP.rows(1080.0), 10);
        assert_eq!(DESKTOP.rows(10.0), 1);
        assert_eq!(DESKTOP.rows(0.0), 1);
    }

    #[test]
    fn saved_cells_survive_and_new_items_fill_around_them() {
        let items = names(&["a", "b", "c"]);
        let mut saved = HashMap::new();
        saved.insert("b".to_owned(), Cell::new(0, 2));
        let cells = assign(&items, &saved, 3);
        assert_eq!(cells[1], Cell::new(0, 2));
        // "a" takes the first free cell, "c" the next one after the saved one.
        assert_eq!(cells[0], Cell::new(0, 0));
        assert_eq!(cells[2], Cell::new(0, 1));
    }

    #[test]
    fn colliding_or_offscreen_saved_cells_are_reassigned() {
        let items = names(&["a", "b", "c"]);
        let mut saved = HashMap::new();
        saved.insert("a".to_owned(), Cell::new(1, 1));
        saved.insert("b".to_owned(), Cell::new(1, 1)); // collision
        saved.insert("c".to_owned(), Cell::new(0, 9)); // off screen
        let cells = assign(&items, &saved, 3);
        assert_eq!(cells[0], Cell::new(1, 1));
        let unique: HashSet<Cell> = cells.iter().copied().collect();
        assert_eq!(unique.len(), 3);
        assert!(cells.iter().all(|cell| (cell.row as usize) < 3));
    }

    #[test]
    fn hit_test_finds_the_cell_under_the_point() {
        let cells = vec![Cell::new(0, 0), Cell::new(1, 0)];
        assert_eq!(DESKTOP.hit(7.0, 7.0, &cells), Some(0));
        assert_eq!(DESKTOP.hit(103.0, 7.0, &cells), Some(1));
        assert_eq!(DESKTOP.hit(5.0, 6.0, &cells), None);
        // The right edge belongs to the next cell, not this one.
        assert_eq!(DESKTOP.hit(102.0, 6.0, &cells), Some(1));
    }

    #[test]
    fn a_point_past_the_last_row_clamps_into_the_grid() {
        assert_eq!(DESKTOP.at(400.0, 10_000.0, 3), Cell::new(4, 2));
        // Left and above the origin never produce a negative cell.
        assert_eq!(DESKTOP.at(-50.0, -50.0, 3), Cell::new(0, 0));
    }

    #[test]
    fn visual_order_is_column_major_and_total() {
        let cells = vec![
            Cell::new(0, 0),
            Cell::new(1, 0),
            Cell::new(0, 1),
            // A duplicate cell still has a defined place in the order.
            Cell::new(0, 1),
        ];
        assert_eq!(order(&cells), vec![0, 2, 3, 1]);
    }

    #[test]
    fn drag_lands_on_the_nearest_free_cell() {
        let mut occupied = HashSet::new();
        occupied.insert(Cell::new(0, 0));
        occupied.insert(Cell::new(0, 1));
        let landed = nearest_free(Cell::new(0, 0), &occupied, 3);
        assert!(!occupied.contains(&landed));
        assert_eq!(landed, Cell::new(1, 0));
        // A free target is kept as is.
        let free = Cell::new(4, 2);
        assert_eq!(nearest_free(free, &occupied, 3), free);
        // Past the last row clamps into the grid.
        let past = nearest_free(Cell::new(0, 8), &occupied, 3);
        assert!((past.row as usize) < 3);
    }

    #[test]
    fn rename_rejects_illegal_names() {
        assert!(valid_rename("新建文件夹"));
        assert!(valid_rename("notes.txt"));
        assert!(!valid_rename(""));
        assert!(!valid_rename("   "));
        assert!(!valid_rename("a/b"));
        assert!(!valid_rename("a:b"));
        assert!(!valid_rename("trailing."));
        assert!(!valid_rename("CON"));
        assert!(!valid_rename("com1.txt"));
        assert!(!valid_rename(&"x".repeat(256)));
        // COM0 is a legal device name; COM1 is not.
        assert!(valid_rename("com0.txt"));
        // An extension alone does not make a reserved name legal.
        assert!(!valid_rename("aux.log"));
    }

    #[test]
    fn split_and_keep_both_handle_files_dotfiles_and_dotted_folders() {
        assert_eq!(split_stem_ext("报告.docx", false), ("报告", ".docx"));
        assert_eq!(
            split_stem_ext("archive.tar.gz", false),
            ("archive.tar", ".gz")
        );
        assert_eq!(split_stem_ext(".env", false), (".env", ""));
        assert_eq!(split_stem_ext("README", false), ("README", ""));
        assert_eq!(split_stem_ext("v1.0", true), ("v1.0", ""));
        assert_eq!(split_stem_ext("node.js", true), ("node.js", ""));

        let taken = HashSet::from([
            "报告.docx",
            "报告 (2).docx",
            "v1.0",
            ".env",
            "archive.tar.gz",
        ]);
        assert_eq!(
            next_free_name("报告.docx", false, |c| taken.contains(c)),
            "报告 (3).docx"
        );
        assert_eq!(
            next_free_name("v1.0", true, |c| taken.contains(c)),
            "v1.0 (2)"
        );
        assert_eq!(
            next_free_name(".env", false, |c| taken.contains(c)),
            ".env (2)"
        );
        assert_eq!(
            next_free_name("archive.tar.gz", false, |c| taken.contains(c)),
            "archive.tar (2).gz"
        );
        assert_eq!(
            next_free_name("fresh.txt", false, |c| taken.contains(c)),
            "fresh.txt"
        );
    }

    #[test]
    fn clash_prompt_body_formats_single_and_multiple() {
        assert_eq!(
            clash_prompt_body(1, "报告.docx"),
            "已存在名为「报告.docx」的项目，要替换它吗？"
        );
        assert_eq!(
            clash_prompt_body(3, "报告.docx"),
            "已存在 3 个同名项目，包括「报告.docx」，要替换它们吗？"
        );
    }

    #[test]
    fn same_folder_ignores_case_and_separators() {
        assert!(same_folder(
            Path::new(r"C:\Users\Demo\Desktop"),
            Path::new(r"c:/users/demo/desktop/")
        ));
        assert!(same_folder(Path::new(r"C:\"), Path::new(r"c:/")));
        assert!(!same_folder(
            Path::new(r"C:\Users\Demo\Desktop"),
            Path::new(r"C:\Users\Demo\Downloads")
        ));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::{Cell, Dir, Metrics, auto, band_rect, click_selection, order};
    use std::collections::HashSet;

    const DESKTOP: Metrics = Metrics::new(96.0, 104.0, 6.0, 6.0);

    #[test]
    fn ctrl_click_toggles_one_item() {
        let order = vec![0, 1, 2];
        let current = HashSet::from([0]);
        let (next, anchor) = click_selection(&current, Some(0), &order, 1, true, false);
        assert_eq!(next, HashSet::from([0, 1]));
        assert_eq!(anchor, Some(1));
        let (next, _) = click_selection(&next, Some(1), &order, 0, true, false);
        assert_eq!(next, HashSet::from([1]));
    }

    #[test]
    fn shift_click_selects_the_visual_range() {
        // Visual order is column-major: item 2 sits between 0 and 1 on screen.
        let cells = vec![Cell::new(0, 0), Cell::new(1, 0), Cell::new(0, 1)];
        let visual = order(&cells);
        assert_eq!(visual, vec![0, 2, 1]);
        let (next, anchor) = click_selection(&HashSet::from([0]), Some(0), &visual, 1, false, true);
        assert_eq!(next, HashSet::from([0, 2, 1]));
        assert_eq!(anchor, Some(0));
    }

    #[test]
    fn shift_click_without_an_anchor_is_a_plain_click() {
        let visual = vec![0, 1, 2];
        let (next, anchor) = click_selection(&HashSet::from([0]), None, &visual, 2, false, true);
        assert_eq!(next, HashSet::from([2]));
        assert_eq!(anchor, Some(2));
    }

    #[test]
    fn rubber_band_selects_intersecting_cells() {
        let cells = vec![Cell::new(0, 0), Cell::new(1, 0), Cell::new(0, 1)];
        let band = band_rect((16.0, 16.0), (112.0, 26.0));
        assert_eq!(DESKTOP.band_hits(&cells, band), vec![0, 1]);
        // A band drawn right-to-left normalizes to the same rectangle.
        let reversed = band_rect((112.0, 26.0), (16.0, 16.0));
        assert_eq!(band, reversed);
        // Touching an edge without overlap selects nothing.
        let edge = band_rect((0.0, 0.0), (6.0, 6.0));
        assert!(DESKTOP.band_hits(&cells, edge).is_empty());
    }

    #[test]
    fn a_row_grid_numbers_items_left_to_right() {
        // The same placement rules serve a window's icon grid, where the auto
        // order goes across before it goes down.
        assert_eq!(auto(1, 6, Dir::Row), Cell::new(1, 0));
        assert_eq!(auto(6, 6, Dir::Row), Cell::new(0, 1));
    }
}
