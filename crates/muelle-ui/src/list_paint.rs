//! Draws the rows of a list, one row at a time.
//!
//! Only rows inside the viewport are ever passed in, so nothing here scales
//! with the size of the folder. What the file owns is the arrangement shared by
//! every list in the shell: the icon slot, the name column, and the detail
//! columns packed against the right edge. A folder and a search result and the
//! trash all line up because they all come through this function.

use anyhow::Result;
use muelle_canvas::{Align, Bitmap, D2d, Paint, Radius, Rect, TextStyle, Weight};

use crate::theme::Theme;

/// Outer margin on both sides of a row's content.
const PAD: f32 = 10.0;
/// Icons are drawn at the size Explorer uses, centred in the theme's gutter.
const ICON: f32 = 16.0;
/// Gap between the name and the first detail column.
const COLUMN_GAP: f32 = 16.0;
/// Height of the column header above a details list.
pub const HEADER_HEIGHT: f32 = 24.0;

/// One column of a details-style list, packed against the right edge.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub title: &'static str,
    pub width: f32,
    /// How the values in this column are aligned; numbers read best on the right.
    pub align: Align,
}

impl Column {
    pub const fn new(title: &'static str, width: f32) -> Self {
        Self {
            title,
            width,
            align: Align::Right,
        }
    }

    pub const fn left(title: &'static str, width: f32) -> Self {
        Self {
            title,
            width,
            align: Align::Left,
        }
    }
}

/// What a row looks like this frame. These stack: a row can be both hovered and
/// selected, and a hidden file is dimmed even while selected.
#[derive(Clone, Copy, Debug, Default)]
pub struct RowState {
    pub hovered: bool,
    pub selected: bool,
    pub dimmed: bool,
}

impl RowState {
    pub const NORMAL: Self = Self {
        hovered: false,
        selected: false,
        dimmed: false,
    };

    pub const fn selected() -> Self {
        Self {
            hovered: false,
            selected: true,
            dimmed: false,
        }
    }

    pub const fn hovered() -> Self {
        Self {
            hovered: true,
            selected: false,
            dimmed: false,
        }
    }

    pub const fn dimmed() -> Self {
        Self {
            hovered: false,
            selected: false,
            dimmed: true,
        }
    }
}

/// Everything needed to draw one row.
///
/// The icon is either a bitmap (a shell icon or a thumbnail) or a glyph from the
/// icon font; `None` for both leaves the slot empty so names stay aligned.
pub struct RowSpec<'a> {
    pub icon: Option<&'a Bitmap>,
    pub glyph: Option<char>,
    pub label: &'a str,
    pub cells: &'a [&'a str],
    pub state: RowState,
}

impl<'a> RowSpec<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            icon: None,
            glyph: None,
            label,
            cells: &[],
            state: RowState::NORMAL,
        }
    }

    pub fn icon(mut self, bitmap: &'a Bitmap) -> Self {
        self.icon = Some(bitmap);
        self
    }

    pub fn glyph(mut self, glyph: char) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn cells(mut self, cells: &'a [&'a str]) -> Self {
        self.cells = cells;
        self
    }

    pub fn state(mut self, state: RowState) -> Self {
        self.state = state;
        self
    }
}

/// Where each detail column starts and how wide it is, packed from the right.
///
/// Returned left to right so that the first column's x also marks where the name
/// column has to stop.
pub fn column_rects(width: f32, columns: &[Column]) -> Vec<(f32, f32)> {
    let mut rects = vec![(0.0, 0.0); columns.len()];
    let mut right = width - PAD;
    for (slot, column) in rects.iter_mut().zip(columns).rev() {
        let x = right - column.width;
        *slot = (x, column.width);
        right = x;
    }
    rects
}

