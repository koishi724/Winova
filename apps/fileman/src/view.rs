//! Drawing the window.
//!
//! This is a transcription of the approved design, coordinate by coordinate.
//! The order matters: the content card is opaque and clipped, the frame around
//! it is left transparent so the compositor's blur shows through, and the menus
//! are drawn last because they sit above both.

use std::cell::RefCell;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Quality, Radius, Rect, TextStyle, Weight};
use muelle_shell::icons::IconImage;
use muelle_ui::{
    FileKind, Ico, Menu, MenuLayout, Metrics, Selection, Theme, draw_file_icon, draw_ico,
    paint_menu,
};

use crate::layout::{
    BODY, CARD_RADIUS, CELL, CELLS, CONTENT_X, DATE_W, ICON, ICON_X, Layout, NAME_X, ROW, SIDEBAR,
    SIZE_W, STATUS_H, TITLE, TYPE_W, View,
};
use crate::model::{
    ColumnView, Crumb, Entry, RowKind, SidebarRow, SortKey, path_uses_shell_icon,
};

/// How far the label sits above the centre of its row.
///
/// DirectWrite centres a run by its line box, and a 12.5 px run has more room
/// under the baseline than above the x-height: measured on screen, the text
/// lands about a pixel and a half below the icon it sits next to. Lifting the
/// label rect by that much is what puts the two on one optical centre.
const LABEL_LIFT: f32 = 1.5;

/// How far the selection wash is pulled in from the top and bottom of its row.
///
/// A run of selected rows is common — a whole folder after `Ctrl+A` — and a
/// full-height slab turns it into one grey bar where the individual rows stop
/// reading as rows. Three pixels each end leaves a 6 px seam between them.
const SELECT_INSET: f32 = 3.0;

/// What the pointer is over, so hover states can be drawn without the paint
/// code knowing how hit testing works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hover {
    #[default]
    None,
    /// The body of a tab, which switches to it.
    Tab(usize),
    TabClose(usize),
    Plus,
    Sort,
    More,
    Inspector,
    Caption(usize),
    Nav(usize),
    Crumb(usize),
    /// The path bar itself, away from its pills: a click opens the field.
    PathBar,
    Search,
    ViewList,
    ViewGrid,
    ViewColumn,
    Header(usize),
    /// One of the 4 filter capsules in the "暂存与大文件" view (0..4).
    InboxFilter(usize),
    Row(usize),
    Cell(usize),
    /// A row of one of the parent columns: (column, row).
    ColumnRow(usize, usize),
    Sidebar(usize),
    InspectOpen,
    InspectReveal,
    /// Clickable "位置" path block in the inspector panel (click copies path).
    InspectPath,
    /// One button of the centred dialog, by slot in its row.
    Ask(usize),
    /// Global index of a row inside the Smart Organize preview overlay.
    OrganizeRow(usize),
    OrganizeCancel,
    OrganizeApply,
}

/// A context menu, ready to draw: the rows, the size they need, and where the
/// panel's top-left corner goes.
pub struct MenuScene<'a> {
    pub menu: &'a Menu,
    /// Row measurements, squeezed when the menu would not fit the window.
    pub metrics: Metrics,
    pub layout: &'a MenuLayout,
    pub at: (f32, f32),
    pub hovered: Option<usize>,
    /// The window behind the panel, blurred: what the glass shows.
    pub glass: Option<&'a crate::frost::Glass>,
}

/// One button of the centred dialog.
#[derive(Clone, Copy, Debug)]
pub struct AskButton<'a> {
    pub label: &'a str,
    pub tone: AskTone,
}

/// How a dialog button is filled, which is also how much it costs to press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskTone {
    /// Outlined: the way out, and the answers that change nothing.
    Plain,
    /// Filled with the accent: what the dialog is recommending.
    Accent,
    /// Filled red: the answer that destroys something.
    Danger,
}

/// The dialog the window is waiting on.
///
/// The buttons are drawn in the same order the caller laid them out, so the
/// slot a click reports and the slot that is painted cannot disagree.
#[derive(Clone, Copy)]
pub struct AskScene<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub buttons: &'a [AskButton<'a>],
    pub hover: Option<usize>,
}

/// The drop hint: what a drag over the window is about to do.
///
/// Same gesture, two outcomes — a move inside one volume, a copy across volumes
/// or with Ctrl down. Without a chip saying which, the drag is a guess.
pub struct DropScene<'a> {
    /// The folder's name, as the chip shows it.
    pub name: &'a str,
    pub copy: bool,
    /// Where the pointer is, in window coordinates.
    pub at: (f32, f32),
}

/// A row being renamed in place.
pub struct Rename<'a> {
    pub index: usize,
    pub text: &'a str,
    /// Where the caret sits, counted in characters from the start.
    pub caret: usize,
    /// Selected character range `(start, end)` with `end > start`, drawn with
    /// an accent selection wash behind the text.
    pub selection: Option<(usize, usize)>,
    /// What the IME is composing, drawn inline with an underline until it is
    /// committed into `text`.
    pub composition: &'a str,
}

/// Everything the inspector panel shows about the selection.
pub struct Inspector<'a> {
    pub path: &'a PathBuf,
    pub name: &'a str,
    /// "类型 · 大小", the line under the name.
    pub detail: &'a str,
    pub date: &'a str,
    pub type_text: &'a str,
    pub size: &'a str,
    pub place: &'a str,
    pub kind: Option<FileKind>,
    /// True right after clicking "位置" so the row shows "已复制 ✓".
    pub path_copied: bool,
}

/// Everything one frame needs.
/// The path field, while it has the keyboard.
pub struct PathEdit<'a> {
    pub text: &'a str,
    pub caret: usize,
    /// A selected run in characters, drawn as a highlight.
    pub selection: Option<(usize, usize)>,
    /// What the IME is composing, drawn inline with an underline until committed.
    pub composition: &'a str,
}

pub struct Scene<'a> {
    pub layout: Layout,
    pub theme: Theme,
    /// True while the compositor's blur is behind the window, which is what the
    /// frame and the sidebar are meant to show instead of a fill.
    pub glass: bool,
    /// One label per open tab, and which one is showing.
    pub tabs: &'a [String],
    pub active: usize,
    /// The tab currently pulled out of the strip, if any. It is not drawn: it
    /// is in the pointer's hand, and letting go opens a window for it.
    pub dragging: Option<usize>,
    pub entries: &'a [Entry],
    /// The levels behind the live one, in column view only.
    pub columns: &'a [ColumnView],
    /// True while the recycle bin is on screen: its rows carry where each item
    /// came from instead of a file kind, and its dates are deletion dates.
    pub bin: bool,
    pub offset: f32,
    pub selected: &'a Selection,
    pub hover: Hover,
    /// The rubber band being dragged, as left/top/right/bottom in content
    /// space. Drawn inside the content clip so it never paints over the chrome.
    pub band: Option<(f32, f32, f32, f32)>,
    pub sidebar: &'a [SidebarRow],
    pub crumbs: &'a [Crumb],
    /// Filled while painting so a press can hit the same pills that were drawn.
    pub crumb_spans: &'a RefCell<Vec<(usize, Rect)>>,
    pub sort: SortKey,
    pub ascending: bool,
    pub status_left: &'a str,
    /// The path bar in edit mode: what has been typed and where the caret is.
    /// While this is set the crumbs are not drawn — the bar is a field.
    pub path_edit: Option<PathEdit<'a>>,
    pub status_right: &'a str,
    /// Real thumbnails, keyed by path; entries without one fall back to the
    /// drawn sheet icon.
    pub thumbs: &'a HashMap<PathBuf, IconImage>,
    /// Lowercased paths currently marked "Cut" on the system clipboard so
    /// Fileman renders them dimmed (icon + label) until pasted or copied over.
    pub cut_paths: &'a std::collections::HashSet<String>,
    /// What the search box holds; empty shows its placeholder.
    pub query: &'a str,
    /// True while the search box has the keyboard, which draws its caret.
    pub searching: bool,
    pub menu: Option<MenuScene<'a>>,
    /// The panel hanging off the menu's row under the pointer.
    pub submenu: Option<MenuScene<'a>>,
    pub ask: Option<AskScene<'a>>,
    /// Smart Organize "before -> after" confirmation overlay, if open.
    pub organize_preview: Option<OrganizePreviewScene>,
    /// Set while files are dragging over the window.
    pub drop: Option<DropScene<'a>>,
    pub rename: Option<Rename<'a>>,
    pub inspector: Option<Inspector<'a>>,
    pub failed: bool,
    pub notice: Option<(&'a str, &'a str)>,
}

/// Opacity applied uniformly to cut items (icon + text + metadata columns).
/// Pure alpha fade matches Explorer (`LVIS_CUT`) and Finder without darkening
/// or desaturating the underlying colors.
const CUT_OPACITY: f32 = 0.50;

fn is_cut(scene: &Scene, entry: &Entry) -> bool {
    !scene.cut_paths.is_empty()
        && scene
            .cut_paths
            .contains(&entry.path.to_string_lossy().to_lowercase())
}

fn draw_dimmed(
    canvas: &D2d,
    rect: Rect,
    opacity: f32,
    paint: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if opacity >= 0.999 {
        return paint();
    }
    let mut b = canvas.path()?;
    b.rounded_rect(rect, 0.0);
    let mask = b.build()?;
    canvas.push_mask(&mask, rect, opacity)?;
    let res = paint();
    canvas.pop_mask();
    res
}

/// One entry's icon at `side`: the user's folder artwork for folders, the
/// drawn type glyph for everything else. One function so a folder looks the
/// same in the list, the grid and the parent columns.
fn draw_entry_icon(
    canvas: &D2d,
    entry: &Entry,
    rect: Rect,
    side: f32,
    plate: Color,
    opacity: f32,
    thumbs: &HashMap<PathBuf, IconImage>,
) -> Result<()> {
    if entry.folder
        && let Some(art) = folder_art()
    {
        let bitmap = canvas.bitmap(&art.bgra, art.width, art.height)?;
        return canvas.draw_bitmap_with(&bitmap, rect, opacity, Quality::Cubic);
    }
    if !entry.folder
        && entry.uses_shell_icon()
        && let Some(art) = thumbs.get(&entry.path)
    {
        let (w, h) = (art.width as f32, art.height as f32);
        let scale = (rect.width / w).min(rect.height / h);
        let fit = Rect::new(
            rect.x + (rect.width - w * scale) / 2.0,
            rect.y + (rect.height - h * scale) / 2.0,
            w * scale,
            h * scale,
        );
        let bitmap = canvas.bitmap(&art.bgra, art.width, art.height)?;
        return canvas.draw_bitmap_with(&bitmap, fit, opacity, Quality::Cubic);
    }
    let plate = if opacity < 0.999 {
        Color::from_rgba8(0, 0, 0, 0)
    } else {
        plate
    };
    draw_dimmed(canvas, rect, opacity, || {
        draw_file_icon(canvas, entry.kind, rect, side * 0.58, true, plate)
    })
}

/// The folder artwork the user drew, baked into the binary.
///
/// Folders are the one thing in a file browser that is seen more than any
/// other, and a vector glyph next to a 3D-looking folder icon in the dock reads
/// as two different shells. Decoded once; every row and cell shares it.
fn folder_art() -> Option<&'static IconImage> {
    static ART: OnceLock<Option<IconImage>> = OnceLock::new();
    ART.get_or_init(|| {
        let bytes = include_bytes!("../assets/folder.png");
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .ok()?;
        let mut rgba = vec![0; reader.output_buffer_size()?];
        let output = reader.next_frame(&mut rgba).ok()?;
        if output.color_type != png::ColorType::Rgba || output.bit_depth != png::BitDepth::Eight {
            return None;
        }
        let mut bgra = Vec::with_capacity(output.buffer_size());
        for pixel in rgba[..output.buffer_size()].as_chunks::<4>().0 {
            let alpha = u16::from(pixel[3]);
            bgra.extend_from_slice(&[
                (u16::from(pixel[2]) * alpha / 255) as u8,
                (u16::from(pixel[1]) * alpha / 255) as u8,
                (u16::from(pixel[0]) * alpha / 255) as u8,
                pixel[3],
            ]);
        }
        Some(IconImage {
            width: output.width,
            height: output.height,
            bgra,
        })
    })
    .as_ref()
}

