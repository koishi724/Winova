//! Lists and grids: what is scrolled, what is selected, and which rows a frame
//! has to draw.
//!
//! A folder can hold thirty thousand entries. Nothing here ever walks that list:
//! `Scroll` holds only the offset and the viewport, and `visible_rows` turns
//! them into the handful of indices that are actually on screen, so the cost of
//! a frame follows the height of the window rather than the size of the folder.
//! That is the difference between an Explorer that stutters while scrolling and
//! one that does not.
//!
//! Scroll velocity is kept here rather than in an animation layer because the
//! glide after a wheel notch is part of what "smooth" means: the offset is the
//! single source of truth and every frame just advances it.

use std::collections::BTreeSet;
use std::ops::Range;

use muelle_canvas::Rect;

/// How far a scrollable surface has travelled, and how fast it is still going.
///
/// `content` and `viewport` are both in device-independent pixels. The offset is
/// always clamped to `[0, content - viewport]`, so no caller can scroll past the
/// end by accident.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    offset: f32,
    velocity: f32,
    viewport: f32,
    content: f32,
}

impl Scroll {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn offset(&self) -> f32 {
        self.offset
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport
    }

    /// Height the content would need to show all of it.
    pub fn content_height(&self) -> f32 {
        self.content
    }

    /// The largest offset that still shows content; zero when everything fits.
    pub fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    pub fn set_viewport(&mut self, height: f32) {
        self.viewport = height.max(0.0);
        self.settle();
    }

    pub fn set_content(&mut self, height: f32) {
        self.content = height.max(0.0);
        self.settle();
    }

    /// Sets the content height from a row count and a row height, which is the
    /// only form a list ever needs.
    pub fn set_rows(&mut self, count: usize, row_height: f32) {
        self.set_content(count as f32 * row_height);
    }

    /// Pulls the offset back inside the valid range after the viewport or the
    /// content changed underneath it, which happens on every resize and refresh.
    fn settle(&mut self) {
        self.offset = self.offset.clamp(0.0, self.max_offset());
        if self.offset >= self.max_offset() {
            // Nothing left to glide into at the bottom.
            self.velocity = 0.0;
        }
    }

    /// Moves the surface, stopping exactly at either end.
    pub fn scroll_by(&mut self, delta: f32) {
        self.offset = (self.offset + delta).clamp(0.0, self.max_offset());
    }

    /// A wheel notch: moves now, then keeps gliding a little. The extra
    /// distance is deliberately short — a long glide makes a list feel loose.
    pub fn wheel(&mut self, delta: f32) {
        self.scroll_by(delta);
        // A precision touchpad sends dozens of small events per swipe. Summing
        // their glide made one gentle gesture accelerate into a fling and then
        // stop dead, which is what read as the list jumping. Same direction
        // keeps the larger of the two speeds; a reversal takes the new one, so
        // changing direction is still immediate.
        let wanted = (delta * 4.0).clamp(-1600.0, 1600.0);
        self.velocity = if self.velocity * wanted < 0.0 || wanted.abs() > self.velocity.abs() {
            wanted
        } else {
            self.velocity
        };
    }

    /// Positions the surface without any glide, for keyboard navigation and for
    /// jumping to a search hit.
    pub fn jump_to(&mut self, offset: f32) {
        self.offset = offset.clamp(0.0, self.max_offset());
        self.velocity = 0.0;
    }

    /// Advances the glide by one frame. Returns true while another frame is
    /// still needed, so a caller can stop its clock the moment motion ends.
    pub fn animate(&mut self, dt: f32) -> bool {
        if self.velocity == 0.0 {
            return false;
        }
        let before = self.offset;
        self.offset = (self.offset + self.velocity * dt).clamp(0.0, self.max_offset());
        // Hitting either end kills the glide rather than bouncing; the shell has
        // no rubber-band anywhere else, so it would look out of place here.
        if self.offset == before && self.velocity != 0.0 {
            self.velocity = 0.0;
            return false;
        }
        // Frame-rate independent friction: 2e-6 per second, which settles in
        // roughly a quarter of a second at 60 Hz.
        self.velocity *= 0.000002f32.powf(dt);
        if self.velocity.abs() < 4.0 {
            self.velocity = 0.0;
        }
        self.velocity != 0.0
    }

