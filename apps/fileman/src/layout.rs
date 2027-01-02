//! Where everything sits.
//!
//! The 2026-12-03 design, measured against a 1120 × 700 window: a 44 px title
//! bar, a 46 px toolbar that spans the whole window, a 208 px sidebar, a white
//! content card beginning at (208, 90) with a rounded top-left corner, 34 px
//! rows, and a 32 px path bar along the bottom.
//!
//! The card runs to the window's bottom edge and the path bar is glass laid
//! over it, so a row scrolling past shows *through* the bar instead of being
//! cut at a line that has nothing to do with it: `card_rect` and `paint_rect`
//! end at the window, `list_rect` (the viewport, which hit testing and the
//! scroll clamp use) still ends at the bar.
//!
//! Every rectangle returned is in **window coordinates**. A hit test and a
//! drawing call then take the same number without either one remembering to
//! translate, which is the whole reason this is a module instead of literals at
//! the call sites.

use muelle_canvas::Rect;

/// Title bar, and the tab strip inside it.
pub const TITLE: f32 = 44.0;
/// Toolbar under the title bar; it spans the window, above sidebar and card.
pub const TOOLBAR: f32 = 46.0;
/// Top of the sidebar, content card, inspector and toolbar's lower edge.
pub const BODY: f32 = TITLE + TOOLBAR;
/// Sidebar width; the content card begins here.
pub const SIDEBAR: f32 = 208.0;
pub const CONTENT_X: f32 = SIDEBAR;
/// Column header, measured from `BODY`.
pub const HEADER_H: f32 = 27.0;
/// First row of the list.
pub const LIST_Y: f32 = BODY + HEADER_H;
/// Extra strip at the top of the content card for the Inbox filter capsules.
pub const INBOX_BAR_H: f32 = 34.0;
/// Grid starts ten pixels into the card, with no header row.
pub const GRID_Y: f32 = BODY + 10.0;
pub const ROW: f32 = 34.0;
pub const STATUS_H: f32 = 32.0;
/// The dialog's panel, and the button row inside its footer. Three buttons is
/// the widest case (cancel, skip, replace), so the panel is sized for that and
/// a two-button dialog just leaves the row hanging to the right.
const DIALOG_W: f32 = 420.0;
const DIALOG_H: f32 = 152.0;
const ASK_BUTTON_W: f32 = 104.0;
const ASK_BUTTON_H: f32 = 30.0;
const ASK_BUTTON_GAP: f32 = 10.0;
/// The single rounded corner the content card shows, at its top left. The
/// sidebar's hairline starts below it: above that point the card's own curve is
/// the edge, and a straight line there would poke out of the corner.
pub const CARD_RADIUS: f32 = 12.0;
/// Selection rows inset from the card's sides.
pub const ROW_INSET: f32 = 8.0;
pub const ROW_RIGHT_INSET: f32 = 8.0;
/// The 18 px icon in a row, and the name column that follows it.
pub const ICON: f32 = 18.0;
pub const ICON_X: f32 = 8.0;
pub const NAME_X: f32 = 32.0;
/// Detail columns, anchored from the list's right edge.
pub const DATE_W: f32 = 124.0;
pub const SIZE_W: f32 = 64.0;
pub const TYPE_W: f32 = 92.0;
/// Grid cells: six to a row, 156 tall.
pub const CELLS: usize = 6;
pub const CELL: f32 = 156.0;
pub const GRID_INSET: f32 = 14.0;
/// Inspector panel, when it is open.
pub const INSPECTOR: f32 = 296.0;
/// A column in the column view, and the narrowest one may get before the stack
/// drops its leftmost level instead of squeezing every one of them.
pub const COLUMN_W: f32 = 208.0;
pub const COLUMN_MIN: f32 = 132.0;
/// Rows in a column start this far down the card; there is no header row.
pub const COLUMN_TOP: f32 = BODY + 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    List,
    Grid,
    /// One column per level, the way Finder browses a deep folder: the parent
    /// stays on screen, so a path is something you see rather than remember.
    Column,
}