/// The family every run of text in this window uses.
///
/// `TextStyle` borrows a `&'static str`, and the family is chosen at run time
/// (Windows 11 renamed it), so it is stored once per thread and read by the text
/// helper. Setting it costs one store per frame.
struct Family;

impl Family {
    fn set(family: &'static str) {
        FAMILY.with(|current| *current.borrow_mut() = family);
    }

    fn get() -> &'static str {
        FAMILY.with(|current| *current.borrow())
    }
}

thread_local! {
    static FAMILY: RefCell<&'static str> = const { RefCell::new("Segoe UI") };
}

pub fn paint(canvas: &D2d, scene: &Scene) -> Result<()> {
    paint_layers(canvas, scene, true)
}

/// The same drawing with the menus left out.
///
/// This is what a menu's glass shows: the window as it is *behind* the panel,
/// so the blur under the rows belongs to the rows they cover.
pub fn paint_under(canvas: &D2d, scene: &Scene) -> Result<()> {
    paint_layers(canvas, scene, false)
}

fn paint_layers(canvas: &D2d, scene: &Scene, overlay: bool) -> Result<()> {
    Family::set(scene.theme.type_scale.family);
    let palette = scene.theme.palette;
    let layout = scene.layout;

    // The frame is glass when the compositor agreed to blur, and a solid colour
    // when it did not — a hole in the window would be worse than flat paint.
    //
    // The tint is ours even when the blur is on: Windows 11 no longer honours
    // the accent policy's colour for acrylic, so the wash has to carry the
    // appearance. The sidebar, title bar, toolbar and path bar show this wash;
    // the content card is painted opaque on top of it.
    // Unified panel glass recipe across the window chrome (active tab,
    // toolbar, sidebar, and merged full-width bottom status bar), paired with
    // a subtly recessed tab-strip trough above the connected ridge curve.
    // Splitting the fill strictly along the ridge avoids overlapping translucent
    // passes, so the active tab merges into the toolbar with zero alpha seam.
    let dark = scene.theme.appearance.is_dark();
    let wash = if scene.glass {
        if dark {
            Color::from_rgba8(32, 34, 38, muelle_ui::PANEL_FROST_DARK)
        } else {
            Color::from_rgba8(246, 246, 248, muelle_ui::PANEL_FROST_LIGHT)
        }
    } else {
        palette.surface
    };
    let strip_wash = if scene.glass {
        if dark {
            Color::from_rgba8(
                18,
                20,
                24,
                muelle_ui::PANEL_FROST_DARK.saturating_add(28),
            )
        } else {
            Color::from_rgba8(
                226,
                231,
                238,
                muelle_ui::PANEL_FROST_LIGHT.saturating_add(18),
            )
        }
    } else if dark {
        Color::from_rgba8(0x0E, 0x10, 0x14, 255)
    } else {
        Color::from_rgba8(0xE8, 0xEC, 0xF2, 255)
    };
    let active_tab = (scene.dragging != Some(scene.active) && scene.active < scene.tabs.len())
        .then(|| layout.tab(scene.active));
    paint_chrome_split(canvas, layout, active_tab, strip_wash, wash)?;

    // Toolbar and active tab share the exact same unified chrome fill.
    paint_toolbar(canvas, scene)?;

    paint_content(canvas, scene)?;

    paint_sidebar(canvas, scene)?;
    // Hairline between sidebar and content card: terminates cleanly at
    // `layout.height - STATUS_H` so the merged bottom bar has zero vertical split.
    canvas.fill_rect(
        Rect::new(
            SIDEBAR,
            BODY + CARD_RADIUS,
            1.0,
            (layout.height - STATUS_H - BODY - CARD_RADIUS).max(0.0),
        ),
        &Paint::solid(palette.separator),
    )?;
    paint_title_bar(canvas, scene)?;
    paint_status(canvas, scene)?;
    if overlay {
        if let Some(menu) = &scene.menu {
            paint_context_menu(
                canvas,
                &scene.theme,
                menu.menu,
                menu.metrics,
                menu.layout,
                menu.hovered,
                menu.at,
                menu.glass,
            )?;
        }
        if let Some(submenu) = &scene.submenu {
            paint_context_menu(
                canvas,
                &scene.theme,
                submenu.menu,
                submenu.metrics,
                submenu.layout,
                submenu.hovered,
                submenu.at,
                submenu.glass,
            )?;
        }
    }
    if let Some(ask) = scene.ask {
        paint_ask(canvas, scene, ask)?;
    }
    if let Some(preview) = &scene.organize_preview {
        paint_organize_preview(canvas, scene, preview)?;
    }
    // Last, over everything: while a drag is in flight it is the one thing the
    // person needs to read.
    if let Some(drop) = &scene.drop {
        paint_drop_hint(canvas, scene, drop)?;
    }
    Ok(())
}

/// The chip beside the pointer: "移动到 「x」" or "复制到 「x」".
///
/// The system's own drag cursor only shows a tiny +/arrow badge, which on a
/// photograph-heavy window is invisible. This says it in words, on the same
/// material as the rest of the window's overlays.
fn paint_drop_hint(canvas: &D2d, scene: &Scene, drop: &DropScene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    let verb = if drop.copy { "复制到" } else { "移动到" };
    let label = format!("{verb} 「{}」", drop.name);
    let height = 30.0;
    // `estimate` is the menu's rough advance at 13.5 px; the chip sets its run
    // at 12.5, and a chip a few pixels wide is not a layout bug.
    let width = 26.0 + muelle_ui::estimate(&label) * (12.5 / 13.5);
    // Beside the pointer and below it, then pulled back inside the window so a
    // drop near the right edge still shows the whole chip.
    let x = (drop.at.0 + 18.0).min(layout.width - width - 8.0).max(8.0);
    let y = (drop.at.1 + 20.0).min(layout.height - height - 8.0).max(8.0);
    let chip = Rect::new(x, y, width, height);
    canvas.fill_rounded(
        chip,
        Radius::circular(8.0),
        &Paint::solid(Color::from_rgba8(22, 24, 30, 235)),
    )?;
    canvas.stroke_rounded(
        chip,
        Radius::circular(8.0),
        &Paint::solid(Color::from_rgba8(255, 255, 255, 38)),
        1.0,
    )?;
    // The + / arrow the system would draw, made explicit: a copy adds a second
    // file, a move takes the only one away.
    let glyph = if drop.copy { "＋" } else { "→" };
    text(
        canvas,
        glyph,
        Rect::new(chip.x + 8.0, chip.y, 14.0, chip.height),
        12.5,
        Weight::Medium,
        if drop.copy {
            palette.accent
        } else {
            Color::WHITE
        },
        Align::Center,
    )?;
    text(
        canvas,
        &label,
        Rect::new(chip.x + 24.0, chip.y, chip.width - 30.0, chip.height),
        12.5,
        Weight::Regular,
        Color::WHITE,
        Align::Left,
    )
}

/// The row/list context menu.
///
/// `paint_menu` is shared with the desktop's menu bar, where the selection slab
/// is the system accent. A menu opened inside this window would then be the only
/// blue thing in it, so the roles are re-pointed at the material this window is
/// made of: the panel is the same #16 18 1D lift as the "new" dropdown, the
/// selection is the quiet white wash every row here uses, and the ink stays
/// primary. Nothing is duplicated — the arrangement is still `paint_menu`'s.

fn paint_context_menu(
    canvas: &D2d,
    theme: &Theme,
    menu: &Menu,
    metrics: Metrics,
    layout: &MenuLayout,
    hovered: Option<usize>,
    at: (f32, f32),
    glass: Option<&crate::frost::Glass>,
) -> Result<()> {
    let mut look = *theme;
    look.metrics = metrics;
    // The glass's own thickness: the one alpha the whole shell's frost is
    // painted at, read from `muelle_ui::theme` so this menu and the dock's
    // cannot drift apart.
    let frost = muelle_ui::FROST_ALPHA;
    if theme.appearance.is_dark() {
        look.palette.surface_translucent = Color::from_rgba8(32, 34, 38, frost);
        look.palette.border = Color::from_rgba8(255, 255, 255, 22);
        look.palette.accent = Color::from_rgba8(255, 255, 255, 20);
    } else {
        look.palette.surface_translucent = Color::from_rgba8(246, 246, 248, frost);
        look.palette.border = Color::from_rgba8(0, 0, 0, 18);
        look.palette.accent = Color::from_rgba8(0x2F, 0x6F, 0xE0, 26);
    }
    look.palette.accent_text = theme.palette.text_primary;

    let panel = Rect::new(at.0, at.1, layout.width, layout.height);
    // No drop shadow: inside this window the shadow has to be painted *over*
    // the listing, and a blurred slab that big cannot be softened to its own
    // border — it ended in a hard rectangle around the corner. The panel's
    // hairline and the blur under it carry the edge instead.
    if let Some(shot) = glass {
        canvas.image(
            &shot.bgra,
            shot.width,
            shot.height,
            panel,
            muelle_canvas::Quality::Cubic,
        )?;
    }
    paint_menu(canvas, &look, menu, layout, hovered, at)
}

/// The dialog the window is waiting on: everything dimmed, one panel in the
/// middle, the button row under it.
fn paint_ask(canvas: &D2d, scene: &Scene, ask: AskScene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    canvas.fill_rect(
        Rect::new(0.0, 0.0, layout.width, layout.height),
        &Paint::solid(Color::from_rgba8(0, 0, 0, 71)),
    )?;
    let panel = layout.ask_panel();
    canvas.fill_rounded(
        panel,
        Radius::circular(12.0),
        &Paint::solid(palette.surface),
    )?;
    canvas.stroke_rounded(
        panel,
        Radius::circular(12.0),
        &Paint::solid(palette.separator),
        1.0,
    )?;
    text(
        canvas,
        ask.title,
        Rect::new(panel.x + 20.0, panel.y + 16.0, panel.width - 40.0, 20.0),
        13.0,
        Weight::Medium,
        palette.text_primary,
        Align::Left,
    )?;
    text(
        canvas,
        ask.body,
        Rect::new(panel.x + 20.0, panel.y + 44.0, panel.width - 40.0, 20.0),
        12.5,
        Weight::Regular,
        palette.text_secondary,
        Align::Left,
    )?;

    let count = ask.buttons.len();
    for (slot, button) in ask.buttons.iter().enumerate() {
        let rect = layout.ask_button(slot, count);
        let hovered = ask.hover == Some(slot);
        let (fill, ink) = match button.tone {
            AskTone::Plain => {
                let fill = if scene.theme.appearance.is_dark() {
                    Color::from_rgba8(255, 255, 255, if hovered { 31 } else { 15 })
                } else {
                    Color::from_rgba8(0, 0, 0, if hovered { 16 } else { 8 })
                };
                (fill, palette.text_secondary)
            }
            AskTone::Accent => {
                let fill = if hovered {
                    palette.accent.with_alpha(0.88)
                } else {
                    palette.accent
                };
                (fill, palette.accent_text)
            }
            AskTone::Danger => (
                Color::from_rgba8(214, 69, 69, if hovered { 255 } else { 217 }),
                Color::WHITE,
            ),
        };
        canvas.fill_rounded(rect, Radius::circular(8.0), &Paint::solid(fill))?;
        text(
            canvas,
            button.label,
            rect,
            12.5,
            Weight::Regular,
            ink,
            Align::Center,
        )?;
    }
    Ok(())
}

/* ---------------------------------------------------- Smart Organize preview */

pub const ORGANIZE_ROW_H: f32 = 62.0;
const ORGANIZE_HEADER_H: f32 = 58.0;
const ORGANIZE_FOOTER_H: f32 = 70.0;

pub struct OrganizeRowScene {
    pub old_name: String,
    pub new_name: String,
    pub reason: String,
    pub source_label: String,
    pub checked: bool,
}

pub struct OrganizePreviewScene {
    pub rows: Vec<OrganizeRowScene>,
    pub scroll: usize,
    pub hover: Hover,
}