    /// Rows that intersect the viewport, in row coordinates.
    ///
    /// The upper bound is exclusive and may overrun the row count; callers that
    /// care clamp it against `count` or use `visible_rows_of`.
    pub fn visible_rows(&self, row_height: f32) -> Range<usize> {
        if row_height <= 0.0 || self.viewport <= 0.0 {
            return 0..0;
        }
        let first = (self.offset / row_height).floor().max(0.0) as usize;
        let last = ((self.offset + self.viewport) / row_height).ceil().max(0.0) as usize;
        first..last.max(first)
    }

    /// The same range, cut down to rows that exist.
    pub fn visible_rows_of(&self, row_height: f32, count: usize) -> Range<usize> {
        let range = self.visible_rows(row_height);
        range.start.min(count)..range.end.min(count)
    }

    /// Scrolls the smallest amount that brings `index` fully into view.
    pub fn reveal(&mut self, index: usize, row_height: f32) {
        if row_height <= 0.0 {
            return;
        }
        let top = index as f32 * row_height;
        let bottom = top + row_height;
        if top < self.offset {
            self.jump_to(top);
        } else if bottom > self.offset + self.viewport {
            self.jump_to(bottom - self.viewport);
        }
    }
}

/// Which modifier keys were held for a click, so the same `click` handles
/// replace, toggle and range selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        shift: false,
    };

    pub const fn ctrl() -> Self {
        Self {
            ctrl: true,
            shift: false,
        }
    }

    pub const fn shift() -> Self {
        Self {
            ctrl: false,
            shift: true,
        }
    }
}

/// The selected rows of a list, plus the anchor a range grows from.
///
/// `anchor` is where the last plain click landed; `lead` is where focus is now.
/// They differ during a shift-click or a shift-arrow, which is what lets the
/// user shrink a range again without starting over.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    rows: BTreeSet<usize>,
    anchor: Option<usize>,
    lead: Option<usize>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, index: usize) -> bool {
        self.rows.contains(&index)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Selected rows in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().copied()
    }

    /// The row with the keyboard cursor, if that row is still selected.
    pub fn lead(&self) -> Option<usize> {
        self.lead.filter(|index| self.rows.contains(index))
    }

    /// The row the keyboard acts on: the lead when it is selected, otherwise the
    /// first selected row, so `Delete` still works after a ctrl-click shuffle.
    pub fn focus(&self) -> Option<usize> {
        self.lead()
            .or_else(|| self.rows.iter().next().copied())
    }

    /// Replaces the selection with a single row.
    pub fn single(&mut self, index: usize) {
        self.rows.clear();
        self.rows.insert(index);
        self.anchor = Some(index);
        self.lead = Some(index);
    }

    /// Adds or removes one row, leaving the rest alone.
    pub fn toggle(&mut self, index: usize) {
        if !self.rows.remove(&index) {
            self.rows.insert(index);
        }
        self.anchor = Some(index);
        self.lead = Some(index);
    }

    /// Selects everything between the anchor and `index`.
    pub fn range_to(&mut self, index: usize) {
        let anchor = self.anchor.unwrap_or(index);
        let (low, high) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        self.rows.clear();
        self.rows.extend(low..=high);
        self.lead = Some(index);
    }

    /// One click, with whatever modifiers were held.
    pub fn click(&mut self, index: usize, modifiers: Modifiers) {
        if modifiers.shift {
            self.range_to(index);
        } else if modifiers.ctrl {
            self.toggle(index);
        } else if self.rows.contains(&index) {
            // Clicking inside an existing selection must not collapse it before
            // the button comes up, or a drag of that selection would start from
            // a single row.
            self.lead = Some(index);
        } else {
            self.single(index);
        }
    }

    pub fn select_all(&mut self, count: usize) {
        self.rows = (0..count).collect();
        self.lead = count.checked_sub(1);
        self.anchor = Some(0);
    }

    /// Replaces the selection with exactly these rows.
    ///
    /// The rubber band recomputes its set on every mouse move, so the previous
    /// frame's set must be replaced rather than merged — otherwise shrinking
    /// the band would leave the rows it passed over selected.
    pub fn replace(&mut self, rows: impl IntoIterator<Item = usize>) {
        self.rows = rows.into_iter().collect();
        self.anchor = self.rows.iter().next().copied();
        self.lead = self.rows.iter().next_back().copied();
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.anchor = None;
        self.lead = None;
    }

    /// Keeps the selection inside the current row count, for after a refresh
    /// that removed files.
    pub fn truncate(&mut self, count: usize) {
        self.rows = self.rows.iter().copied().filter(|index| *index < count).collect();
        self.anchor = self.anchor.filter(|index| *index < count);
        self.lead = self.lead.filter(|index| *index < count);
    }

    /// Moves the cursor by `delta` rows. With `extend` the selection grows from
    /// the anchor, as shift-arrow does; otherwise it collapses to the new row.
    /// Returns the row focus landed on, or `None` when the list is empty.
    pub fn move_by(&mut self, delta: isize, count: usize, extend: bool) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let Some(current) = self.focus() else {
            // Nothing was focused yet: the first arrow selects the first row
            // rather than jumping a row in from the top.
            self.single(0);
            return Some(0);
        };
        let next = (current as isize)
            .saturating_add(delta)
            .clamp(0, count as isize - 1) as usize;
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(current);
            }
            self.range_to(next);
        } else {
            self.single(next);
        }
        Some(next)
    }
}

