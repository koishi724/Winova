//! The shell's visual language: colours, distances and fonts in one place, so
//! that two surfaces built months apart still look like the same product.

mod icons;
mod list;
mod list_paint;
mod menu;
mod menu_paint;
mod scrollbar;
mod theme;
pub mod type_scale;

pub use icons::{
    FileKind, Glyph, Ico, draw as draw_ico, draw_at as draw_ico_at, draw_file as draw_file_icon,
};

pub use list::{Grid, Modifiers, Scroll, Selection, grid_columns};
pub use list_paint::{
    Column, HEADER_HEIGHT, RowSpec, RowState, column_rects, paint_header as paint_list_header,
    paint_rows as paint_list_rows,
};
pub use menu::{
    Action, ActionId, Menu, MenuLayout, Row, RowRect, Submenu, estimate, next_selectable,
};
pub use menu_paint::{menu_label_size, paint as paint_menu};
pub use scrollbar::{Bar, Grab, drag as drag_scrollbar, hit as hit_scrollbar, layout as layout_scrollbar, page_towards, paint as paint_scrollbar};
pub use theme::{
    Appearance, FROST_ALPHA, ICON_CORNER_RATIO, ICON_PLATE_ART_SCALE, ICON_PLATE_DARK_BORDER,
    ICON_PLATE_DARK_BOTTOM, ICON_PLATE_DARK_SOLID, ICON_PLATE_DARK_TOP, ICON_PLATE_LIGHT_BORDER,
    ICON_PLATE_LIGHT_BOTTOM, ICON_PLATE_LIGHT_SOLID, ICON_PLATE_LIGHT_TOP, Metrics,
    PANEL_FROST_DARK, PANEL_FROST_LIGHT, Palette, SHEET_RADIUS, Theme, TypeScale,
};