/// The window's geometry for one size, and the rectangles of its controls.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub inspector: bool,
    pub view: View,
    /// How many tabs are open, so the strip can place the "+" after the last.
    pub tabs: usize,
    /// Columns the stack is currently showing, live column included.
    pub columns: usize,
    /// True when the flat "暂存与大文件" view is showing its capsule strip.
    pub inbox: bool,
    /// Active Inbox capsule index (0..4).
    pub inbox_filter: usize,
}

impl Layout {
    pub fn content_w(self) -> f32 {
        (self.width - CONTENT_X).max(0.0)
    }

    /// Width the list and the grid may use; the inspector takes its share.
    pub fn list_w(self) -> f32 {
        if self.inspector {
            (self.content_w() - INSPECTOR).max(0.0)
        } else {
            self.content_w()
        }
    }

    /// The content card: starts at `(CONTENT_X, BODY)` with a rounded top-left
    /// corner and extends `CARD_RADIUS` past the clip bottom so only the
    /// top-left corner is rounded and the bottom meets the merged full-width
    /// status bar completely flush (zero bottom-left corner notch).
    pub fn card_rect(self) -> Rect {
        Rect::new(
            CONTENT_X,
            BODY,
            self.content_w() + CARD_RADIUS,
            (self.height - STATUS_H - BODY + CARD_RADIUS).max(0.0),
        )
    }

    /// Where rows are drawn: bounded strictly above the merged bottom bar so
    /// the bar stays one seamless full-width frosted strip.
    pub fn paint_rect(self) -> Rect {
        let list = self.list_rect();
        Rect::new(
            list.x,
            list.y,
            list.width,
            (self.height - STATUS_H - list.y).max(0.0),
        )
    }

    fn inbox_offset(self) -> f32 {
        if self.inbox { INBOX_BAR_H } else { 0.0 }
    }

    /// One of the four filter capsules in the top strip of the Inbox view.
    pub fn inbox_pill(self, index: usize) -> Rect {
        Rect::new(
            CONTENT_X + 12.0 + index as f32 * 96.0,
            BODY + 5.0,
            88.0,
            24.0,
        )
    }

    pub fn header_hairline_y(self) -> f32 {
        BODY + 27.0 + self.inbox_offset()
    }

    pub fn list_rect(self) -> Rect {
        let extra = self.inbox_offset();
        match self.view {
            View::Grid => Rect::new(
                CONTENT_X,
                GRID_Y + extra,
                self.list_w(),
                (self.height - STATUS_H - GRID_Y - extra).max(0.0),
            ),
            // The live column is the rightmost one.
            View::Column => {
                let visible = self.columns.max(1);
                let live = self.column_rect(visible - 1, visible);
                Rect::new(
                    live.x,
                    COLUMN_TOP,
                    live.width,
                    (self.height - STATUS_H - COLUMN_TOP).max(0.0),
                )
            }
            View::List => Rect::new(
                CONTENT_X,
                LIST_Y + extra,
                self.list_w(),
                (self.height - STATUS_H - LIST_Y - extra).max(0.0),
            ),
        }
    }

    /// The rectangle of column `index`. Every column is the same width, the
    /// way Finder draws them: a narrow column is the point — the eye reads one
    /// level at a time, and the space to the right is where a preview goes.
    pub fn column_rect(self, index: usize, _visible: usize) -> Rect {
        Rect::new(
            CONTENT_X + index as f32 * COLUMN_W,
            COLUMN_TOP,
            COLUMN_W,
            (self.height - STATUS_H - COLUMN_TOP).max(0.0),
        )
    }

    /// One row inside a column.
    pub fn column_row_rect(self, column: usize, visible: usize, row: usize, offset: f32) -> Rect {
        let rect = self.column_rect(column, visible);
        Rect::new(
            rect.x + ROW_INSET,
            rect.y + row as f32 * ROW - offset,
            (rect.width - ROW_INSET * 2.0).max(0.0),
            ROW,
        )
    }