/// Column count for a grid that packs cells of a fixed width.
///
/// Returns at least one column: a grid narrower than a single cell still has to
/// show something, as it does while a window is being resized.
pub fn grid_columns(width: f32, cell_width: f32, gap: f32) -> usize {
    if cell_width <= 0.0 {
        return 1;
    }
    let pitch = cell_width + gap;
    (((width + gap) / pitch).floor() as usize).max(1)
}

/// A grid of equally sized cells, as the icon and thumbnail views are.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub cell_width: f32,
    pub cell_height: f32,
    pub gap_x: f32,
    pub gap_y: f32,
}

impl Grid {
    pub const fn new(cell_width: f32, cell_height: f32, gap_x: f32, gap_y: f32) -> Self {
        Self {
            cell_width,
            cell_height,
            gap_x,
            gap_y,
        }
    }

    pub fn columns(&self, width: f32) -> usize {
        grid_columns(width, self.cell_width, self.gap_x)
    }

    /// Height the whole grid needs at this width, for the scroll's content size.
    pub fn content_height(&self, count: usize, width: f32) -> f32 {
        if count == 0 {
            return 0.0;
        }
        let columns = self.columns(width);
        let rows = count.div_ceil(columns);
        rows as f32 * self.cell_height + (rows.saturating_sub(1)) as f32 * self.gap_y
    }

    /// Where cell `index` sits, relative to the grid's top-left corner.
    pub fn cell(&self, index: usize, width: f32) -> Rect {
        let columns = self.columns(width);
        let column = index % columns;
        let row = index / columns;
        Rect::new(
            column as f32 * (self.cell_width + self.gap_x),
            row as f32 * (self.cell_height + self.gap_y),
            self.cell_width,
            self.cell_height,
        )
    }

    /// Which cell a point falls in, ignoring the gaps between cells.
    pub fn hit(&self, at: (f32, f32), count: usize, width: f32) -> Option<usize> {
        if count == 0 || at.0 < 0.0 || at.1 < 0.0 {
            return None;
        }
        let columns = self.columns(width);
        let pitch_x = self.cell_width + self.gap_x;
        let pitch_y = self.cell_height + self.gap_y;
        let column = (at.0 / pitch_x).floor();
        let row = (at.1 / pitch_y).floor();
        // A point in the gap belongs to no cell, not to the nearest one.
        if at.0 - column * pitch_x > self.cell_width || at.1 - row * pitch_y > self.cell_height {
            return None;
        }
        let index = row as usize * columns + column as usize;
        (index < count).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::{Grid, Modifiers, Scroll, Selection, grid_columns};

    fn scroll(offset: f32, viewport: f32, content: f32) -> Scroll {
        let mut scroll = Scroll::new();
        scroll.set_viewport(viewport);
        scroll.set_content(content);
        scroll.jump_to(offset);
        scroll
    }

    #[test]
    fn scrolling_stops_at_both_ends() {
        let mut scroll = scroll(0.0, 100.0, 260.0);
        scroll.scroll_by(-50.0);
        assert_eq!(scroll.offset(), 0.0);
        scroll.scroll_by(1000.0);
        assert_eq!(scroll.offset(), 160.0);
    }

    #[test]
    fn content_shorter_than_the_viewport_never_scrolls() {
        let mut scroll = scroll(0.0, 200.0, 120.0);
        scroll.wheel(80.0);
        assert_eq!(scroll.offset(), 0.0);
        assert_eq!(scroll.max_offset(), 0.0);
    }

    #[test]
    fn a_wheel_notch_glides_then_settles() {
        let mut scroll = scroll(0.0, 100.0, 5000.0);
        scroll.wheel(120.0);
        let after_wheel = scroll.offset();
        assert!(after_wheel > 100.0, "the notch itself has to move something");

        let mut frames = 0;
        while scroll.animate(1.0 / 60.0) {
            frames += 1;
            assert!(frames < 60, "the glide never settled");
        }
        assert!(scroll.offset() > after_wheel, "the glide added no distance");
        // Settling has to be quick; a long tail reads as a loose list.
        assert!(frames < 30, "the glide lasted {frames} frames");
        // And it must not carry the list far past where the wheel put it.
        assert!(
            scroll.offset() - after_wheel < 120.0,
            "the glide ran {} px past the notch",
            scroll.offset() - after_wheel
        );
    }

    #[test]
    fn visible_rows_cover_partial_rows_at_both_edges() {
        let scroll = scroll(30.0, 100.0, 1000.0);
        // Offset 30 with 24 px rows starts inside row 1 and ends inside row 5.
        assert_eq!(scroll.visible_rows(24.0), 1..6);
    }

    #[test]
    fn visible_rows_are_cut_to_the_row_count() {
        let scroll = scroll(0.0, 1000.0, 48.0);
        assert_eq!(scroll.visible_rows_of(24.0, 2), 0..2);
    }

    #[test]
    fn reveal_moves_the_smallest_distance() {
        let mut scroll = scroll(0.0, 100.0, 1000.0);
        // Already visible.
        scroll.reveal(2, 24.0);
        assert_eq!(scroll.offset(), 0.0);
        // Below the fold: the row's bottom lands on the viewport's bottom.
        scroll.reveal(8, 24.0);
        assert_eq!(scroll.offset(), (9 * 24) as f32 - 100.0);
        // Above the fold: the row's top lands on the viewport's top.
        scroll.reveal(1, 24.0);
        assert_eq!(scroll.offset(), 24.0);
    }

    #[test]
    fn click_replaces_toggle_extends() {
        let mut selection = Selection::new();
        selection.click(4, Modifiers::NONE);
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![4]);

        selection.click(7, Modifiers::shift());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![4, 5, 6, 7]);