/// Centred modal card geometry — shared verbatim by paint and hit testing.
pub fn organize_panel_rect(width: f32, height: f32) -> Rect {
    let w = (width * 0.78).clamp(500.0, 920.0).min((width - 28.0).max(200.0));
    let h = (height * 0.80)
        .clamp(340.0, 680.0)
        .min((height - 28.0).max(220.0));
    Rect::new((width - w) / 2.0, (height - h) / 2.0, w, h)
}

pub fn organize_list_rect(width: f32, height: f32) -> Rect {
    let p = organize_panel_rect(width, height);
    Rect::new(
        p.x + 14.0,
        p.y + ORGANIZE_HEADER_H,
        (p.width - 28.0).max(10.0),
        (p.height - ORGANIZE_HEADER_H - ORGANIZE_FOOTER_H).max(ORGANIZE_ROW_H),
    )
}

pub fn organize_visible_rows(height: f32) -> usize {
    let h = organize_list_rect(800.0, height).height;
    ((h / ORGANIZE_ROW_H).floor() as usize).max(1)
}

pub fn organize_row_rect(width: f32, height: f32, slot: usize) -> Rect {
    let list = organize_list_rect(width, height);
    Rect::new(
        list.x,
        list.y + slot as f32 * ORGANIZE_ROW_H,
        list.width,
        ORGANIZE_ROW_H - 4.0,
    )
}

pub fn organize_cancel_rect(width: f32, height: f32) -> Rect {
    let p = organize_panel_rect(width, height);
    Rect::new(p.x + p.width - 340.0, p.bottom() - 52.0, 118.0, 34.0)
}

pub fn organize_apply_rect(width: f32, height: f32) -> Rect {
    let p = organize_panel_rect(width, height);
    Rect::new(p.x + p.width - 210.0, p.bottom() - 52.0, 188.0, 34.0)
}

/// Maps a pointer position to a row (global index into `rows`), a button, or
/// nothing. Used by `App::hover_at` so paint and clicks never disagree.
pub fn organize_hit(
    width: f32,
    height: f32,
    item_count: usize,
    scroll: usize,
    point: (f32, f32),
) -> Option<Hover> {
    if organize_cancel_rect(width, height).contains(point) {
        return Some(Hover::OrganizeCancel);
    }
    if organize_apply_rect(width, height).contains(point) {
        return Some(Hover::OrganizeApply);
    }
    let list = organize_list_rect(width, height);
    if list.contains(point) {
        let rel_y = point.1 - list.y;
        let slot = (rel_y / ORGANIZE_ROW_H).floor() as usize;
        if slot < organize_visible_rows(height) {
            let idx = scroll + slot;
            if idx < item_count {
                return Some(Hover::OrganizeRow(idx));
            }
        }
    }
    Some(Hover::None)
}