    /// Which parent column and row a point falls on. The live column is not
    /// answered here: `row_at` already owns it.
    pub fn column_at(self, point: (f32, f32), visible: usize) -> Option<(usize, usize)> {
        if self.view != View::Column || visible == 0 {
            return None;
        }
        let card = Rect::new(
            CONTENT_X,
            BODY,
            self.list_w(),
            (self.height - STATUS_H - BODY).max(0.0),
        );
        if !card.contains(point) {
            return None;
        }
        for index in 0..visible.saturating_sub(1) {
            let rect = self.column_rect(index, visible);
            if point.0 >= rect.x && point.0 < rect.right() {
                let row = ((point.1 - COLUMN_TOP) / ROW).floor();
                return (row >= 0.0).then_some((index, row as usize));
            }
        }
        None
    }

    /// The path bar: it spans the whole window, under sidebar and card alike.
    pub fn status_rect(self) -> Rect {
        Rect::new(0.0, self.height - STATUS_H, self.width, STATUS_H)
    }

    /// One list row's rectangle, given its index and the scroll offset.
    pub fn row_rect(self, index: usize, offset: f32) -> Rect {
        let list = self.list_rect();
        Rect::new(
            list.x + ROW_INSET,
            list.y + index as f32 * ROW - offset,
            (list.width - ROW_RIGHT_INSET - ROW_INSET).max(0.0),
            ROW,
        )
    }

    /// The cell rectangle for a grid index.
    pub fn cell_rect(self, index: usize, offset: f32) -> Rect {
        let list = self.list_rect();
        let column = index % CELLS;
        let row = index / CELLS;
        let width = (list.width - GRID_INSET * 2.0) / CELLS as f32;
        Rect::new(
            list.x + GRID_INSET + column as f32 * width,
            list.y + row as f32 * CELL - offset,
            width,
            CELL,
        )
    }

    /// Which list row a point falls on, if any.
    pub fn row_at(self, point: (f32, f32), offset: f32) -> Option<usize> {
        let list = self.list_rect();
        // The live column is a list, so a point in it is a row there too.
        if !list.contains(point) || !matches!(self.view, View::List | View::Column) {
            return None;
        }
        let index = ((point.1 - list.y + offset) / ROW).floor();
        (index >= 0.0).then_some(index as usize)
    }

    /// Which grid cell a point falls on, if any.
    pub fn cell_at(self, point: (f32, f32), offset: f32) -> Option<usize> {
        let list = self.list_rect();
        if !list.contains(point) || self.view != View::Grid {
            return None;
        }
        let width = (list.width - GRID_INSET * 2.0) / CELLS as f32;
        let column = ((point.0 - list.x - GRID_INSET) / width).floor();
        let row = ((point.1 - list.y + offset) / CELL).floor();
        if column < 0.0 || row < 0.0 || column >= CELLS as f32 {
            return None;
        }
        Some(row as usize * CELLS + column as usize)
    }

    // -----------------------------------------------------------------------
    // Detail columns
    // -----------------------------------------------------------------------

    pub fn kind_x(self) -> f32 {
        self.list_rect().right() - 16.0 - TYPE_W
    }

    pub fn size_right(self) -> f32 {
        self.kind_x() - 28.0
    }

    pub fn size_x(self) -> f32 {
        self.size_right() - SIZE_W
    }

    pub fn date_x(self) -> f32 {
        self.size_x() - 28.0 - DATE_W
    }

    // -----------------------------------------------------------------------
    // Title bar
    // -----------------------------------------------------------------------