        // Shrinking the range keeps the original anchor.
        selection.click(5, Modifiers::shift());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![4, 5]);

        selection.click(9, Modifiers::ctrl());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![4, 5, 9]);

        selection.click(9, Modifiers::ctrl());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![4, 5]);
    }

    #[test]
    fn clicking_inside_a_selection_keeps_it() {
        let mut selection = Selection::new();
        selection.click(1, Modifiers::NONE);
        selection.click(3, Modifiers::shift());
        selection.click(2, Modifiers::NONE);
        assert_eq!(selection.len(), 3, "a plain click inside must not collapse");
        assert_eq!(selection.lead(), Some(2));
    }

    #[test]
    fn arrows_move_and_stop_at_the_edges() {
        let mut selection = Selection::new();
        assert_eq!(selection.move_by(1, 10, false), Some(0));
        assert_eq!(selection.move_by(3, 10, false), Some(3));
        assert_eq!(selection.move_by(-10, 10, false), Some(0));
        assert_eq!(selection.move_by(100, 10, false), Some(9));
        assert_eq!(selection.move_by(1, 0, false), None);
    }

    #[test]
    fn extending_with_arrows_grows_and_shrinks_from_the_anchor() {
        let mut selection = Selection::new();
        selection.single(2);
        selection.move_by(2, 10, true);
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![2, 3, 4]);
        selection.move_by(-1, 10, true);
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn truncate_drops_rows_that_no_longer_exist() {
        let mut selection = Selection::new();
        selection.select_all(5);
        selection.truncate(2);
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(selection.focus(), Some(0));
    }

    #[test]
    fn grid_columns_never_reports_zero() {
        assert_eq!(grid_columns(10.0, 96.0, 8.0), 1);
        assert_eq!(grid_columns(96.0, 96.0, 8.0), 1);
        assert_eq!(grid_columns(400.0, 96.0, 8.0), 3);
    }

    #[test]
    fn grid_cells_and_hits_agree() {
        let grid = Grid::new(96.0, 110.0, 8.0, 8.0);
        let width = 400.0;
        assert_eq!(grid.columns(width), 3);
        for index in 0..9 {
            let cell = grid.cell(index, width);
            let centre = (cell.x + cell.width / 2.0, cell.y + cell.height / 2.0);
            assert_eq!(grid.hit(centre, 9, width), Some(index));
        }
        // The gap between the first and second column hits nothing.
        assert_eq!(grid.hit((98.0, 10.0), 9, width), None);
        // Past the last row.
        assert_eq!(grid.hit((10.0, 1000.0), 9, width), None);
    }
}