/// Draws `rows` starting at `origin`, one row every `row_height`.
///
/// `rows` is the visible slice, in screen order. The caller is responsible for
/// having clipped to the viewport; a row that is half outside is still drawn,
/// which is what makes a scroll look continuous rather than chunky.
pub fn paint_rows(
    canvas: &D2d,
    theme: &Theme,
    rows: &[RowSpec],
    columns: &[Column],
    origin: (f32, f32),
    width: f32,
    row_height: f32,
) -> Result<()> {
    let palette = theme.palette;
    let metrics = &theme.metrics;
    let rects = column_rects(width, columns);
    let name_left = PAD + metrics.gutter;
    let name_width = rects
        .first()
        .map_or(width - name_left - PAD, |(x, _)| x - COLUMN_GAP - name_left)
        .max(0.0);

    let label_style = TextStyle::new(theme.type_scale.family, theme.type_scale.body);
    let glyph_style = TextStyle::new(theme.type_scale.icon_family, theme.type_scale.body);
    let inset = metrics.slab_inset;

    for (offset, row) in rows.iter().enumerate() {
        let y = origin.1 + offset as f32 * row_height;
        let slab = Rect::new(
            origin.0 + inset,
            y + 1.0,
            (width - inset * 2.0).max(0.0),
            (row_height - 2.0).max(0.0),
        );
        let radius = Radius::circular(metrics.radius_control);

        if row.state.selected {
            canvas.fill_rounded(slab, radius, &Paint::solid(palette.accent))?;
        } else if row.state.hovered {
            canvas.fill_rounded(slab, radius, &Paint::solid(palette.hover))?;
        }

        let ink = if row.state.selected {
            palette.accent_text
        } else if row.state.dimmed {
            palette.text_disabled
        } else {
            palette.text_primary
        };
        let paint = Paint::solid(ink);

        let icon_top = y + (row_height - ICON) / 2.0;
        let icon_left = origin.0 + PAD + (metrics.gutter - ICON) / 2.0;
        if let Some(bitmap) = row.icon {
            canvas.draw_bitmap(bitmap, Rect::new(icon_left, icon_top, ICON, ICON), 1.0)?;
        } else if let Some(glyph) = row.glyph {
            canvas.text(
                &glyph.to_string(),
                Rect::new(origin.0 + PAD, y, metrics.gutter, row_height),
                &glyph_style.align(Align::Center),
                &paint,
            )?;
        }

        canvas.text(
            row.label,
            Rect::new(origin.0 + name_left, y, name_width, row_height),
            &label_style,
            &paint,
        )?;

        let cell_paint = Paint::solid(if row.state.selected {
            palette.accent_text
        } else {
            palette.text_secondary
        });
        for ((value, (x, cell_width)), column) in row.cells.iter().zip(&rects).zip(columns) {
            if value.is_empty() {
                continue;
            }
            canvas.text(
                value,
                Rect::new(origin.0 + x, y, *cell_width, row_height),
                &TextStyle::new(theme.type_scale.family, theme.type_scale.caption)
                    .align(column.align),
                &cell_paint,
            )?;
        }
    }

    Ok(())
}

/// Draws the header row above a details list: the name title, the column titles,
/// then a hairline.
///
/// `name` is the title over the label column, which has no fixed width — it
/// takes whatever the detail columns leave, so it cannot be one of `columns`.
pub fn paint_header(
    canvas: &D2d,
    theme: &Theme,
    name: &str,
    columns: &[Column],
    origin: (f32, f32),
    width: f32,
) -> Result<()> {
    let palette = theme.palette;
    let rects = column_rects(width, columns);

    canvas.text(
        name,
        Rect::new(
            origin.0 + PAD,
            origin.1,
            rects
                .first()
                .map_or(0.0, |(x, _)| *x - PAD - COLUMN_GAP)
                .max(0.0),
            HEADER_HEIGHT,
        ),
        &TextStyle::new(theme.type_scale.family, theme.type_scale.caption)
            .weight(Weight::Medium),
        &Paint::solid(palette.text_secondary),
    )?;

    for (column, (x, cell_width)) in columns.iter().zip(&rects) {
        canvas.text(
            column.title,
            Rect::new(origin.0 + x, origin.1, *cell_width, HEADER_HEIGHT),
            &TextStyle::new(theme.type_scale.family, theme.type_scale.caption)
                .weight(Weight::Medium)
                .align(column.align),
            &Paint::solid(palette.text_secondary),
        )?;
    }

    let y = origin.1 + HEADER_HEIGHT - 0.5;
    canvas.line(
        (origin.0, y),
        (origin.0 + width, y),
        &Paint::solid(palette.separator),
        1.0,
    )?;
    Ok(())
}