fn paint_organize_preview(
    canvas: &D2d,
    scene: &Scene,
    preview: &OrganizePreviewScene,
) -> Result<()> {
    let palette = scene.theme.palette;
    let dark = scene.theme.appearance.is_dark();
    let (w, h) = (scene.layout.width, scene.layout.height);
    canvas.fill_rect(
        Rect::new(0.0, 0.0, w, h),
        &Paint::solid(Color::from_rgba8(0, 0, 0, 96)),
    )?;
    let panel = organize_panel_rect(w, h);
    canvas.fill_rounded(panel, Radius::circular(13.0), &Paint::solid(palette.surface))?;
    canvas.stroke_rounded(
        panel,
        Radius::circular(13.0),
        &Paint::solid(palette.separator),
        1.0,
    )?;

    let checked_count = preview.rows.iter().filter(|r| r.checked).count();
    text(
        canvas,
        &format!("智能整理与重命名预览（共 {} 项）", preview.rows.len()),
        Rect::new(panel.x + 20.0, panel.y + 14.0, panel.width - 40.0, 22.0),
        14.5,
        Weight::Semibold,
        palette.text_primary,
        Align::Left,
    )?;
    text(
        canvas,
        &format!(
            "已勾选 {checked_count} 项 · 点击行可切换勾选，支持 Ctrl+Z 全部撤回"
        ),
        Rect::new(panel.x + 20.0, panel.y + 36.0, panel.width - 40.0, 18.0),
        11.5,
        Weight::Regular,
        palette.text_secondary,
        Align::Left,
    )?;

    let list = organize_list_rect(w, h);
    canvas.push_clip(list);
    let visible = organize_visible_rows(h);
    for slot in 0..visible {
        let idx = preview.scroll + slot;
        let Some(row) = preview.rows.get(idx) else {
            break;
        };
        let rect = organize_row_rect(w, h, slot);
        let hovered = preview.hover == Hover::OrganizeRow(idx);
        let bg = if hovered {
            palette.hover
        } else if row.checked {
            if dark {
                Color::from_rgba8(255, 255, 255, 10)
            } else {
                Color::from_rgba8(0, 0, 0, 6)
            }
        } else {
            palette.surface
        };
        canvas.fill_rounded(rect, Radius::circular(8.0), &Paint::solid(bg))?;

        // Checkbox square + check glyph.
        let box_rect = Rect::new(rect.x + 10.0, rect.y + 17.0, 20.0, 20.0);
        if row.checked {
            canvas.fill_rounded(box_rect, Radius::circular(5.0), &Paint::solid(palette.accent))?;
            text(
                canvas,
                "✓",
                box_rect,
                12.5,
                Weight::Semibold,
                palette.accent_text,
                Align::Center,
            )?;
        } else {
            canvas.stroke_rounded(
                box_rect,
                Radius::circular(5.0),
                &Paint::solid(palette.text_secondary),
                1.2,
            )?;
        }

        let ink = if row.checked {
            palette.text_primary
        } else {
            palette.text_disabled
        };
        let sub_ink = if row.checked {
            palette.text_secondary
        } else {
            palette.text_disabled
        };

        // Line 1: old name -> new name.
        let names_w = (rect.width - 48.0 - 190.0).max(120.0);
        text(
            canvas,
            &format!("{}  →  {}", row.old_name, row.new_name),
            Rect::new(rect.x + 40.0, rect.y + 7.0, names_w, 22.0),
            12.5,
            Weight::Medium,
            ink,
            Align::Left,
        )?;

        // Source tag pill on top right of row.
        let tag_x = rect.x + rect.width - 98.0;
        let (tag_bg, tag_fg) = match row.source_label.as_str() {
            "电子发票" => (
                Color::from_rgba8(16, 163, 127, 42),
                if dark {
                    Color::from_rgba8(80, 220, 170, 255)
                } else {
                    Color::from_rgba8(10, 125, 95, 255)
                },
            ),
            "AI 语义" => (
                Color::from_rgba8(139, 92, 246, 44),
                if dark {
                    Color::from_rgba8(185, 150, 255, 255)
                } else {
                    Color::from_rgba8(105, 60, 200, 255)
                },
            ),
            _ => (
                palette.accent.with_alpha(0.16),
                palette.accent,
            ),
        };
        let tag_rect = Rect::new(tag_x, rect.y + 8.0, 86.0, 21.0);
        canvas.fill_rounded(tag_rect, Radius::circular(10.0), &Paint::solid(tag_bg))?;
        text(
            canvas,
            &row.source_label,
            tag_rect,
            10.5,
            Weight::Medium,
            tag_fg,
            Align::Center,
        )?;

        // Line 2: short reason.
        text(
            canvas,
            &row.reason,
            Rect::new(rect.x + 40.0, rect.y + 31.0, names_w + 80.0, 18.0),
            11.0,
            Weight::Regular,
            sub_ink,
            Align::Left,
        )?;
    }
    canvas.pop_clip();

    // Scroll hint at the bottom-left when list overflows.
    text(
        canvas,
        &format!("共选中 {} 项 · 滚轮上下浏览", checked_count),
        Rect::new(panel.x + 20.0, panel.bottom() - 48.0, panel.width - 380.0, 26.0),
        11.5,
        Weight::Regular,
        palette.text_secondary,
        Align::Left,
    )?;

    // Cancel button.
    let cancel = organize_cancel_rect(w, h);
    let cancel_hover = preview.hover == Hover::OrganizeCancel;
    let cancel_fill = if dark {
        Color::from_rgba8(255, 255, 255, if cancel_hover { 32 } else { 16 })
    } else {
        Color::from_rgba8(0, 0, 0, if cancel_hover { 18 } else { 9 })
    };
    canvas.fill_rounded(cancel, Radius::circular(8.0), &Paint::solid(cancel_fill))?;
    text(
        canvas,
        "取消",
        cancel,
        12.5,
        Weight::Medium,
        palette.text_secondary,
        Align::Center,
    )?;

    // Apply accent button (disabled look when nothing is checked).
    let apply = organize_apply_rect(w, h);
    let enabled = checked_count > 0;
    let apply_hover = preview.hover == Hover::OrganizeApply && enabled;
    let apply_fill = if !enabled {
        palette.accent.with_alpha(0.35)
    } else if apply_hover {
        palette.accent.with_alpha(0.88)
    } else {
        palette.accent
    };
    canvas.fill_rounded(apply, Radius::circular(8.0), &Paint::solid(apply_fill))?;
    text(
        canvas,
        &format!("应用已选 ({} 项)", checked_count),
        apply,
        12.5,
        Weight::Medium,
        palette.accent_text,
        Align::Center,
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Title bar (attached browser-style tab strip with concave shoulders)
// ---------------------------------------------------------------------------

/// Traces left-to-right along `y = bottom` from `x = 0` to `x = width`, rising
/// up and over `tab` via concave outer feet (`r_foot`) and convex top corners
/// (`r_top`). Shared identically by the recessed trough fill, the unified
/// active-tab + toolbar fill, and the continuous 1 px ridge stroke.
fn trace_tab_ridge(
    path: &mut muelle_canvas::Builder,
    width: f32,
    bottom: f32,
    tab: Option<Rect>,
    r_top: f32,
    r_foot: f32,
) {
    const KAPPA: f32 = 0.552_284_8;
    let Some(rect) = tab else {
        path.line_to(width, bottom);
        return;
    };
    let x0 = rect.x;
    let x1 = rect.right();
    let top = rect.y;
    let h = (bottom - top).max(0.0);
    let r = r_top.min((x1 - x0) / 2.0).min(h / 2.0).max(0.0);
    let f = r_foot.min(x0.max(0.0)).min((h - r).max(0.0)).max(0.0);
    let kr = r * KAPPA;
    let kf = f * KAPPA;

    path.line_to((x0 - f).max(0.0), bottom);
    if f > 0.0 {
        // Bottom-left concave shoulder sweeping up into the tab's left wall.
        path.bezier_to(
            (x0 - f + kf, bottom),
            (x0, bottom - f + kf),
            (x0, bottom - f),
        );
    }
    path.line_to(x0, top + r);
    if r > 0.0 {
        path.bezier_to((x0, top + r - kr), (x0 + r - kr, top), (x0 + r, top));
    }
    path.line_to(x1 - r, top);
    if r > 0.0 {
        path.bezier_to((x1 - r + kr, top), (x1, top + r - kr), (x1, top + r));
    }
    path.line_to(x1, bottom - f);
    if f > 0.0 {
        // Bottom-right concave shoulder sweeping out onto the toolbar divider.
        path.bezier_to(
            (x1, bottom - f + kf),
            (x1 + f - kf, bottom),
            (x1 + f, bottom),
        );
    }
    path.line_to(width, bottom);
}

/// Paints the recessed tab-strip background (above the ridge) and the unified
/// active-tab + toolbar + chrome background (below the ridge) with zero overlap.
fn paint_chrome_split(
    canvas: &D2d,
    layout: Layout,
    active_tab: Option<Rect>,
    strip_wash: Color,
    body_wash: Color,
) -> Result<()> {
    let mut top_region = canvas.path()?;
    top_region.move_to(0.0, TITLE);
    trace_tab_ridge(
        &mut top_region,
        layout.width,
        TITLE,
        active_tab,
        Layout::TAB_TOP_R,
        Layout::TAB_FOOT_R,
    );
    top_region.line_to(layout.width, 0.0).line_to(0.0, 0.0).close();
    canvas.fill_path(&top_region.build()?, &Paint::solid(strip_wash))?;

    let mut body_region = canvas.path()?;
    body_region.move_to(0.0, TITLE);
    trace_tab_ridge(
        &mut body_region,
        layout.width,
        TITLE,
        active_tab,
        Layout::TAB_TOP_R,
        Layout::TAB_FOOT_R,
    );
    body_region
        .line_to(layout.width, layout.height)
        .line_to(0.0, layout.height)
        .close();
    canvas.fill_path(&body_region.build()?, &Paint::solid(body_wash))
}

fn paint_title_bar(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    let dark = scene.theme.appearance.is_dark();
    let white = |alpha: u8| {
        if dark {
            Color::from_rgba8(255, 255, 255, alpha)
        } else {
            Color::from_rgba8(0, 0, 0, alpha)
        }
    };
    let ridge_line = if dark {
        Color::from_rgba8(255, 255, 255, 34)
    } else {
        Color::from_rgba8(0, 0, 0, 28)
    };
    let divider_line = if dark {
        Color::from_rgba8(255, 255, 255, 26)
    } else {
        Color::from_rgba8(0, 0, 0, 24)
    };

    // 1. Inactive tab hover pills and inter-tab hairline dividers (painted
    //    behind the ridge stroke so they never bleed over the active tab edge).
    for index in 0..scene.tabs.len() {
        if scene.dragging == Some(index) || index == scene.active {
            continue;
        }
        let rect = layout.tab(index);
        let hovered = matches!(scene.hover, Hover::Tab(i) | Hover::TabClose(i) if i == index);
        if hovered {
            // Give a touch of extra clearance next to the active tab's outer
            // concave foot so the hover pill never crowds the shoulder curve.
            let active_visible = scene.dragging != Some(scene.active);
            let pad_l = if active_visible && index == scene.active + 1 {
                7.0
            } else {
                4.0
            };
            let pad_r = if active_visible && index + 1 == scene.active {
                7.0
            } else {
                4.0
            };
            let pill = Rect::new(
                rect.x + pad_l,
                rect.y + 4.0,
                (rect.width - pad_l - pad_r).max(0.0),
                (rect.height - 8.0).max(0.0),
            );
            canvas.fill_rounded(pill, Radius::circular(7.0), &Paint::solid(palette.hover))?;
        }
        // Quiet vertical divider between two consecutive unhovered inactive tabs.
        let next = index + 1;
        if next < scene.tabs.len()
            && next != scene.active
            && scene.dragging != Some(next)
            && !hovered
            && !matches!(scene.hover, Hover::Tab(i) | Hover::TabClose(i) if i == next)
        {
            let sep_h = 14.0;
            canvas.fill_rect(
                Rect::new(
                    rect.right() - 0.5,
                    rect.y + (rect.height - sep_h) / 2.0,
                    1.0,
                    sep_h,
                ),
                &Paint::solid(divider_line),
            )?;
        }
    }

    // 2. Continuous 1 px ridge stroke across the strip and around the active
    //    tab's top corners and concave feet — zero bottom seam under the tab.
    let active_tab = (scene.dragging != Some(scene.active) && scene.active < scene.tabs.len())
        .then(|| {
            let r = layout.tab(scene.active);
            Rect::new(r.x + 0.5, r.y + 0.5, (r.width - 1.0).max(0.0), r.height - 1.0)
        });
    let mut ridge = canvas.path()?;
    let y_line = TITLE - 0.5;
    ridge.move_to(0.0, y_line);
    trace_tab_ridge(
        &mut ridge,
        layout.width,
        y_line,
        active_tab,
        Layout::TAB_TOP_R - 0.5,
        Layout::TAB_FOOT_R,
    );
    ridge.open_end();
    canvas.stroke_path(&ridge.build()?, &Paint::solid(ridge_line), 1.0)?;

    // 3. Tab icons, titles and close buttons. Inactive tabs hide their close
    //    cross until hovered, matching the clean attached-tab strip form.
    for (index, label) in scene.tabs.iter().enumerate() {
        if scene.dragging == Some(index) {
            continue;
        }
        let active = index == scene.active;
        let hovered = matches!(scene.hover, Hover::Tab(i) | Hover::TabClose(i) if i == index);
        let icon_color = if active {
            palette.accent
        } else {
            palette.text_secondary
        };
        draw_ico(canvas, Ico::Folder.glyph(), layout.tab_icon(index), icon_color)?;
        text(
            canvas,
            label,
            layout.tab_title(index),
            12.5,
            if active {
                Weight::Medium
            } else {
                Weight::Regular
            },
            if active {
                palette.text_primary
            } else {
                palette.text_secondary
            },
            Align::Left,
        )?;
        if active || hovered {
            let close = layout.tab_close(index);
            if scene.hover == Hover::TabClose(index) {
                canvas.fill_rounded(close, Radius::circular(5.0), &Paint::solid(palette.hover))?;
            }
            draw_ico(
                canvas,
                Ico::Close.glyph(),
                Rect::new(close.x + 3.0, close.y + 3.0, 14.0, 14.0),
                if scene.hover == Hover::TabClose(index) {
                    palette.text_primary
                } else {
                    palette.text_disabled
                },
            )?;
        }
    }

    let plus = layout.plus();
    if scene.hover == Hover::Plus {
        canvas.fill_rounded(plus, Radius::circular(6.0), &Paint::solid(palette.hover))?;
    }
    draw_ico(
        canvas,
        Ico::Plus.glyph(),
        Rect::new(plus.x + 5.0, plus.y + 5.0, 16.0, 16.0),
        if scene.hover == Hover::Plus {
            palette.text_primary
        } else {
            palette.text_secondary
        },
    )?;

    // The window dots: red closes, green maximises, blue minimises. Glyphs
    // appear on all three while the pointer is over any of them, the way
    // macOS reveals them as a group.
    let group_hovered = matches!(
        scene.hover,
        Hover::Caption(0) | Hover::Caption(1) | Hover::Caption(2)
    );
    for (index, (fill, glyph)) in [
        (Color::from_rgba8(0xFF, 0x5F, 0x57, 255), Ico::Close),
        (Color::from_rgba8(0x28, 0xC8, 0x40, 255), Ico::Plus),
        (Color::from_rgba8(0x0A, 0x84, 0xFF, 255), Ico::Minus),
    ]
    .into_iter()
    .enumerate()
    {
        let (cx, cy) = layout.caption_center(index);
        canvas.fill_rounded(
            Rect::new(cx - 5.5, cy - 5.5, 11.0, 11.0),
            Radius::circular(5.5),
            &Paint::solid(fill),
        )?;
        if group_hovered {
            let ink = Color::from_rgba8(0, 0, 0, 150);
            draw_ico(
                canvas,
                glyph.glyph(),
                Rect::new(cx - 4.0, cy - 4.0, 8.0, 8.0),
                ink,
            )?;
        } else if scene.hover == Hover::Caption(index) {
            canvas.stroke_rounded(
                Rect::new(cx - 6.5, cy - 6.5, 13.0, 13.0),
                Radius::circular(6.5),
                &Paint::solid(white(60)),
                1.0,
            )?;
        }
    }
    Ok(())
}

fn tool_icon(
    canvas: &D2d,
    scene: &Scene,
    icon: Ico,
    rect: Rect,
    hovered: bool,
    active: bool,
) -> Result<()> {
    let palette = scene.theme.palette;
    if hovered {
        canvas.fill_rounded(rect, Radius::circular(7.0), &Paint::solid(palette.hover))?;
    }
    let tint = if active || hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    draw_ico(
        canvas,
        icon.glyph(),
        Rect::new(rect.x + 5.0, rect.y + 5.0, 18.0, 18.0),
        tint,
    )
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

fn paint_sidebar(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    for (index, row) in scene.sidebar.iter().enumerate() {
        let rect = scene.layout.sidebar_row(row.y, row.h);
        let hovered = scene.hover == Hover::Sidebar(index);
        match row.kind {
            RowKind::Place => {
                let wash = if row.selected {
                    Some(palette.pressed)
                } else if hovered {
                    Some(palette.hover)
                } else {
                    None
                };
                if let Some(wash) = wash {
                    canvas.fill_rounded(rect, Radius::circular(8.0), &Paint::solid(wash))?;
                }
                if let Some(icon) = &row.icon {
                    draw_ico(
                        canvas,
                        icon.glyph(),
                        Rect::new(
                            rect.x + 10.0,
                            rect.y + (rect.height - 16.0) / 2.0,
                            16.0,
                            16.0,
                        ),
                        if row.selected {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        },
                    )?;
                }
                text(
                    canvas,
                    &row.label,
                    Rect::new(rect.x + 37.0, rect.y, rect.width - 49.0, rect.height),
                    13.0,
                    if row.selected {
                        Weight::Medium
                    } else {
                        Weight::Regular
                    },
                    if row.selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    },
                    Align::Left,
                )?;
                if !row.badge.is_empty() {
                    text(
                        canvas,
                        &row.badge,
                        Rect::new(rect.x + rect.width - 72.0, rect.y, 60.0, rect.height),
                        12.0,
                        Weight::Regular,
                        palette.text_disabled,
                        Align::Right,
                    )?;
                }
            }
            RowKind::Group => {
                text(
                    canvas,
                    &row.label,
                    Rect::new(rect.x + 10.0, rect.y, rect.width - 10.0, rect.height),
                    10.5,
                    Weight::Medium,
                    palette.text_faint,
                    Align::Left,
                )?;
            }
            RowKind::Disk => {
                let wash = if row.selected {
                    Some(palette.pressed)
                } else if hovered {
                    Some(palette.hover)
                } else {
                    None
                };
                if let Some(wash) = wash {
                    canvas.fill_rounded(rect, Radius::circular(8.0), &Paint::solid(wash))?;
                }
                let line = Rect::new(rect.x + 10.0, rect.y + 4.0, rect.width - 20.0, 16.0);
                text(
                    canvas,
                    &row.label,
                    line,
                    12.0,
                    Weight::Regular,
                    if row.selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    },
                    Align::Left,
                )?;
                text(
                    canvas,
                    &row.used,
                    line,
                    11.0,
                    Weight::Regular,
                    palette.text_disabled,
                    Align::Right,
                )?;
                let track = Rect::new(rect.x + 10.0, rect.y + 30.0, rect.width - 20.0, 2.0);
                canvas.fill_rounded(
                    track,
                    Radius::circular(2.0),
                    &Paint::solid(palette.surface_raised),
                )?;
                if row.ratio > 0.0 {
                    canvas.fill_rounded(
                        Rect::new(
                            track.x,
                            track.y,
                            track.width * row.ratio.clamp(0.0, 1.0),
                            2.0,
                        ),
                        Radius::circular(2.0),
                        &Paint::solid(palette.accent),
                    )?;
                }
            }
            RowKind::Divider => {
                canvas.fill_rect(
                    Rect::new(rect.x, rect.y, rect.width, 1.0),
                    &Paint::solid(palette.separator),
                )?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Toolbar
// ---------------------------------------------------------------------------

fn paint_toolbar(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;

    for (index, icon) in [Ico::Back, Ico::Forward].into_iter().enumerate() {
        tool_icon(
            canvas,
            scene,
            icon,
            layout.nav_button(index),
            scene.hover == Hover::Nav(index),
            false,
        )?;
    }

    let active = scene
        .tabs
        .get(scene.active)
        .map(String::as_str)
        .unwrap_or("");
    text(
        canvas,
        active,
        layout.title_text(),
        14.0,
        Weight::Semibold,
        palette.text_primary,
        Align::Left,
    )?;

    // Search: a quiet field at the right end of the toolbar.
    let search = layout.search();
    let field = if scene.theme.appearance.is_dark() {
        Color::from_rgba8(30, 34, 42, 210)
    } else {
        Color::from_rgba8(242, 244, 248, 235)
    };
    canvas.fill_rounded(search, Radius::circular(7.0), &Paint::solid(field))?;
    if scene.hover == Hover::Search {
        canvas.stroke_rounded(
            search,
            Radius::circular(7.0),
            &Paint::solid(palette.border),
            1.0,
        )?;
    }
    draw_ico(
        canvas,
        Ico::Search.glyph(),
        Rect::new(search.x + 9.0, search.y + 6.0, 16.0, 16.0),
        palette.text_disabled,
    )?;
    let blank = scene.query.is_empty();
    text(
        canvas,
        if blank { "搜索" } else { scene.query },
        Rect::new(
            search.x + 30.0,
            search.y,
            search.width - 38.0,
            search.height,
        ),
        12.0,
        Weight::Regular,
        if blank {
            palette.text_faint
        } else {
            palette.text_primary
        },
        Align::Left,
    )?;
    if scene.searching {
        let run = text_width(canvas, scene.query, 12.0);
        canvas.fill_rect(
            Rect::new(search.x + 30.0 + run + 1.0, search.y + 8.0, 1.0, 13.0),
            &Paint::solid(palette.text_primary),
        )?;
    }

    tool_icon(
        canvas,
        scene,
        Ico::Sort,
        layout.sort_button(),
        scene.hover == Hover::Sort,
        false,
    )?;
    tool_icon(
        canvas,
        scene,
        Ico::More,
        layout.more_button(),
        scene.hover == Hover::More,
        false,
    )?;
    tool_icon(
        canvas,
        scene,
        Ico::Inspector,
        layout.inspector_button(),
        scene.hover == Hover::Inspector,
        layout.inspector,
    )?;

    // View switch: a 64 wide trough with two 32 wide halves.
    let toggle = layout.view_toggle();
    canvas.fill_rounded(
        toggle,
        Radius::circular(7.0),
        &Paint::solid(palette.surface_raised),
    )?;
    for (index, icon, view) in [
        (0usize, Ico::List, View::List),
        (1, Ico::Grid, View::Grid),
        (2, Ico::Column, View::Column),
    ] {
        let cell = Rect::new(
            toggle.x + 2.0 + index as f32 * 30.0,
            toggle.y + 2.0,
            30.0,
            24.0,
        );
        if layout.view == view {
            canvas.fill_rounded(cell, Radius::circular(5.0), &Paint::solid(palette.surface))?;
            canvas.stroke_rounded(
                cell,
                Radius::circular(5.0),
                &Paint::solid(palette.separator),
                1.0,
            )?;
        }
        let hovered = match index {
            0 => scene.hover == Hover::ViewList,
            1 => scene.hover == Hover::ViewGrid,
            _ => scene.hover == Hover::ViewColumn,
        };
        // Centred in the 30 × 24 segment: the glyph box is 16 square, so the
        // offsets are (30 − 16) / 2 and (24 − 16) / 2. Anything else leaves the
        // icon sitting low and to the right of the pill it belongs to.
        draw_ico(
            canvas,
            icon.glyph(),
            Rect::new(cell.x + 7.0, cell.y + 4.0, 16.0, 16.0),
            if layout.view == view || hovered {
                palette.text_primary
            } else {
                palette.text_disabled
            },
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Column header
// ---------------------------------------------------------------------------

fn paint_header(canvas: &D2d, scene: &Scene) -> Result<()> {
    if scene.layout.view != View::List {
        return Ok(());
    }
    let palette = scene.theme.palette;
    let layout = scene.layout;

    let cells: [(&str, Rect, Align, f32, usize); 4] = [
        ("名称", layout.header_cell(0), Align::Left, 8.0, 0),
        (
            if scene.bin { "删除日期" } else { "修改日期" },
            layout.header_cell(1),
            Align::Left,
            0.0,
            1,
        ),
        ("大小", layout.header_cell(2), Align::Right, 0.0, 2),
        (
            if scene.bin { "原位置" } else { "种类" },
            layout.header_kind(),
            Align::Left,
            0.0,
            3,
        ),
    ];
    for (label, cell, align, inset, key) in cells {
        let sortable = key < 3;
        if sortable && scene.hover == Hover::Header(key) {
            canvas.fill_rounded(cell, Radius::circular(5.0), &Paint::solid(palette.hover))?;
        }
        let active = matches!(
            (key, scene.sort),
            (0, SortKey::Name) | (1, SortKey::Date) | (2, SortKey::Size)
        );
        text(
            canvas,
            label,
            Rect::new(cell.x + inset, cell.y, cell.width - inset, 22.0),
            11.0,
            Weight::Medium,
            if active {
                palette.text_secondary
            } else {
                palette.text_disabled
            },
            align,
        )?;
        if active && key < 3 {
            let arrow = if scene.ascending {
                Ico::ArrowUp
            } else {
                Ico::ArrowDown
            };
            let offset = if key == 0 { 34.0 } else { 82.0 };
            draw_ico(
                canvas,
                arrow.glyph(),
                Rect::new(cell.x + offset, cell.y + 7.0, 8.0, 8.0),
                palette.text_secondary,
            )?;
        }
    }

    // The hairline that closes the header and starts the list.
    canvas.fill_rect(
        Rect::new(
            CONTENT_X,
            layout.header_hairline_y(),
            scene.layout.content_w(),
            1.0,
        ),
        &Paint::solid(palette.separator),
    )?;
    Ok(())
}

/// Quiet filter capsules at the top of the "暂存与大文件" view.
fn paint_inbox_capsules(canvas: &D2d, scene: &Scene) -> Result<()> {
    if !scene.layout.inbox {
        return Ok(());
    }
    let palette = scene.theme.palette;
    let layout = scene.layout;
    for (index, label) in crate::model::InboxFilter::LABELS.iter().enumerate() {
        let rect = layout.inbox_pill(index);
        let selected = layout.inbox_filter.min(3) == index;
        let hovered = scene.hover == Hover::InboxFilter(index);
        let (fill, ink) = if selected {
            (palette.accent, palette.accent_text)
        } else if hovered {
            (palette.hover, palette.text_primary)
        } else {
            (palette.surface_raised, palette.text_secondary)
        };
        canvas.fill_rounded(rect, Radius::circular(12.0), &Paint::solid(fill))?;
        if !selected {
            canvas.stroke_rounded(rect, Radius::circular(12.0), &Paint::solid(palette.border), 1.0)?;
        }
        text(
            canvas,
            label,
            rect,
            12.0,
            Weight::Medium,
            ink,
            Align::Center,
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Rows and cells
// ---------------------------------------------------------------------------

/// The column view's parent levels: one column per folder the user came
/// through, the live folder on the right.
///
/// Only the levels behind the live one are drawn here. The live column is the
/// ordinary listing painted by [`paint_rows`], so selection, renaming, search
/// and drag keep their single implementation.
fn paint_columns(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    let visible = layout.columns.max(1);
    let parents = visible.saturating_sub(1);
    if parents == 0 {
        return Ok(());
    }
    let bottom = layout.height;
    // `scene.columns` already holds exactly the levels that fit, oldest first,
    // so index 0 is the leftmost painted column — there is no offset between the
    // index painted here and the one a click resolves to.
    for (index, column) in scene.columns.iter().enumerate() {
        if index >= parents {
            break;
        }
        let column_index = index;
        let rect = layout.column_rect(column_index, visible);
        if rect.right() > layout.width {
            continue;
        }
        canvas.push_clip(Rect::new(rect.x, BODY, rect.width, (bottom - BODY).max(0.0)));
        canvas.fill_rect(
            Rect::new(rect.right() - 1.0, BODY, 1.0, (bottom - BODY).max(0.0)),
            &Paint::solid(palette.separator),
        )?;
        for (row, entry) in column.entries.iter().enumerate() {
            let slab = layout.column_row_rect(column_index, visible, row, 0.0);
            if slab.y >= bottom {
                break;
            }
            if column.focus == Some(row) {
                canvas.fill_rounded(
                    slab,
                    Radius::circular(7.0),
                    &Paint::solid(palette.pressed),
                )?;
            } else if scene.hover == Hover::ColumnRow(column_index, row) {
                canvas.fill_rounded(slab, Radius::circular(7.0), &Paint::solid(palette.hover))?;
            }
            let cut = is_cut(scene, entry);
            let opacity = if cut { CUT_OPACITY } else { 1.0 };
            let icon_rect = Rect::new(slab.x + ICON_X, slab.y + (ROW - 16.0) / 2.0, 16.0, 16.0);
            draw_entry_icon(
                canvas,
                entry,
                icon_rect,
                16.0,
                palette.surface,
                opacity,
                scene.thumbs,
            )?;
            text(
                canvas,
                entry.display_name(),
                Rect::new(
                    slab.x + 30.0,
                    slab.y - LABEL_LIFT,
                    (slab.width - 34.0).max(0.0),
                    ROW,
                ),
                12.5,
                Weight::Medium,
                if cut {
                    palette.text_primary.with_alpha(CUT_OPACITY)
                } else if entry.hidden {
                    palette.text_secondary
                } else {
                    palette.text_primary
                },
                Align::Left,
            )?;
        }
        canvas.pop_clip();
    }
    Ok(())
}

fn paint_rows(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    canvas.push_clip(layout.paint_rect());
    for (index, entry) in visible(scene) {
        let row = layout.row_rect(index, scene.offset);
        let selected = scene.selected.contains(index);
        let hovered = scene.hover == Hover::Row(index);
        // The wash is inset inside the row instead of filling it: at 34 px rows
        // a full-height slab makes a run of selected rows one continuous bar
        // with no seam, which is what "everything is crammed together" looked
        // like. Three pixels off each end leaves a 6 px gap between neighbours.
        let slab = Rect::new(
            row.x,
            row.y + SELECT_INSET,
            row.width,
            row.height - SELECT_INSET * 2.0,
        );
        if selected {
            canvas.fill_rounded(slab, Radius::circular(7.0), &Paint::solid(palette.pressed))?;
        } else if hovered {
            canvas.fill_rounded(slab, Radius::circular(7.0), &Paint::solid(palette.hover))?;
        }

        let cut = is_cut(scene, entry);
        let opacity = if cut { CUT_OPACITY } else { 1.0 };
        let icon_rect = Rect::new(row.x + ICON_X, row.y + (ROW - ICON) / 2.0, ICON, ICON);
        draw_entry_icon(
            canvas,
            entry,
            icon_rect,
            ICON,
            palette.surface,
            opacity,
            scene.thumbs,
        )?;

        // In column view the row is the whole column: there is no room for
        // date, size and kind, and Finder does not draw them there either.
        let name_right = if layout.view == View::Column {
            row.right() - 8.0
        } else {
            layout.date_x() - 12.0
        };
        match &scene.rename {
            Some(rename) if rename.index == index => {
                rename_box(
                    canvas,
                    scene,
                    Rect::new(
                        row.x + NAME_X,
                        row.y + 3.0,
                        (name_right - row.x - NAME_X).max(40.0),
                        ROW - 6.0,
                    ),
                    Rect::new(6.0, 2.0, 0.0, 22.0),
                    12.5,
                    rename,
                )?;
            }
            _ => {
                text(
                    canvas,
                    entry.display_name(),
                    Rect::new(
                        row.x + NAME_X,
                        row.y - LABEL_LIFT,
                        (name_right - row.x - NAME_X).max(0.0),
                        ROW,
                    ),
                    12.5,
                    Weight::Medium,
                    if cut {
                        palette.text_primary.with_alpha(CUT_OPACITY)
                    } else if entry.hidden {
                        palette.text_secondary
                    } else {
                        palette.text_primary
                    },
                    Align::Left,
                )?;
            }
        }
        if layout.view == View::Column {
            continue;
        }
        let meta_color = if selected {
            palette.text_secondary
        } else {
            palette.text_disabled
        };
        let meta_color = if cut {
            meta_color.with_alpha(CUT_OPACITY)
        } else {
            meta_color
        };
        text(
            canvas,
            &entry.date_text(),
            Rect::new(layout.date_x(), row.y, DATE_W, ROW),
            12.0,
            Weight::Regular,
            meta_color,
            Align::Left,
        )?;
        text(
            canvas,
            &entry.size_text(),
            Rect::new(layout.size_x(), row.y, SIZE_W, ROW),
            12.0,
            Weight::Regular,
            meta_color,
            Align::Right,
        )?;
        // In the bin the last column answers "where did this come from", which
        // is the question the row is there to answer; a file kind would be the
        // same answer for every row.
        let trailing = entry.origin.clone().unwrap_or_else(|| entry.type_text());
        text(
            canvas,
            &trailing,
            Rect::new(layout.kind_x(), row.y, TYPE_W, ROW),
            12.0,
            Weight::Regular,
            meta_color,
            Align::Left,
        )?;
    }
    canvas.pop_clip();
    Ok(())
}

fn paint_cells(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    canvas.push_clip(layout.paint_rect());
    for (index, entry) in visible(scene) {
        let cell = layout.cell_rect(index, scene.offset);
        let selected = scene.selected.contains(index);
        let plate = Rect::new(cell.x + (cell.width - 84.0) / 2.0, cell.y, 84.0, 84.0);
        if selected {
            canvas.fill_rounded(plate, Radius::circular(18.0), &Paint::solid(palette.hover))?;
        }
        let cut = is_cut(scene, entry);
        let opacity = if cut { CUT_OPACITY } else { 1.0 };
        let cell_icon_rect = Rect::new(cell.x + (cell.width - 70.0) / 2.0, cell.y + 7.0, 70.0, 70.0);
        let icon_radius = if entry.uses_shell_icon() { 0.0 } else { 18.0 };
        draw_visual(
            canvas,
            scene,
            &entry.path,
            cell_icon_rect,
            icon_radius,
            opacity,
            || {
                draw_entry_icon(
                    canvas,
                    entry,
                    cell_icon_rect,
                    60.0,
                    palette.surface,
                    opacity,
                    scene.thumbs,
                )
            },
        )?;
        match &scene.rename {
            Some(rename) if rename.index == index => {
                rename_box(
                    canvas,
                    scene,
                    Rect::new(cell.x + 4.0, cell.y + 92.0, cell.width - 8.0, 26.0),
                    Rect::new(5.0, 2.0, 0.0, 22.0),
                    12.5,
                    rename,
                )?;
            }
            _ => {
                text(
                    canvas,
                    entry.display_name(),
                    Rect::new(cell.x + 4.0, cell.y + 96.0, cell.width - 8.0, 18.0),
                    12.5,
                    Weight::Regular,
                    if cut {
                        palette.text_primary.with_alpha(CUT_OPACITY)
                    } else if selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    },
                    Align::Center,
                )?;
            }
        }
    }
    canvas.pop_clip();
    Ok(())
}

/// Text origin `(x, inner_width)` inside a rename box, shared by painting,
/// mouse hit-testing, and IME composition placement so all three stay aligned.
pub fn rename_text_origin(editor: Rect) -> (f32, f32) {
    (editor.x + 4.0, (editor.width - 8.0).max(1.0))
}

/// The in-place editor a row turns into while it is being renamed.
///
/// `box_inset` is the editor's offset inside `area`, which differs between the
/// list (a wide slab under the name column) and the grid (a narrow one under the
/// icon).
fn rename_box(
    canvas: &D2d,
    scene: &Scene,
    area: Rect,
    box_inset: Rect,
    size: f32,
    rename: &Rename,
) -> Result<()> {
    let palette = scene.theme.palette;
    let editor = Rect::new(
        area.x + box_inset.x,
        area.y + box_inset.y,
        area.width - box_inset.x * 2.0,
        box_inset.height,
    );
    canvas.fill_rounded(
        editor,
        Radius::circular(6.0),
        &Paint::solid(palette.surface),
    )?;
    canvas.stroke_rounded(
        editor,
        Radius::circular(6.0),
        &Paint::solid(palette.accent),
        1.0,
    )?;
    let (text_x, inner_width) = rename_text_origin(editor);
    let style = TextStyle::new(Family::get(), size);
    let measure_box = Rect::new(text_x, editor.y, 4096.0, editor.height);
    let width_of = |run: &str| -> f32 {
        if run.is_empty() {
            return 0.0;
        }
        canvas
            .measure(run, measure_box, &style)
            .map_or(0.0, |measured| measured.width)
    };
    let prefix: String = rename.text.chars().take(rename.caret).collect();
    let suffix: String = rename.text.chars().skip(rename.caret).collect();
    let caret_base = width_of(&prefix);
    let comp_width = width_of(rename.composition);
    let shift = (caret_base + comp_width + 10.0 - inner_width).max(0.0);
    let caret_x = (text_x + caret_base - shift).min(editor.right() - 2.0);

    canvas.push_clip(editor);
    // Selection highlight behind text (matches `PathEdit` visual language).
    if let Some((start, end)) = rename.selection
        && end > start
    {
        let head: String = rename.text.chars().take(start).collect();
        let run: String = rename.text.chars().skip(start).take(end - start).collect();
        let from = width_of(&head);
        let span = width_of(&run).max(1.0);
        canvas.fill_rect(
            Rect::new(
                text_x + from - shift,
                editor.y + 3.0,
                span,
                (editor.height - 6.0).max(1.0),
            ),
            &Paint::solid(Color::from_rgba8(120, 170, 255, 96)),
        )?;
    }

    if !prefix.is_empty() {
        canvas.text(
            &prefix,
            Rect::new(text_x - shift, editor.y, caret_base + 4.0, editor.height),
            &style,
            &Paint::solid(palette.text_primary),
        )?;
    }
    let mut tail_x = caret_x;
    if !rename.composition.is_empty() {
        canvas.text(
            rename.composition,
            Rect::new(caret_x, editor.y, comp_width + 16.0, editor.height),
            &style,
            &Paint::solid(palette.text_secondary),
        )?;
        // The underline is what tells "this is not the name yet".
        canvas.fill_rect(
            Rect::new(caret_x, editor.bottom() - 3.0, comp_width, 1.0),
            &Paint::solid(palette.text_secondary),
        )?;
        tail_x = (caret_x + comp_width).min(editor.right());
    }
    if !suffix.is_empty() {
        let suffix_w = width_of(&suffix);
        canvas.text(
            &suffix,
            Rect::new(tail_x, editor.y, suffix_w + 16.0, editor.height),
            &style,
            &Paint::solid(palette.text_primary),
        )?;
    }
    canvas.fill_rect(
        Rect::new(caret_x, editor.y + 5.0, 1.0, (editor.height - 10.0).max(1.0)),
        &Paint::solid(palette.text_primary),
    )?;
    canvas.pop_clip();
    Ok(())
}

/// The editor box a rename draws into, for anything outside the painter that
/// has to line up with it — the IME composition window, most importantly.
pub fn rename_editor(layout: Layout, index: usize, offset: f32) -> Option<(Rect, f32)> {
    let area = match layout.view {
        // The column listing has no detail columns: the name gets the row.
        View::Column => {
            let row = layout.row_rect(index, offset);
            Rect::new(row.x + 30.0, row.y + 4.0, (row.width - 36.0).max(40.0), 28.0)
        }
        View::List => {
            let row = layout.row_rect(index, offset);
            Rect::new(row.x + 47.0, row.y + 5.0, row.width - 403.0, 30.0)
        }
        View::Grid => {
            let cell = layout.cell_rect(index, offset);
            Rect::new(cell.x + 4.0, cell.y + 92.0, cell.width - 8.0, 26.0)
        }
    };
    let inset = if matches!(layout.view, View::List | View::Column) {
        Rect::new(6.0, 2.0, 0.0, 26.0)
    } else {
        Rect::new(5.0, 2.0, 0.0, 22.0)
    };
    let size = if matches!(layout.view, View::List | View::Column) {
        13.5
    } else {
        12.5
    };
    Some((
        Rect::new(
            area.x + inset.x,
            area.y + inset.y,
            (area.width - inset.x * 2.0).max(0.0),
            inset.height,
        ),
        size,
    ))
}

/// The rows that are on screen, with their indices.
fn visible<'a>(scene: &'a Scene<'a>) -> Vec<(usize, &'a Entry)> {
    let layout = scene.layout;
    let (stride, across) = match layout.view {
        View::List | View::Column => (ROW, 1),
        View::Grid => (CELL, CELLS),
    };
    let start = (scene.offset / stride).floor().max(0.0) as usize * across;
    let count = (layout.paint_rect().height / stride).ceil() as usize * across + across;
    scene
        .entries
        .iter()
        .enumerate()
        .skip(start)
        .take(count)
        .collect()
}

/// Draws a real thumbnail when the service has one for `path`, clipped to the
/// rounded plate and aspect-fitted; otherwise the fallback icon runs.
fn draw_visual(
    canvas: &D2d,
    scene: &Scene,
    path: &PathBuf,
    plate: Rect,
    radius: f32,
    opacity: f32,
    fallback: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Some(image) = scene.thumbs.get(path) else {
        return fallback();
    };
    let mut mask = canvas.path()?;
    mask.rounded_rect(plate, radius);
    canvas.push_mask(&mask.build()?, plate, 1.0)?;
    // Fit, not fill: a thumbnail that is cropped lies about the file.
    let (width, height) = (image.width as f32, image.height as f32);
    let scale = (plate.width / width).min(plate.height / height);
    let size = Rect::new(
        plate.x + (plate.width - width * scale) / 2.0,
        plate.y + (plate.height - height * scale) / 2.0,
        width * scale,
        height * scale,
    );
    let result = canvas.draw_bitmap_with(
        &canvas.bitmap(&image.bgra, image.width, image.height)?,
        size,
        opacity,
        Quality::Cubic,
    );
    canvas.pop_mask();
    result
}

// ---------------------------------------------------------------------------
// Inspector
// ---------------------------------------------------------------------------

/// High-legibility macOS Finder blue rubber-band marquee (distinct from the
/// white marquee on the desktop so it stays crisp over light and dark listings).
fn paint_band(canvas: &D2d, theme: &Theme, band: (f32, f32, f32, f32)) -> Result<()> {
    let (left, top, right, bottom) = band;
    let rect = Rect::new(
        left,
        top,
        (right - left).max(1.0),
        (bottom - top).max(1.0),
    );
    let (fill, stroke) = if theme.appearance.is_dark() {
        (
            Color::from_rgba8(0x0A, 0x84, 0xFF, 56),
            Color::from_rgba8(0x0A, 0x84, 0xFF, 205),
        )
    } else {
        (
            Color::from_rgba8(0x00, 0x7A, 0xFF, 40),
            Color::from_rgba8(0x00, 0x7A, 0xFF, 185),
        )
    };
    canvas.fill_rect(rect, &Paint::solid(fill))?;
    canvas.stroke_rect(rect, &Paint::solid(stroke), 1.0)
}

fn paint_inspector(canvas: &D2d, scene: &Scene) -> Result<()> {
    if !scene.layout.inspector {
        return Ok(());
    }
    let palette = scene.theme.palette;
    let layout = scene.layout;
    canvas.fill_rect(layout.inspector_hairline(), &Paint::solid(palette.border))?;
    let panel = layout.inspector_panel();
    canvas.fill_rect(panel, &Paint::solid(palette.surface))?;

    let some = scene.inspector.as_ref();
    if let Some(info) = some {
        let thumb = Rect::new(panel.x + 13.0, panel.y + 44.0, panel.width - 26.0, 154.0);
        canvas.fill_rounded(
            thumb,
            Radius::circular(10.0),
            &Paint::solid(palette.surface_raised),
        )?;
        if path_uses_shell_icon(info.path)
            && let Some(art) = scene.thumbs.get(info.path)
        {
            // Real application icons are transparent silhouettes: centre a
            // crisp 80×80 mark instead of stretching 128px over 154px.
            let bitmap = canvas.bitmap(&art.bgra, art.width, art.height)?;
            canvas.draw_bitmap_with(
                &bitmap,
                Rect::new(
                    thumb.x + (thumb.width - 80.0) / 2.0,
                    thumb.y + (thumb.height - 80.0) / 2.0,
                    80.0,
                    80.0,
                ),
                1.0,
                Quality::Cubic,
            )?;
        } else {
            draw_visual(
                canvas,
                scene,
                info.path,
                Rect::new(
                    thumb.x + 9.0,
                    thumb.y + 9.0,
                    thumb.width - 18.0,
                    thumb.height - 18.0,
                ),
                if path_uses_shell_icon(info.path) { 0.0 } else { 10.0 },
                1.0,
                || {
                    if let Some(kind) = info.kind {
                        draw_file_icon(
                            canvas,
                            kind,
                            Rect::new(
                                thumb.x + (thumb.width - 64.0) / 2.0,
                                thumb.y + 45.0,
                                64.0,
                                64.0,
                            ),
                            50.0,
                            false,
                            palette.surface,
                        )?;
                    }
                    Ok(())
                },
            )?;
        }
        text(
            canvas,
            info.name,
            Rect::new(panel.x + 18.0, panel.y + 192.0, panel.width - 36.0, 20.0),
            13.5,
            Weight::Semibold,
            palette.text_primary,
            Align::Left,
        )?;
        text(
            canvas,
            info.detail,
            Rect::new(panel.x + 18.0, panel.y + 212.0, panel.width - 36.0, 18.0),
            11.5,
            Weight::Regular,
            palette.text_disabled,
            Align::Left,
        )?;
        canvas.fill_rect(
            Rect::new(panel.x + 18.0, panel.y + 230.0, panel.width - 36.0, 1.0),
            &Paint::solid(palette.separator),
        )?;
        for (index, (label, value)) in [
            ("修改日期", info.date),
            ("类型", info.type_text),
            ("大小", info.size),
        ]
        .into_iter()
        .enumerate()
        {
            let y = panel.y + 250.0 + index as f32 * 26.0;
            text(
                canvas,
                label,
                Rect::new(panel.x + 18.0, y, 62.0, 22.0),
                11.5,
                Weight::Regular,
                palette.text_disabled,
                Align::Left,
            )?;
            text(
                canvas,
                value,
                Rect::new(panel.x + 84.0, y, panel.width - 102.0, 22.0),
                11.5,
                Weight::Regular,
                palette.text_secondary,
                Align::Right,
            )?;
        }
        // Clickable "位置" block: hover highlights and reveals a "复制路径"
        // cue; clicking copies the full path and flashes "已复制 ✓".
        let path_rect = layout.inspect_path_rect();
        let hovering_path = scene.hover == Hover::InspectPath;
        if hovering_path || info.path_copied {
            canvas.fill_rounded(
                path_rect,
                Radius::circular(6.0),
                &Paint::solid(palette.hover),
            )?;
        }
        let y = panel.y + 250.0 + 3.0 * 26.0;
        text(
            canvas,
            "位置",
            Rect::new(panel.x + 18.0, y, 62.0, 22.0),
            11.5,
            Weight::Regular,
            palette.text_disabled,
            Align::Left,
        )?;
        if info.path_copied {
            text(
                canvas,
                "已复制 ✓",
                Rect::new(panel.x + 84.0, y, panel.width - 102.0, 22.0),
                11.0,
                Weight::Medium,
                palette.accent,
                Align::Right,
            )?;
        } else if hovering_path {
            text(
                canvas,
                "点击复制路径",
                Rect::new(panel.x + 84.0, y, panel.width - 102.0, 22.0),
                11.0,
                Weight::Regular,
                palette.accent,
                Align::Right,
            )?;
        }
        text(
            canvas,
            info.place,
            Rect::new(panel.x + 18.0, y + 18.0, panel.width - 36.0, 18.0),
            10.5,
            Weight::Regular,
            if hovering_path {
                palette.text_primary
            } else {
                palette.text_secondary
            },
            Align::Left,
        )?;
    } else {
        text(
            canvas,
            "未选择",
            Rect::new(panel.x + 18.0, panel.y + 196.0, panel.width - 36.0, 20.0),
            12.5,
            Weight::Regular,
            palette.text_disabled,
            Align::Left,
        )?;
    }

    let width = (panel.width - 39.0) / 2.0;
    let y = panel.y + panel.height - 42.0;
    for (index, (label, hover)) in [
        ("打开", scene.hover == Hover::InspectOpen),
        ("打开位置", scene.hover == Hover::InspectReveal),
    ]
    .into_iter()
    .enumerate()
    {
        let x = if index == 0 {
            panel.x + 13.0
        } else {
            panel.right() - 13.0 - width
        };
        let button = Rect::new(x, y, width, 30.0);
        canvas.fill_rounded(
            button,
            Radius::circular(8.0),
            &Paint::solid(Color::from_rgba8(
                255,
                255,
                255,
                if hover { 31 } else { 20 },
            )),
        )?;
        text(
            canvas,
            label,
            button,
            12.5,
            Weight::Regular,
            if some.is_some() {
                palette.text_primary
            } else {
                palette.text_faint
            },
            Align::Center,
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Empty state, status bar, menus
// ---------------------------------------------------------------------------

fn paint_notice(canvas: &D2d, scene: &Scene) -> Result<()> {
    let Some((title, detail)) = scene.notice else {
        return Ok(());
    };
    let palette = scene.theme.palette;
    let block = scene.layout.notice();
    text(
        canvas,
        title,
        Rect::new(block.x, block.y, block.width, 20.0),
        13.0,
        Weight::Medium,
        if scene.failed {
            palette.text_primary
        } else {
            palette.text_secondary
        },
        Align::Center,
    )?;
    text(
        canvas,
        detail,
        Rect::new(block.x, block.y + 24.0, block.width, 20.0),
        12.0,
        Weight::Regular,
        if scene.failed {
            palette.text_disabled
        } else {
            palette.text_faint
        },
        Align::Center,
    )
}

/// The card and everything inside it.
///
/// Split out of [`paint`] because the path bar needs the same drawing twice:
/// once into the window, and once into a target the size of the bar, so the
/// content under the bar can be blurred before the bar paints over it.
pub fn paint_content(canvas: &D2d, scene: &Scene) -> Result<()> {
    paint_content_over(canvas, scene, true, false)
}

/// The same drawing, as the picture the path bar blurs.
///
/// Two differences from the window's own pass, both needed for the bar to be
/// glass over the listing: no card underneath — a card is opaque, and the bar
/// would then blur a white sheet wherever the listing does not reach, so the
/// desktop never showed — and the clip runs to the window's bottom edge, so the
/// rows that pass *under* the bar are in the picture as well. Those rows never
fn paint_content_over(canvas: &D2d, scene: &Scene, card: bool, under_bar: bool) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    let bottom = if under_bar {
        layout.height
    } else {
        layout.height - STATUS_H
    };
    // Content card: one rounded top-left corner, the rest running past the
    // window's right edge so only that corner is visible. It stops at the path
    // bar — the strip below belongs to the glass, and a sheet behind it would
    // leave the bar blurring a white card instead of the desktop.
    if card {
        canvas.push_clip(Rect::new(
            CONTENT_X,
            BODY,
            layout.content_w(),
            (bottom - BODY).max(0.0),
        ));
        canvas.fill_rounded(
            layout.card_rect(),
            Radius::circular(CARD_RADIUS),
            &Paint::solid(palette.surface),
        )?;
        canvas.pop_clip();
    }
    canvas.push_clip(Rect::new(
        CONTENT_X,
        BODY,
        layout.content_w(),
        (bottom - BODY).max(0.0),
    ));
    paint_inbox_capsules(canvas, scene)?;
    paint_header(canvas, scene)?;
    match layout.view {
        View::List => paint_rows(canvas, scene)?,
        View::Grid => paint_cells(canvas, scene)?,
        View::Column => {
            // Parent levels first, then the live column on the right — the live
            // one is an ordinary listing and keeps its one implementation.
            paint_columns(canvas, scene)?;
            paint_rows(canvas, scene)?;
        }
    }
    if let Some(band) = scene.band {
        paint_band(canvas, &scene.theme, band)?;
    }
    paint_inspector(canvas, scene)?;
    paint_notice(canvas, scene)?;
    canvas.pop_clip();
    Ok(())
}

fn paint_status(canvas: &D2d, scene: &Scene) -> Result<()> {
    let palette = scene.theme.palette;
    let layout = scene.layout;
    let bar = layout.status_rect();
    // Unified full-width bottom bar: background glass is already painted across
    // the entire window frame in `paint_layers`, so we only draw a crisp 1 px
    // top separator across the full width (zero left/right split!).
    canvas.fill_rect(
        Rect::new(bar.x, bar.y, bar.width, 1.0),
        &Paint::solid(palette.separator),
    )?;

    // A field, when the bar is being typed into: the crumbs are a way to walk
    // a path, and this is a way to paste one.
    if let Some(edit) = scene.path_edit.as_ref() {
        let field = layout.path_field_rect();
        canvas.fill_rounded(
            field,
            Radius::circular(5.0),
            &Paint::solid(palette.surface),
        )?;
        canvas.stroke_rounded(
            field,
            Radius::circular(5.0),
            &Paint::solid(palette.accent),
            1.0,
        )?;
        let inner = layout.path_field_inner();
        let style = TextStyle::new(Family::get(), 11.5);
        let width_of = |run: &str| -> f32 {
            if run.is_empty() {
                return 0.0;
            }
            canvas
                .measure(run, inner, &style)
                .map_or(0.0, |measured| measured.width)
        };
        let before: String = edit.text.chars().take(edit.caret).collect();
        let caret_base = width_of(&before);
        let comp_width = width_of(edit.composition);
        let caret_visual = caret_base + comp_width;
        // Keep the caret inside the field: a pasted path is longer than it.
        let shift = (caret_visual + 10.0 - inner.width).max(0.0);
        canvas.push_clip(field);
        if let Some((start, end)) = edit.selection {
            let head: String = edit.text.chars().take(start).collect();
            let run: String = edit.text.chars().skip(start).take(end - start).collect();
            let from = width_of(&head);
            let span = width_of(&run).max(1.0);
            canvas.fill_rect(
                Rect::new(
                    inner.x + from - shift,
                    inner.y + 3.0,
                    span,
                    inner.height - 6.0,
                ),
                &Paint::solid(Color::from_rgba8(120, 170, 255, 90)),
            )?;
        }
        if edit.composition.is_empty() {
            text(
                canvas,
                edit.text,
                Rect::new(
                    inner.x - shift,
                    inner.y,
                    inner.width + shift,
                    inner.height,
                ),
                11.5,
                Weight::Regular,
                palette.text_primary,
                Align::Left,
            )?;
        } else {
            let after: String = edit.text.chars().skip(edit.caret).collect();
            if !before.is_empty() {
                text(
                    canvas,
                    &before,
                    Rect::new(
                        inner.x - shift,
                        inner.y,
                        inner.width + shift,
                        inner.height,
                    ),
                    11.5,
                    Weight::Regular,
                    palette.text_primary,
                    Align::Left,
                )?;
            }
            let comp_x = inner.x + caret_base - shift;
            text(
                canvas,
                edit.composition,
                Rect::new(comp_x, inner.y, comp_width + 16.0, inner.height),
                11.5,
                Weight::Regular,
                palette.text_secondary,
                Align::Left,
            )?;
            canvas.fill_rect(
                Rect::new(comp_x, inner.bottom() - 4.0, comp_width.max(1.0), 1.0),
                &Paint::solid(palette.accent),
            )?;
            if !after.is_empty() {
                text(
                    canvas,
                    &after,
                    Rect::new(
                        comp_x + comp_width,
                        inner.y,
                        (inner.right() - (comp_x + comp_width)).max(0.0) + shift,
                        inner.height,
                    ),
                    11.5,
                    Weight::Regular,
                    palette.text_primary,
                    Align::Left,
                )?;
            }
        }
        let x = (inner.x + caret_visual - shift).min(inner.right() - 1.0);
        canvas.fill_rect(
            Rect::new(x, inner.y + 4.0, 1.0, inner.height - 8.0),
            &Paint::solid(palette.accent),
        )?;
        canvas.pop_clip();
        return Ok(());
    }
    // The path, one clickable pill per segment, the way Finder's path bar works.
    let area = layout.crumbs();
    let mut spans = scene.crumb_spans.borrow_mut();
    spans.clear();
    let mut x = area.x;
    for (index, crumb) in scene.crumbs.iter().enumerate() {
        let width = if crumb.separator {
            12.0
        } else {
            let measured = canvas.measure(
                &crumb.label,
                Rect::new(x, area.y, area.width, area.height),
                &TextStyle::new(Family::get(), 11.5),
            )?;
            (measured.width + 8.0).max(18.0)
        };
        if x + width > area.right() {
            break;
        }
        let pill = Rect::new(x, area.y + 4.0, width, STATUS_H - 8.0);
        let last = index + 1 == scene.crumbs.len();
        if scene.hover == Hover::Crumb(index) && !crumb.separator {
            canvas.fill_rounded(pill, Radius::circular(5.0), &Paint::solid(palette.hover))?;
        }
        let color = if crumb.separator {
            palette.text_faint
        } else if last {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        text(
            canvas,
            &crumb.label,
            pill,
            11.5,
            if last && !crumb.separator {
                Weight::Medium
            } else {
                Weight::Regular
            },
            color,
            if crumb.separator {
                Align::Center
            } else {
                Align::Left
            },
        )?;
        if !crumb.separator {
            spans.push((index, pill));
        }
        x += width + 4.0;
    }
    drop(spans);

    text(
        canvas,
        scene.status_left,
        Rect::new(bar.right() - 400.0, bar.y, 260.0, STATUS_H),
        11.5,
        Weight::Regular,
        palette.text_disabled,
        Align::Right,
    )?;
    text(
        canvas,
        scene.status_right,
        Rect::new(bar.right() - 136.0, bar.y, 120.0, STATUS_H),
        11.5,
        Weight::Regular,
        palette.text_disabled,
        Align::Right,
    )
}

fn text(
    canvas: &D2d,
    value: &str,
    rect: Rect,
    size: f32,
    weight: Weight,
    color: Color,
    align: Align,
) -> Result<()> {
    canvas.text(
        value,
        rect,
        &TextStyle {
            family: Family::get(),
            size,
            weight,
            align,
            tracking: 0.0,
            wrap: false,
        },
        &Paint::solid(color),
    )
}

/// How wide a run is, for placing a caret right after it.
fn text_width(canvas: &D2d, value: &str, size: f32) -> f32 {
    if value.is_empty() {
        return 0.0;
    }
    let style = TextStyle {
        family: Family::get(),
        size,
        weight: Weight::Regular,
        align: Align::Left,
        tracking: 0.0,
        wrap: false,
    };
    canvas
        .measure(value, Rect::new(0.0, 0.0, 4096.0, 64.0), &style)
        .map(|measured| measured.width)
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tab_preview_tests {
    use super::*;

    /// Offscreen Direct2D visual check: renders the full Fileman window chrome
    /// (zero visible GUI windows opened) into BGRA dumps when
    /// `WINOVA_TAB_PREVIEW_DIR` is set.
    #[test]
    #[ignore]
    fn render_attached_tab_bar_preview() {
        let Ok(out_dir) = std::env::var("WINOVA_TAB_PREVIEW_DIR") else {
            return;
        };
        let out_dir = PathBuf::from(out_dir);
        let _ = std::fs::create_dir_all(&out_dir);
        // SAFETY: Test-thread COM + DispatcherQueue init for headless D2D rendering.
        let _dq = unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            windows::Win32::System::WinRT::CreateDispatcherQueueController(
                windows::Win32::System::WinRT::DispatcherQueueOptions {
                    dwSize: std::mem::size_of::<
                        windows::Win32::System::WinRT::DispatcherQueueOptions,
                    >() as u32,
                    threadType: windows::Win32::System::WinRT::DQTYPE_THREAD_CURRENT,
                    apartmentType: windows::Win32::System::WinRT::DQTAT_COM_STA,
                },
            )
            .expect("dispatcher queue")
        };
        let device = muelle_canvas::Device::new().expect("d2d device");
        let accent = Color::from_rgba8(0x2F, 0x6F, 0xE0, 255);
        let tabs = vec![
            "Downloads".to_owned(),
            "CodeProject / AdvancedUI".to_owned(),
            "桌面".to_owned(),
        ];
        let entries = Vec::new();
        let columns = Vec::new();
        let sidebar = Vec::new();
        let crumbs = Vec::new();
        let thumbs = HashMap::new();
        let empty_cut = std::collections::HashSet::new();
        let selected = Selection::default();

        let (w, h, scale) = (1040.0f32, 220.0f32, 1.5f32);
        let px_w = (w * scale).round() as u32;
        let px_h = (h * scale).round() as u32;

        for (name, appearance, active, hover) in [
            ("dark_tab0", muelle_ui::Appearance::Dark, 0usize, Hover::None),
            ("dark_tab1_hover2", muelle_ui::Appearance::Dark, 1usize, Hover::Tab(2)),
            ("light_tab0", muelle_ui::Appearance::Light, 0usize, Hover::None),
            ("light_tab1_hover2", muelle_ui::Appearance::Light, 1usize, Hover::Tab(2)),
        ] {
            let layout = Layout {
                width: w,
                height: h,
                inspector: false,
                view: View::List,
                tabs: tabs.len(),
                columns: 1,
                inbox: false,
                inbox_filter: 0,
            };
            let crumb_spans = RefCell::new(Vec::new());
            let scene = Scene {
                layout,
                theme: Theme::window_for(appearance, accent),
                glass: true,
                tabs: &tabs,
                active,
                dragging: None,
                entries: &entries,
                columns: &columns,
                bin: false,
                offset: 0.0,
                selected: &selected,
                hover,
                band: None,
                sidebar: &sidebar,
                crumbs: &crumbs,
                crumb_spans: &crumb_spans,
                sort: SortKey::Name,
                ascending: true,
                status_left: "3 个项目",
                path_edit: None,
                status_right: "",
                thumbs: &thumbs,
                cut_paths: &empty_cut,
                query: "",
                searching: false,
                menu: None,
                submenu: None,
                ask: None,
                organize_preview: None,
                drop: None,
                rename: None,
                inspector: None,
                failed: false,
                notice: None,
            };
            let pixels = device
                .paint_pixels(px_w, px_h, scale, (0.0, 0.0), |canvas| {
                    paint(canvas, &scene)
                })
                .expect("paint preview");
            std::fs::write(out_dir.join(format!("{name}.bgra")), &pixels).expect("write bgra");
        }
        std::fs::write(out_dir.join("size.txt"), format!("{px_w} {px_h}")).expect("write size");
    }

    /// Offscreen Direct2D visual check: renders Fileman list view with an
    /// active inline rename box selecting the stem before `.bat` AND an open
    /// right-click context menu containing the Undo row.
    #[test]
    #[ignore]
    fn render_rename_and_undo_menu_preview() {
        let Ok(out_dir) = std::env::var("WINOVA_FILEMAN_PREVIEW_DIR") else {
            return;
        };
        let out_dir = PathBuf::from(out_dir);
        let _ = std::fs::create_dir_all(&out_dir);
        // SAFETY: Test-thread COM + DispatcherQueue init for headless D2D rendering.
        let _dq = unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            windows::Win32::System::WinRT::CreateDispatcherQueueController(
                windows::Win32::System::WinRT::DispatcherQueueOptions {
                    dwSize: std::mem::size_of::<
                        windows::Win32::System::WinRT::DispatcherQueueOptions,
                    >() as u32,
                    threadType: windows::Win32::System::WinRT::DQTYPE_THREAD_CURRENT,
                    apartmentType: windows::Win32::System::WinRT::DQTAT_COM_STA,
                },
            )
            .expect("dispatcher queue")
        };
        let device = muelle_canvas::Device::new().expect("d2d device");
        let accent = Color::from_rgba8(0x2F, 0x6F, 0xE0, 255);
        let tabs = vec!["VTube Studio".to_owned(), "Downloads".to_owned()];
        let entries = vec![
            Entry {
                path: PathBuf::from(r"G:\SteamLibrary\steamapps\common\VTube Studio\start_without_steam.bat"),
                name: "start_without_steam.bat".to_owned(),
                size: 512,
                folder: false,
                hidden: false,
                kind: FileKind::Code,
                origin: None,
                modified: Some(1_798_260_000),
            },
            Entry {
                path: PathBuf::from(r"G:\SteamLibrary\steamapps\common\VTube Studio\VTube Studio.exe"),
                name: "VTube Studio.exe".to_owned(),
                size: 696_320,
                folder: false,
                hidden: false,
                kind: FileKind::Code,
                origin: None,
                modified: Some(1_798_100_000),
            },
            Entry {
                path: PathBuf::from(r"G:\SteamLibrary\steamapps\common\VTube Studio\Licenses"),
                name: "Licenses".to_owned(),
                size: 0,
                folder: true,
                hidden: false,
                kind: FileKind::Folder,
                origin: None,
                modified: Some(1_797_900_000),
            },
        ];
        let columns = Vec::new();
        let sidebar = Vec::new();
        let crumbs = Vec::new();
        let thumbs = HashMap::new();
        let mut cut_paths = std::collections::HashSet::new();
        cut_paths.insert(
            r"g:\steamlibrary\steamapps\common\vtube studio\vtube studio.exe".to_owned(),
        );
        let mut selected = Selection::default();
        selected.single(0);

        let row = |id: u32, label: &str, chord: Option<&str>, enabled: bool| {
            let mut action = muelle_ui::Action::new(id, label);
            action.enabled = enabled;
            action.shortcut = chord.map(str::to_string);
            muelle_ui::Row::Action(action)
        };
        let menu = Menu::new(vec![
            row(0, "打开", None, true),
            row(3, "复制", Some("C"), true),
            row(4, "剪切", Some("X"), true),
            row(5, "粘贴", Some("V"), false),
            row(37, "撤回上一步：重命名 “start_without_s…”", Some("Z"), true),
            muelle_ui::Row::separator(),
            row(6, "重命名", Some("R"), true),
            row(7, "删除", Some("D"), true),
        ]);
        let metrics = Metrics::menu();
        let mlayout = menu.layout(&metrics, |label| muelle_ui::estimate(label));

        let (w, h, scale) = (960.0f32, 390.0f32, 1.5f32);
        let px_w = (w * scale).round() as u32;
        let px_h = (h * scale).round() as u32;

        for (tag, appearance) in [
            ("dark", muelle_ui::Appearance::Dark),
            ("light", muelle_ui::Appearance::Light),
        ] {
            let layout = Layout {
                width: w,
                height: h,
                inspector: false,
                view: View::List,
                tabs: tabs.len(),
                columns: 1,
                inbox: false,
                inbox_filter: 0,
            };
            let crumb_spans = RefCell::new(Vec::new());
            let scene = Scene {
                layout,
                theme: Theme::window_for(appearance, accent),
                glass: true,
                tabs: &tabs,
                active: 0,
                dragging: None,
                entries: &entries,
                columns: &columns,
                bin: false,
                offset: 0.0,
                selected: &selected,
                hover: Hover::None,
                band: None,
                sidebar: &sidebar,
                crumbs: &crumbs,
                crumb_spans: &crumb_spans,
                sort: SortKey::Name,
                ascending: true,
                status_left: "3 个项目",
                path_edit: None,
                status_right: "已撤回重命名",
                thumbs: &thumbs,
                cut_paths: &cut_paths,
                query: "",
                searching: false,
                menu: Some(MenuScene {
                    menu: &menu,
                    metrics,
                    layout: &mlayout,
                    at: (580.0, 128.0),
                    hovered: Some(4),
                    glass: None,
                }),
                submenu: None,
                ask: None,
                organize_preview: None,
                drop: None,
                rename: Some(Rename {
                    index: 0,
                    text: "start_without_steam.bat",
                    caret: 19,
                    selection: Some((0, 19)),
                    composition: "",
                }),
                inspector: None,
                failed: false,
                notice: None,
            };
            let pixels = device
                .paint_pixels(px_w, px_h, scale, (0.0, 0.0), |canvas| {
                    paint(canvas, &scene)
                })
                .expect("paint rename/undo preview");
            std::fs::write(out_dir.join(format!("rename_undo_{tag}.bgra")), &pixels)
                .expect("write bgra");
        }
        std::fs::write(out_dir.join("size.txt"), format!("{px_w} {px_h}")).expect("write size");
    }
}
