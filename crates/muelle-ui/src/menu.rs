//! Menu contents and their geometry.
//!
//! The desktop's context menu and the file manager's are the same menu: same
//! row height, same separator, same icon gutter, same shortcut column. Keeping
//! the model and the measurement here means they cannot drift apart, and means
//! the geometry can be tested without a window, a GPU or a mouse.

use crate::theme::Metrics;

/// What a row does when it is chosen. The caller decides what the number means;
/// this layer only carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionId(pub u32);

/// One actionable row.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub id: ActionId,
    pub label: String,
    /// A Segoe Fluent Icons codepoint, drawn in the icon gutter.
    pub icon: Option<char>,
    /// Keyboard chord shown right-aligned, such as "Ctrl+C".
    pub shortcut: Option<String>,
    pub enabled: bool,
}

impl Action {
    pub fn new(id: u32, label: impl Into<String>) -> Self {
        Self {
            id: ActionId(id),
            label: label.into(),
            icon: None,
            shortcut: None,
            enabled: true,
        }
    }

    pub fn icon(mut self, glyph: char) -> Self {
        self.icon = Some(glyph);
        self
    }

    pub fn shortcut(mut self, chord: impl Into<String>) -> Self {
        self.shortcut = Some(chord.into());
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }
}

/// A row that opens another panel to the side.
#[derive(Clone, Debug, PartialEq)]
pub struct Submenu {
    pub label: String,
    pub icon: Option<char>,
    pub rows: Vec<Row>,
}

/// One line of a menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Action(Action),
    Submenu(Submenu),
    /// A quiet heading that names the group below it. Not selectable.
    Group(String),
    /// A hairline with breathing room above and below.
    Separator,
}

impl Row {
    pub fn action(id: u32, label: impl Into<String>) -> Self {
        Self::Action(Action::new(id, label))
    }

    pub fn group(label: impl Into<String>) -> Self {
        Self::Group(label.into())
    }

    pub fn separator() -> Self {
        Self::Separator
    }

    pub fn submenu(label: impl Into<String>, rows: Vec<Row>) -> Self {
        Self::Submenu(Submenu {
            label: label.into(),
            icon: None,
            rows,
        })
    }

    /// Whether a row can take the keyboard's current-row highlight.
    fn selectable(&self) -> bool {
        match self {
            Self::Action(action) => action.enabled,
            Self::Submenu(_) => true,
            Self::Group(_) | Self::Separator => false,
        }
    }
}

/// A whole panel: the rows plus the size they need.
#[derive(Clone, Debug)]
pub struct Menu {
    pub rows: Vec<Row>,
}

impl Menu {
    pub fn new(rows: Vec<Row>) -> Self {
        Self { rows }
    }

    /// Measures the panel and every row inside it.
    ///
    /// `measure` returns the width a label needs. The caller supplies it because
    /// only the text stack knows how wide a string really is; `estimate` is the
    /// stand-in for callers that have none, and for tests.
    pub fn layout(&self, metrics: &Metrics, measure: impl Fn(&str) -> f32) -> MenuLayout {
        layout_rows(&self.rows, metrics, &measure)
    }
}

/// Where one row sits inside a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowRect {
    pub y: f32,
    pub height: f32,
    /// The row this one opens, for submenus.
    pub opens: bool,
}

/// A measured panel.
#[derive(Clone, Debug)]
pub struct MenuLayout {
    pub width: f32,
    pub height: f32,
    /// Where every label starts, measured from the panel's left edge. A panel
    /// with no icons hugs the edge; one with icons keeps the icon gutter so the
    /// labels still line up with each other.
    pub text_left: f32,
    pub rows: Vec<RowRect>,
}

/// Rough advance per character, used to pick a width before any real text stack
/// is involved. Real measurement should come from the shaper; this exists so a
/// menu always opens at a sane size even before fonts are ready.
pub fn estimate(label: &str) -> f32 {
    let mut units = 0.0;
    for character in label.chars() {
        // CJK and emoji are full-width; everything else in the shell's labels
        // is close enough to half-width.
        units += if character as u32 >= 0x2E80 {
            1.0
        } else {
            0.52
        };
    }
    units * 13.5
}