    /// Top inset of the attached tab strip inside the `TITLE` bar; tabs sit
    /// flush on `y = TITLE` so the active tab merges into the toolbar below
    /// through concave shoulder fillets.
    pub const TAB_TOP: f32 = 6.0;
    /// Left start of the first tab, leaving room for its bottom-left concave
    /// foot (`TAB_FOOT_R`) to sweep cleanly into `x = 0`.
    pub const TAB_START_X: f32 = 10.0;
    /// Radius of the active tab's top convex corners.
    pub const TAB_TOP_R: f32 = 10.0;
    /// Radius of the active tab's bottom concave outer feet.
    pub const TAB_FOOT_R: f32 = 10.0;
    const TAB_MAX_W: f32 = 204.0;
    const TAB_MIN_W: f32 = 76.0;

    /// Width of each tab cell: nominal `204 px`, shrinking evenly as more tabs
    /// open so the strip and its `+` button never collide with the window dots.
    pub fn tab_width(self) -> f32 {
        let count = self.tabs.max(1) as f32;
        let available = (self.width - 124.0 - Self::TAB_START_X - 40.0).max(Self::TAB_MIN_W);
        (available / count).clamp(Self::TAB_MIN_W, Self::TAB_MAX_W)
    }

    pub fn tab(self, index: usize) -> Rect {
        let w = self.tab_width();
        Rect::new(
            Self::TAB_START_X + index as f32 * w,
            Self::TAB_TOP,
            w,
            TITLE - Self::TAB_TOP,
        )
    }

    /// Leading 15 × 15 folder glyph inside tab `index`.
    pub fn tab_icon(self, index: usize) -> Rect {
        let tab = self.tab(index);
        Rect::new(tab.x + 12.0, tab.y + (tab.height - 15.0) / 2.0, 15.0, 15.0)
    }

    pub fn tab_title(self, index: usize) -> Rect {
        let tab = self.tab(index);
        // Lift by 1 px so DirectWrite's line box aligns optically with the
        // leading folder glyph and trailing close cross.
        Rect::new(tab.x + 33.0, tab.y - 1.0, (tab.width - 63.0).max(0.0), tab.height)
    }

    /// The 20 px hit target around the tab's close cross.
    pub fn tab_close(self, index: usize) -> Rect {
        let tab = self.tab(index);
        Rect::new(
            tab.right() - 28.0,
            tab.y + (tab.height - 20.0) / 2.0,
            20.0,
            20.0,
        )
    }

    /// The new-tab button follows the last tab (clear of its concave foot).
    pub fn plus(self) -> Rect {
        let end = Self::TAB_START_X + self.tabs as f32 * self.tab_width();
        Rect::new(
            end + 10.0,
            Self::TAB_TOP + (TITLE - Self::TAB_TOP - 26.0) / 2.0,
            26.0,
            26.0,
        )
    }

    /// The three window dots, 26 px apart, red/green/blue from the left.
    /// Their hit squares are 22 px so the pointer does not need pixel aim.
    pub fn caption(self, index: usize) -> Rect {
        Rect::new(self.width - 107.0 + index as f32 * 26.0, 11.0, 22.0, 22.0)
    }

