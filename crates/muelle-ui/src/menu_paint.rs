//! Draws a measured menu onto a canvas.
//!
//! Nothing here decides anything: the rows, their heights and the panel width
//! all come from `menu::layout`, and every colour from `Theme`. What this file
//! owns is the arrangement inside a row — the icon gutter, the shortcut column,
//! the submenu chevron — which is the part that has to look identical on the
//! desktop and in the file manager.

use anyhow::Result;
use muelle_canvas::{Align, D2d, Paint, Radius, Rect, TextStyle, Weight};

use crate::menu::{Menu, MenuLayout, Row};
use crate::theme::Theme;

/// Inset of the separator from the panel edge. The selection uses the theme's
/// `slab_inset` instead, which is the value the drawn desktop menu uses.
const EDGE: f32 = 5.0;
/// Menu labels are a step above body text — the same rung the desktop's menu
/// uses, so both panels carry their weight at the same size.
const LABEL_GROWTH: f32 = 1.0;

/// The size a menu's labels are drawn at. The caller that measures labels
/// before laying the panel out has to use the same number, or the text it
/// measured and the text it draws disagree.
#[must_use]
pub fn menu_label_size(theme: &Theme) -> f32 {
    theme.type_scale.body + LABEL_GROWTH
}

/// The one column the chevron and the shortcut share, edge to edge, and the
/// air it keeps from the panel's border. The desktop menu's numbers: the two
/// are told apart by how much ink they carry, not by where they sit.
const CHEVRON: f32 = 20.0;
const SLOT_RIGHT: f32 = 10.0;
const CHEVRON_GLYPH: char = '\u{E76C}';

/// Draws the whole panel with its top-left corner at `at`.
pub fn paint(
    canvas: &D2d,
    theme: &Theme,
    menu: &Menu,
    layout: &MenuLayout,
    hovered: Option<usize>,
    at: (f32, f32),
) -> Result<()> {
    let (ox, oy) = at;
    let palette = theme.palette;
    let metrics = &theme.metrics;

    let panel = Rect::new(ox, oy, layout.width, layout.height);
    let panel_radius = Radius::circular(metrics.radius_panel);
    canvas.fill_rounded(
        panel,
        panel_radius,
        &Paint::solid(palette.surface_translucent),
    )?;
    canvas.stroke_rounded(
        panel,
        panel_radius,
        &Paint::solid(palette.border),
        1.0,
    )?;

    let label_size = menu_label_size(theme);
    let label_style = TextStyle::new(theme.type_scale.family, label_size).weight(Weight::Medium);
    let glyph_style = TextStyle::new(theme.type_scale.icon_family, label_size);

    for (index, (row, rect)) in menu.rows.iter().zip(&layout.rows).enumerate() {
        let top = oy + rect.y;

        match row {
            Row::Separator => {
                let y = top + rect.height / 2.0;
                canvas.line(
                    (ox + EDGE, y),
                    (ox + layout.width - EDGE, y),
                    &Paint::solid(palette.separator),
                    1.0,
                )?;
                continue;
            }
            Row::Group(label) => {
                canvas.text(
                    label,
                    Rect::new(ox + EDGE, top, layout.width - EDGE * 2.0, rect.height),
                    &TextStyle::new(theme.type_scale.family, theme.type_scale.caption)
                        .weight(Weight::Medium),
                    &Paint::solid(palette.text_disabled),
                )?;
                continue;
            }
            Row::Action(_) | Row::Submenu(_) => {}
        }

        let selected = hovered == Some(index);
        if selected {
            canvas.fill_rounded(
                Rect::new(
                    ox + metrics.slab_inset,
                    top,
                    layout.width - metrics.slab_inset * 2.0,
                    rect.height,
                ),
                Radius::circular(metrics.radius_control),
                &Paint::solid(palette.accent),
            )?;
        }

        let (label, icon, shortcut, enabled) = match row {
            Row::Action(action) => (
                action.label.as_str(),
                action.icon,
                action.shortcut.as_deref(),
                action.enabled,
            ),
            Row::Submenu(submenu) => (submenu.label.as_str(), submenu.icon, None, true),
            Row::Group(_) | Row::Separator => continue,
        };

        let ink = if selected {
            palette.accent_text
        } else if enabled {
            palette.text_primary
        } else {
            palette.text_disabled
        };
        let paint = Paint::solid(ink);
        let text_left = layout.text_left;

        if let Some(glyph) = icon {
            canvas.text(
                &glyph.to_string(),
                Rect::new(ox + EDGE, top, metrics.gutter - EDGE, rect.height),
                &glyph_style.align(Align::Center),
                &paint,
            )?;
        }

        // The shortcut and the chevron share one column at the right; the label
        // is clipped to whatever is left so a long name never runs under them.
        let reserved = if shortcut.is_some() || matches!(row, Row::Submenu(_)) {
            CHEVRON + SLOT_RIGHT
        } else {
            0.0
        };
        let label_width = (layout.width - text_left - reserved).max(0.0);
        canvas.text(
            label,
            Rect::new(ox + text_left, top, label_width, rect.height),
            &label_style,
            &paint,
        )?;

        if let Some(chord) = shortcut {
            // One letter, right-aligned in the shared slot, at 45 % — the same
            // column and the same ink the desktop menu draws.
            let ink = if selected {
                palette.accent_text
            } else {
                palette.text_primary
            };
            let hint = ink.with_alpha(0.45);
            canvas.text(
                chord,
                Rect::new(
                    ox + layout.width - SLOT_RIGHT - CHEVRON,
                    top,
                    CHEVRON,
                    rect.height,
                ),
                &TextStyle::new(theme.type_scale.family, label_size).align(Align::Right),
                &Paint::solid(hint),
            )?;
        }
        if matches!(row, Row::Submenu(_)) {
            canvas.text(
                &CHEVRON_GLYPH.to_string(),
                Rect::new(
                    ox + layout.width - SLOT_RIGHT - CHEVRON,
                    top,
                    CHEVRON,
                    rect.height,
                ),
                &glyph_style.align(Align::Right),
                &paint,
            )?;
        }
    }

    Ok(())
}