fn layout_rows(rows: &[Row], metrics: &Metrics, measure: &dyn Fn(&str) -> f32) -> MenuLayout {
    let metrics = *metrics;
    let has_submenu = rows.iter().any(|row| matches!(row, Row::Submenu(_)));
    let mut y = metrics.pad_y;
    let mut rects = Vec::with_capacity(rows.len());
    let mut widest = 0.0f32;
    let mut shortcut_column = 0.0f32;

    for row in rows {
        let (height, label_width, chord_width) = match row {
            Row::Group(label) => (metrics.row_height * 0.8, measure(label), 0.0),
            Row::Separator => (metrics.separator_height, 0.0, 0.0),
            Row::Action(action) => {
                let chord = action
                    .shortcut
                    .as_deref()
                    .map_or(0.0, |chord| measure(chord) + 12.0);
                (metrics.row_height, measure(&action.label), chord)
            }
            Row::Submenu(submenu) => (metrics.row_height, measure(&submenu.label), 24.0),
        };
        shortcut_column = shortcut_column.max(chord_width);
        widest = widest.max(label_width);
        rects.push(RowRect {
            y,
            height,
            opens: matches!(row, Row::Submenu(_)),
        });
        y += height;
    }

    let height = y + metrics.pad_y;
    let room = if has_submenu {
        metrics.submenu_room
    } else {
        0.0
    };
    let has_icon = rows.iter().any(|row| match row {
        Row::Action(action) => action.icon.is_some(),
        Row::Submenu(submenu) => submenu.icon.is_some(),
        Row::Group(_) | Row::Separator => false,
    });
    let text_left = if has_icon {
        metrics.gutter
    } else {
        metrics.text_left
    };
    let measure_width = widest + text_left + metrics.text_right + room + shortcut_column;
    let width = measure_width.clamp(metrics.menu_width, 360.0).ceil();

    MenuLayout {
        width,
        height,
        text_left,
        rows: rects,
    }
}

/// The first selectable row at or after `from`, wrapping at the ends. Used by
/// the arrow keys, and by opening a menu with nothing under the pointer.
pub fn next_selectable(rows: &[Row], from: Option<usize>, forward: bool) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let count = rows.len();
    let start = match from {
        Some(index) => index,
        None if forward => return (0..count).find(|&index| rows[index].selectable()),
        None => return (0..count).rev().find(|&index| rows[index].selectable()),
    };
    let mut index = start;
    for _ in 0..count {
        index = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        if rows[index].selectable() {
            return Some(index);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Action, Menu, Row, estimate, next_selectable};
    use crate::theme::Metrics;

    fn sample() -> Menu {
        Menu::new(vec![
            Row::group("桌面"),
            Row::Action(Action::new(1, "查看").icon('\u{E7B3}')),
            Row::Action(Action::new(2, "排序方式").shortcut("Ctrl+S")),
            Row::separator(),
            Row::Action(Action::new(3, "新建文件夹").disabled()),
            Row::submenu("新建", vec![Row::action(4, "文本文档")]),
            Row::separator(),
            Row::action(5, "显示设置"),
        ])
    }

    #[test]
    fn rows_stack_without_gaps() {
        let metrics = Metrics::default();
        let layout = sample().layout(&metrics, estimate);
        let mut expected = metrics.pad_y;
        for row in &layout.rows {
            assert_eq!(row.y, expected);
            expected += row.height;
        }
        assert_eq!(layout.height, expected + metrics.pad_y);
    }

    #[test]
    fn separators_are_shorter_than_rows() {
        let metrics = Metrics::default();
        let layout = sample().layout(&metrics, estimate);
        assert!(layout.rows[3].height < layout.rows[1].height);
    }

    #[test]
    fn width_respects_the_metrics_floor_and_a_sane_ceiling() {
        let metrics = Metrics::default();
        let width = sample().layout(&metrics, estimate).width;
        assert!(width >= metrics.menu_width, "a menu must not be narrower than the floor");
        assert!(width <= 360.0);
        let wide = Menu::new(vec![Row::action(1, "一".repeat(60))]);
        assert!(wide.layout(&metrics, estimate).width <= 360.0);
    }

    #[test]
    fn group_and_separator_are_skipped_by_the_keyboard() {
        let menu = sample();
        // Rows 0 (group), 3 and 6 (separators), 4 (disabled) are unreachable.
        assert_eq!(next_selectable(&menu.rows, None, true), Some(1));
        assert_eq!(next_selectable(&menu.rows, Some(1), true), Some(2));
        assert_eq!(next_selectable(&menu.rows, Some(2), true), Some(5));
        assert_eq!(next_selectable(&menu.rows, Some(5), true), Some(7));
        assert_eq!(next_selectable(&menu.rows, Some(1), false), Some(7));
        assert_eq!(next_selectable(&menu.rows, None, false), Some(7));
    }
}