    pub fn caption_center(self, index: usize) -> (f32, f32) {
        let rect = self.caption(index);
        (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    // -----------------------------------------------------------------------
    // Toolbar
    // -----------------------------------------------------------------------

    /// Back and forward. Up and refresh stay on the keyboard and the menu.
    pub fn nav_button(self, index: usize) -> Rect {
        Rect::new(16.0 + index as f32 * 34.0, TITLE + 9.0, 28.0, 28.0)
    }

    /// The active tab's name, after the arrows.
    pub fn title_text(self) -> Rect {
        Rect::new(84.0, TITLE, (self.width - 84.0 - 380.0).max(0.0), TOOLBAR)
    }

    pub fn search(self) -> Rect {
        Rect::new(self.width - 386.0, TITLE + 9.0, 160.0, 28.0)
    }

    pub fn sort_button(self) -> Rect {
        Rect::new(self.width - 214.0, TITLE + 9.0, 28.0, 28.0)
    }

    pub fn more_button(self) -> Rect {
        Rect::new(self.width - 180.0, TITLE + 9.0, 28.0, 28.0)
    }

    pub fn inspector_button(self) -> Rect {
        Rect::new(self.width - 146.0, TITLE + 9.0, 28.0, 28.0)
    }

    /// A 96 px trough with three 32 px segments: list, grid and column.
    pub fn view_toggle(self) -> Rect {
        Rect::new(self.width - 112.0, TITLE + 9.0, 96.0, 28.0)
    }

    /// One segment of the view toggle.
    pub fn view_segment(self, index: usize) -> Rect {
        let trough = self.view_toggle();
        Rect::new(trough.x + index as f32 * 32.0, trough.y, 32.0, trough.height)
    }

    // -----------------------------------------------------------------------
    // Column header
    // -----------------------------------------------------------------------

    /// The header cell for a sort key: 0 name, 1 date, 2 size.
    pub fn header_cell(self, key: usize) -> Rect {
        let y = BODY + 4.0 + self.inbox_offset();
        match key {
            0 => Rect::new(CONTENT_X + 8.0, y, 140.0, 22.0),
            1 => Rect::new(self.date_x(), y, DATE_W, 22.0),
            _ => Rect::new(self.size_x(), y, SIZE_W, 22.0),
        }
    }

    /// The kind column's label; the design leaves it unsortable.
    pub fn header_kind(self) -> Rect {
        Rect::new(self.kind_x(), BODY + 4.0 + self.inbox_offset(), TYPE_W, 22.0)
    }

    // -----------------------------------------------------------------------
    // Sidebar
    // -----------------------------------------------------------------------

    /// A sidebar row's slab. `row.y` is measured from the sidebar's own top.
    pub fn sidebar_row(self, y: f32, h: f32) -> Rect {
        Rect::new(10.0, BODY + y, SIDEBAR - 20.0, h)
    }

    // -----------------------------------------------------------------------
    // Inspector
    // -----------------------------------------------------------------------

    pub fn inspector_hairline(self) -> Rect {
        Rect::new(
            self.width - INSPECTOR,
            BODY,
            1.0,
            (self.height - STATUS_H - BODY).max(0.0),
        )
    }

    pub fn inspector_panel(self) -> Rect {
        Rect::new(
            self.width - INSPECTOR + 1.0,
            BODY,
            INSPECTOR - 1.0,
            (self.height - STATUS_H - BODY).max(0.0),
        )
    }

    /// Clickable "位置" (location path) row inside the inspector panel: hover
    /// shows a subtle highlight + "复制路径" hint; clicking copies the full path.
    pub fn inspect_path_rect(self) -> Rect {
        let panel = self.inspector_panel();
        let y = panel.y + 250.0 + 3.0 * 26.0 - 2.0;
        Rect::new(panel.x + 12.0, y, (panel.width - 24.0).max(0.0), 42.0)
    }

    // -----------------------------------------------------------------------
    // Path bar and overlays
    // -----------------------------------------------------------------------

    pub fn crumbs(self) -> Rect {
        Rect::new(
            16.0,
            self.height - STATUS_H,
            (self.width - 420.0).max(0.0),
            STATUS_H,
        )
    }

    /// The editable path field inside the unified full-width bottom bar.
    pub fn path_field_rect(self) -> Rect {
        let bar = self.status_rect();
        Rect::new(
            12.0,
            bar.y + 4.0,
            (self.width - 24.0).max(40.0),
            (STATUS_H - 8.0).max(8.0),
        )
    }

    /// The text area inside `path_field_rect`, inset by horizontal padding.
    pub fn path_field_inner(self) -> Rect {
        let field = self.path_field_rect();
        Rect::new(
            field.x + 8.0,
            field.y,
            (field.width - 16.0).max(1.0),
            field.height,
        )
    }

    /// The dialog the window is waiting on, centred over it.
    ///
    /// Wide enough for a file name in the body without wrapping it, tall enough
    /// for a title, one line of text and the button row under both.
    pub fn ask_panel(self) -> Rect {
        Rect::new(
            ((self.width - DIALOG_W) / 2.0).max(0.0),
            ((self.height - DIALOG_H) / 2.0).max(0.0),
            DIALOG_W,
            DIALOG_H,
        )
    }

    /// Button `slot` of `count`, counted left to right along the dialog's
    /// footer. The row is right-aligned, so adding a button pushes the rest
    /// leftwards and the last one stays under the corner.
    pub fn ask_button(self, slot: usize, count: usize) -> Rect {
        let panel = self.ask_panel();
        let count = count.max(1);
        // Four answers (cancel / skip / keep both / replace) at the nominal
        // width would run past the panel's left edge, so a crowded row shares
        // the available width instead of overflowing.
        let available = panel.width - 40.0;
        let gap = ASK_BUTTON_GAP * (count - 1) as f32;
        let button = ASK_BUTTON_W.min((available - gap) / count as f32);
        let row = button * count as f32 + gap;
        let left = panel.x + panel.width - 20.0 - row;
        Rect::new(
            left + slot as f32 * (button + ASK_BUTTON_GAP),
            panel.y + panel.height - 20.0 - ASK_BUTTON_H,
            button,
            ASK_BUTTON_H,
        )
    }

    /// The centred "this folder is empty" block.
    pub fn notice(self) -> Rect {
        // In the column view the live column is one narrow strip, so a notice
        // centred on the whole content area reads as floating off to the right
        // of the folder it is talking about. It centres on that column instead.
        if self.view == View::Column {
            let visible = self.columns.max(1);
            let live = self.column_rect(visible - 1, visible);
            return Rect::new(live.x + 8.0, BODY + 60.0, (live.width - 16.0).max(0.0), 64.0);
        }
        Rect::new(
            CONTENT_X + 24.0,
            BODY + 60.0,
            (self.list_w() - 48.0).max(0.0),
            64.0,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_tabs_squeeze_cleanly_before_caption_dots() {
        let layout = Layout {
            width: 1120.0,
            height: 700.0,
            inspector: false,
            view: View::List,
            tabs: 8,
            columns: 1,
            inbox: false,
            inbox_filter: 0,
        };
        let first = layout.tab(0);
        assert_eq!(first.x, Layout::TAB_START_X);
        assert_eq!(first.bottom(), TITLE);
        let plus = layout.plus();
        let dots_left = layout.caption(0).x;
        assert!(
            plus.right() < dots_left,
            "plus button ({}) must stay left of caption dots ({})",
            plus.right(),
            dots_left
        );
    }

    #[test]
    fn inbox_capsules_never_overlap_header_or_rows() {
        for view in [View::List, View::Grid] {
            let layout = Layout {
                width: 1120.0,
                height: 700.0,
                inspector: false,
                view,
                tabs: 1,
                columns: 1,
                inbox: true,
                inbox_filter: 2,
            };
            let last_pill = layout.inbox_pill(3);
            let list = layout.list_rect();
            let expected_y = if view == View::List { LIST_Y + INBOX_BAR_H } else { GRID_Y + INBOX_BAR_H };
            assert_eq!(list.y, expected_y);
            for i in 0..4 {
                assert!(layout.inbox_pill(i).bottom() < list.y);
            }
            if view == View::List {
                let header = layout.header_cell(0);
                assert!(last_pill.bottom() <= header.y, "capsules sit above sort header");
                assert!(header.bottom() <= list.y, "list starts below shifted header");
            }
        }
        // Non-inbox layouts are pixel-identical to before.
        let plain = Layout {
            width: 1120.0,
            height: 700.0,
            inspector: false,
            view: View::List,
            tabs: 1,
            columns: 1,
            inbox: false,
            inbox_filter: 0,
        };
        assert_eq!(plain.list_rect().y, LIST_Y);
        assert_eq!(plain.header_hairline_y(), BODY + 27.0);
    }
}
