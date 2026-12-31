//! The shell's vector glyphs, as path data.
//!
//! These are the symbols from the approved design: 24-unit paths, drawn with
//! round caps, tinted by the caller. Keeping them as data rather than as font
//! codepoints is what makes them identical on every Windows build — the Fluent
//! icon font is not present before Windows 11, and its glyphs differ slightly
//! between versions.
//!
//! Sizes are all relative to the box the caller passes, so one definition serves
//! a 14 px window button and a 30 px toolbar.

use anyhow::Result;
use muelle_canvas::{Color, D2d, Paint, Radius, Rect};

/// How a part of a glyph is painted.
#[derive(Clone, Copy, Debug)]
pub enum Ink {
    /// Filled with the tint.
    Fill,
    /// Stroked with the tint; the value is the line width as a fraction of the
    /// glyph box, which is how the design specifies it.
    Stroke(f32),
}

/// One path of a glyph.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub path: &'static str,
    pub ink: Ink,
    /// Multiplier on the tint's alpha, for the parts that are drawn back.
    pub alpha: f32,
}

const fn fill(path: &'static str) -> Part {
    Part {
        path,
        ink: Ink::Fill,
        alpha: 1.0,
    }
}

const fn stroke(path: &'static str, width: f32) -> Part {
    Part {
        path,
        ink: Ink::Stroke(width),
        alpha: 1.0,
    }
}

/// A complete symbol.
pub struct Glyph {
    pub parts: &'static [Part],
}

/// The interface glyphs, by name. The ids match the design's icon sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ico {
    Back,
    Forward,
    Up,
    Refresh,
    Home,
    Folder,
    Image,
    Doc,
    Download,
    Music,
    Trash,
    Settings,
    Search,
    Sort,
    Grid,
    List,
    Column,
    Inspector,
    Plus,
    Cut,
    Copy,
    Paste,
    Pencil,
    More,
    Chevron,
    Minus,
    Maximize,
    Close,
    ArrowUp,
    ArrowDown,
    OpenAs,
    Print,
    Terminal,
}

impl Ico {
    pub fn glyph(self) -> &'static Glyph {
        match self {
            Self::Back => &BACK,
            Self::Forward => &FORWARD,
            Self::Up => &UP,
            Self::Refresh => &REFRESH,
            Self::Home => &HOME,
            Self::Folder => &FOLDER,
            Self::Image => &IMAGE,
            Self::Doc => &DOC,
            Self::Download => &DOWNLOAD,
            Self::Music => &MUSIC,
            Self::Trash => &TRASH,
            Self::Settings => &SETTINGS,
            Self::Search => &SEARCH,
            Self::Sort => &SORT,
            Self::Grid => &GRID,
            Self::List => &LIST,
            Self::Column => &COLUMN,
            Self::Inspector => &INSPECTOR,
            Self::Plus => &PLUS,
            Self::Cut => &CUT,
            Self::Copy => &COPY,
            Self::Paste => &PASTE,
            Self::Pencil => &PENCIL,
            Self::More => &MORE,
            Self::Chevron => &CHEVRON,
            Self::Minus => &MINUS,
            Self::Maximize => &MAXIMIZE,
            Self::Close => &CLOSE,
            Self::ArrowUp => &ARROW_UP,
            Self::ArrowDown => &ARROW_DOWN,
            Self::OpenAs => &OPEN_AS,
            Self::Print => &PRINT,
            Self::Terminal => &TERMINAL,
        }
    }
}

/// Draws a glyph so that it fills `bounds`.
pub fn draw(canvas: &D2d, glyph: &Glyph, bounds: Rect, tint: Color) -> Result<()> {
    draw_parts(canvas, glyph.parts, bounds, tint)
}

/// Draws a named glyph at a square of `side` pixels whose top-left is `at`.
pub fn draw_at(canvas: &D2d, ico: Ico, at: (f32, f32), side: f32, tint: Color) -> Result<()> {
    draw(
        canvas,
        ico.glyph(),
        Rect::new(at.0, at.1, side, side),
        tint,
    )
}

pub(crate) fn draw_parts(
    canvas: &D2d,
    parts: &'static [Part],
    bounds: Rect,
    tint: Color,
) -> Result<()> {
    for part in parts {
        let color = if part.alpha >= 1.0 {
            tint
        } else {
            tint.with_alpha(tint.a * part.alpha)
        };
        let paint = Paint::solid(color);
        let shape = canvas.shape(part.path)?;
        match part.ink {
            Ink::Fill => canvas.fill_shape(&shape, bounds, &paint)?,
            Ink::Stroke(width) => {
                canvas.stroke_shape(&shape, bounds, &paint, width * bounds.width)?
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Interface glyphs
// ---------------------------------------------------------------------------

pub static BACK: Glyph = Glyph {
    parts: &[stroke("M14.5 6 9 12l5.5 6", 0.0667)],
};
pub static FORWARD: Glyph = Glyph {
    parts: &[stroke("M9.5 6 15 12l-5.5 6", 0.0667)],
};
pub static UP: Glyph = Glyph {
    parts: &[stroke("M12 19V6m0 0-5 5m5-5 5 5", 0.0667)],
};
pub static REFRESH: Glyph = Glyph {
    parts: &[stroke("M19 12a7 7 0 1 1-2.1-5M19 5v5h-5", 0.0667)],
};
pub static HOME: Glyph = Glyph {
    parts: &[stroke(
        "M4.5 10.5 12 4l7.5 6.5V19a1 1 0 0 1-1 1h-13a1 1 0 0 1-1-1z",
        0.0625,
    )],
};
pub static FOLDER: Glyph = Glyph {
    parts: &[fill(
        "M3.5 7.5A1.5 1.5 0 0 1 5 6h4l2 2.5h8A1.5 1.5 0 0 1 20.5 10v7A1.5 1.5 0 0 1 19 18.5H5A1.5 1.5 0 0 1 3.5 17z",
    )],
};
pub static IMAGE: Glyph = Glyph {
    parts: &[stroke(
        "M5.7 5h12.6a2.2 2.2 0 0 1 2.2 2.2v9.6a2.2 2.2 0 0 1-2.2 2.2H5.7a2.2 2.2 0 0 1-2.2-2.2V7.2A2.2 2.2 0 0 1 5.7 5zM10.4 10a1.4 1.4 0 1 1-2.8 0a1.4 1.4 0 1 1 2.8 0zm-5.8 7 4.6-4.3 3.1 2.8 3-2.6 4.1 4.1",
        0.058,
    )],
};
pub static DOC: Glyph = Glyph {
    parts: &[stroke(
        "M6.5 4.5h7l4 4v11a1 1 0 0 1-1 1h-10a1 1 0 0 1-1-1v-14a1 1 0 0 1 1-1zM13.4 4.6V9h4",
        0.0625,
    )],
};
pub static DOWNLOAD: Glyph = Glyph {
    parts: &[stroke("M12 4v11m0 0 4.2-4.2M12 15l-4.2-4.2M5 19h14", 0.0625)],
};
pub static MUSIC: Glyph = Glyph {
    parts: &[stroke(
        "M9 17.5V7l9-1.8v3.4M9.1 17.8a2.3 2.3 0 1 1-4.6 0a2.3 2.3 0 1 1 4.6 0zM18.1 16.6a2.3 2.3 0 1 1-4.6 0a2.3 2.3 0 1 1 4.6 0z",
        0.0625,
    )],
};
pub static TRASH: Glyph = Glyph {
    parts: &[stroke(
        "M5 7h14M9.5 7V5.2h5V7M7 7l.9 12.1a1 1 0 0 0 1 .9h6.2a1 1 0 0 0 1-.9L17 7",
        0.0625,
    )],
};
pub static SETTINGS: Glyph = Glyph {
    parts: &[stroke(
        "M15 12a3 3 0 1 1-6 0a3 3 0 1 1 6 0zM12 3.5v2M12 18.5v2M4.9 7.8l1.7 1M17.4 15.2l1.7 1M4.9 16.2l1.7-1M17.4 8.8l1.7-1",
        0.0625,
    )],
};
pub static SEARCH: Glyph = Glyph {
    parts: &[stroke("M17 11a6 6 0 1 1-12 0a6 6 0 1 1 12 0zM15.6 15.6l4 4", 0.0667)],
};
pub static SORT: Glyph = Glyph {
    parts: &[stroke(
        "M7 5v14m0 0-3-3m3 3 3-3M13 7h7M13 12h5M13 17h3",
        0.0625,
    )],
};
pub static GRID: Glyph = Glyph {
    parts: &[stroke(
        "M5.6 4h3.3a1.6 1.6 0 0 1 1.6 1.6v3.3a1.6 1.6 0 0 1-1.6 1.6H5.6A1.6 1.6 0 0 1 4 8.9V5.6A1.6 1.6 0 0 1 5.6 4zM15.1 4h3.3A1.6 1.6 0 0 1 20 5.6v3.3a1.6 1.6 0 0 1-1.6 1.6h-3.3a1.6 1.6 0 0 1-1.6-1.6V5.6A1.6 1.6 0 0 1 15.1 4zM5.6 13.5h3.3a1.6 1.6 0 0 1 1.6 1.6v3.3a1.6 1.6 0 0 1-1.6 1.6H5.6A1.6 1.6 0 0 1 4 18.4v-3.3a1.6 1.6 0 0 1 1.6-1.6zM15.1 13.5h3.3a1.6 1.6 0 0 1 1.6 1.6v3.3a1.6 1.6 0 0 1-1.6 1.6h-3.3a1.6 1.6 0 0 1-1.6-1.6v-3.3a1.6 1.6 0 0 1 1.6-1.6z",
        0.0625,
    )],
};
pub static LIST: Glyph = Glyph {
    parts: &[stroke("M4.5 7h15M4.5 12h15M4.5 17h15", 0.0667)],
};
/// Three vertical panels with a divider between them: the column view.
pub static COLUMN: Glyph = Glyph {
    parts: &[stroke("M4 5.5h5v13H4zM9.5 5.5h5v13h-5zM15 5.5h5v13h-5z", 0.0556)],
};
pub static INSPECTOR: Glyph = Glyph {
    parts: &[stroke(
        "M5.7 5h12.6a2.2 2.2 0 0 1 2.2 2.2v9.6a2.2 2.2 0 0 1-2.2 2.2H5.7a2.2 2.2 0 0 1-2.2-2.2V7.2A2.2 2.2 0 0 1 5.7 5zM15 5v14",
        0.0625,
    )],
};
pub static PLUS: Glyph = Glyph {
    parts: &[stroke("M12 6v12M6 12h12", 0.0667)],
};
pub static CUT: Glyph = Glyph {
    parts: &[stroke(
        "M9.4 17.5a2.4 2.4 0 1 1-4.8 0a2.4 2.4 0 1 1 4.8 0zM19.4 17.5a2.4 2.4 0 1 1-4.8 0a2.4 2.4 0 1 1 4.8 0zM8.7 15.7 16 5m-.7 10.7L8 5",
        0.0625,
    )],
};
pub static COPY: Glyph = Glyph {
    parts: &[stroke(
        "M10.5 8.5h7a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-7a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2zM15.5 5.5h-8a2 2 0 0 0-2 2v8",
        0.0625,
    )],
};
pub static PASTE: Glyph = Glyph {
    parts: &[stroke(
        "M9 5.5V4h6v1.5zM8 5.5h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2v-10a2 2 0 0 1 2-2z",
        0.0625,
    )],
};
pub static PENCIL: Glyph = Glyph {
    parts: &[stroke(
        "M5 19h14M6.5 15.5 15 7a2 2 0 0 1 2.8 2.8L9.3 18.3 5.5 19z",
        0.0625,
    )],
};
pub static MORE: Glyph = Glyph {
    parts: &[fill(
        "M7.4 12a1.4 1.4 0 1 1-2.8 0a1.4 1.4 0 1 1 2.8 0zM13.4 12a1.4 1.4 0 1 1-2.8 0a1.4 1.4 0 1 1 2.8 0zM19.4 12a1.4 1.4 0 1 1-2.8 0a1.4 1.4 0 1 1 2.8 0z",
    )],
};
pub static CHEVRON: Glyph = Glyph {
    parts: &[stroke("m7 10 5 5 5-5", 0.0708)],
};
pub static MINUS: Glyph = Glyph {
    parts: &[stroke("M6 12h12", 0.0625)],
};
pub static MAXIMIZE: Glyph = Glyph {
    parts: &[stroke(
        "M8.1 6.5h7.8a1.6 1.6 0 0 1 1.6 1.6v7.8a1.6 1.6 0 0 1-1.6 1.6H8.1a1.6 1.6 0 0 1-1.6-1.6V8.1a1.6 1.6 0 0 1 1.6-1.6z",
        0.058,
    )],
};
pub static CLOSE: Glyph = Glyph {
    parts: &[stroke("m7 7 10 10M17 7 7 17", 0.0625)],
};
pub static ARROW_UP: Glyph = Glyph {
    parts: &[stroke("m6 14 6-6 6 6", 0.1667)],
};
pub static ARROW_DOWN: Glyph = Glyph {
    parts: &[stroke("m6 10 6 6 6-6", 0.1667)],
};
pub static OPEN_AS: Glyph = Glyph {
    parts: &[
        stroke(
            "M4.5 4.5h6v6h-6zM13.5 4.5h6v6h-6zM4.5 13.5h6v6h-6zM16.5 13.5v6M13.5 16.5h6",
            0.0625,
        ),
    ],
};
pub static PRINT: Glyph = Glyph {
    parts: &[stroke(
        "M7 9.5V4.5h10v5M4.5 9.5h15v6.5h-15zM7 13h10v6.5h-10zM6.4 12h.01",
        0.0625,
    )],
};
pub static TERMINAL: Glyph = Glyph {
    parts: &[stroke(
        "M5 4.5h14a1.5 1.5 0 0 1 1.5 1.5v12a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18V6A1.5 1.5 0 0 1 5 4.5zM7.5 9.5 10 12l-2.5 2.5M12.5 15h4",
        0.0625,
    )],
};

// ---------------------------------------------------------------------------
// File type symbols
// ---------------------------------------------------------------------------

/// The kind of file a row holds, which decides its symbol and its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    Image,
    Video,
    Audio,
    Pdf,
    Code,
    Archive,
    Design,
    Sheet,
    Doc,
}

impl FileKind {
    /// The type colour from the design's palette.
    pub fn accent(self) -> Color {
        match self {
            Self::Folder => Color::from_rgba8(0x92, 0xa3, 0xb8, 255),
            Self::Image => Color::from_rgba8(0xe2, 0x7b, 0xb0, 255),
            Self::Video => Color::from_rgba8(0x8e, 0x7c, 0xf2, 255),
            Self::Audio => Color::from_rgba8(0xdf, 0xa0, 0x59, 255),
            Self::Pdf => Color::from_rgba8(0xe1, 0x66, 0x5e, 255),
            Self::Code => Color::from_rgba8(0x5f, 0xa8, 0xe8, 255),
            Self::Archive => Color::from_rgba8(0x7f, 0xb4, 0x89, 255),
            Self::Design => Color::from_rgba8(0x6e, 0x7b, 0xf2, 255),
            Self::Sheet => Color::from_rgba8(0x6f, 0xbf, 0x9b, 255),
            Self::Doc => Color::from_rgba8(0xed, 0xef, 0xf2, 255),
        }
    }

    /// Which family a file belongs to, from its extension.
    pub fn of(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return Self::Folder;
        }
        let extension = name
            .rsplit_once('.')
            .map(|(_, tail)| tail.to_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "ico" | "tif" | "tiff"
            | "svg" => Self::Image,
            "mp4" | "mov" | "mkv" | "avi" | "webm" | "wmv" | "flv" | "m4v" => Self::Video,
            "wav" | "mp3" | "flac" | "aac" | "ogg" | "m4a" | "aiff" => Self::Audio,
            "pdf" => Self::Pdf,
            "md" | "markdown" | "rs" | "js" | "ts" | "jsx" | "tsx" | "json" | "html" | "css"
            | "py" | "c" | "cpp" | "h" | "hpp" | "sh" | "yml" | "yaml" | "toml" | "xml" | "go"
            | "java" | "sql" => Self::Code,
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" => Self::Archive,
            "psd" | "ai" | "sketch" | "fig" | "xd" | "indd" | "afdesign" | "eps" => Self::Design,
            "xlsx" | "xls" | "csv" | "numbers" | "ods" => Self::Sheet,
            _ => Self::Doc,
        }
    }
}

/// The document silhouette every non-folder symbol is built on.
const SHEET: &str = "M6.3 2.4h7.5l4.5 4.5v13.3c0 .8-.65 1.4-1.45 1.4H6.3c-.8 0-1.45-.6-1.45-1.4V3.8c0-.8.65-1.4 1.45-1.4z";
const FOLDER_SHAPE: &str = "M2.7 7.1c0-1.15.93-2.1 2.08-2.1h4.2c.58 0 1.12.24 1.5.66l1.03 1.14h7.72c1.15 0 2.07.94 2.07 2.1v8.3c0 1.15-.92 2.1-2.07 2.1H4.78c-1.15 0-2.08-.95-2.08-2.1z";

/// Draws the symbol for a file, inside `bounds`.
///
/// `plate` is the rounded tile behind the symbol; the list rows use it, the grid
/// uses a bare glyph. `cutout` is the colour of the details inside a solid
/// symbol — the surface behind the icon, so the shape reads as one piece.
pub fn draw_file(
    canvas: &D2d,
    kind: FileKind,
    bounds: Rect,
    glyph: f32,
    plate: bool,
    cutout: Color,
) -> Result<()> {
    let accent = kind.accent();
    if plate {
        canvas.fill_rounded(
            bounds,
            Radius::circular(bounds.width * 0.24),
            &Paint::solid(accent.with_alpha(0.17)),
        )?;
    }
    let inner = Rect::new(
        bounds.x + (bounds.width - glyph) / 2.0,
        bounds.y + (bounds.height - glyph) / 2.0,
        glyph,
        glyph,
    );
    let solid = Paint::solid(accent);
    let detail = Paint::solid(cutout);

    match kind {
        FileKind::Folder => {
            let shape = canvas.shape(FOLDER_SHAPE)?;
            canvas.fill_shape(&shape, inner, &solid)?;
        }
        FileKind::Image => {
            let shape = canvas.shape(SHEET)?;
            canvas.fill_shape(&shape, inner, &solid)?;
            let sun = canvas.shape("M9.1 7.9a1.5 1.5 0 1 1 0 3a1.5 1.5 0 1 1 0-3z")?;
            canvas.fill_shape(&sun, inner, &detail)?;
            let ridge = canvas.shape(
                "M6.2 18.1l4.4-4.4 2.9 2.7 2.7-2.4 3.6 3.6v.6c0 .5-.4.9-.9.9H7.1c-.5 0-.9-.4-.9-.9z",
            )?;
            canvas.fill_shape(&ridge, inner, &detail)?;
        }
        FileKind::Video => {
            canvas.fill_rounded(
                inner,
                Radius::circular(glyph * 0.15),
                &solid,
            )?;
            let play =
                canvas.shape("M10.3 9.3c0-.5.55-.8 1-.52l4.4 2.75c.44.28.44.92 0 1.2l-4.4 2.75c-.45.28-1-.02-1-.52z")?;
            canvas.fill_shape(&play, inner, &detail)?;
        }
        FileKind::Audio => {
            let note = canvas.shape("M10.2 17V6.6l9.2-1.7v3")?;
            canvas.stroke_shape(&note, inner, &solid, glyph * 0.0875)?;
            let head =
                canvas.shape("M10.5 17.6a2.9 2.9 0 1 1-5.8 0a2.9 2.9 0 1 1 5.8 0z")?;
            canvas.fill_shape(&head, inner, &solid)?;
            let tail =
                canvas.shape("M19.7 16.4a2.9 2.9 0 1 1-5.8 0a2.9 2.9 0 1 1 5.8 0z")?;
            canvas.fill_shape(&tail, inner, &solid)?;
        }
        FileKind::Pdf => {
            let shape = canvas.shape(SHEET)?;
            canvas.fill_shape(&shape, inner, &solid)?;
            let lines = canvas.shape("M13.5 2.6v4.4h4.4M7.6 12.4h8.6M7.6 15.2h8.6M7.6 18h5.2")?;
            canvas.stroke_shape(&lines, inner, &detail, glyph * 0.056)?;
        }
        FileKind::Code => {
            let shape = canvas.shape(SHEET)?;
            canvas.fill_shape(&shape, inner, &solid)?;
            let marks = canvas.shape(
                "M13.5 2.6v4.4h4.4M10.3 12.9l-2 2.4 2 2.4M13.9 12.9l2 2.4-2 2.4",
            )?;
            canvas.stroke_shape(&marks, inner, &detail, glyph * 0.0708)?;
        }
        FileKind::Archive => {
            canvas.fill_rounded(inner, Radius::circular(glyph * 0.133), &solid)?;
            let zip = canvas.shape("M12 4.6v2.2m0 2v2.2m0 2v2.2")?;
            canvas.stroke_shape(&zip, inner, &detail, glyph * 0.079)?;
            canvas.fill_rect(
                Rect::new(
                    inner.x + glyph * (10.3 / 24.0),
                    inner.y + glyph * (15.4 / 24.0),
                    glyph * (3.4 / 24.0),
                    glyph * (2.6 / 24.0),
                ),
                &detail,
            )?;
        }
        FileKind::Design => {
            let first = canvas.shape("M9.7 4.1a5.6 5.6 0 1 1 0 11.2a5.6 5.6 0 1 1 0-11.2z")?;
            canvas.fill_shape(&first, inner, &solid)?;
            let second = canvas.shape("M14.4 8.8a5.6 5.6 0 1 1 0 11.2a5.6 5.6 0 1 1 0-11.2z")?;
            canvas.fill_shape(
                &second,
                inner,
                &Paint::solid(accent.with_alpha(0.55)),
            )?;
        }
        FileKind::Sheet => {
            let shape = canvas.shape(SHEET)?;
            canvas.fill_shape(&shape, inner, &solid)?;
            let grid = canvas.shape(
                "M13.5 2.6v4.4h4.4M7.5 12.2h8.8M7.5 15.1h8.8M7.5 18h8.8M12 11.4v7.4",
            )?;
            canvas.stroke_shape(&grid, inner, &detail, glyph * 0.052)?;
        }
        FileKind::Doc => {
            let shape = canvas.shape(SHEET)?;
            canvas.fill_shape(&shape, inner, &solid)?;
            let lines = canvas.shape("M13.5 2.6v4.4h4.4M7.7 12.5h7.2M7.7 15.3h7.2M7.7 18.1h4.4")?;
            canvas.stroke_shape(&lines, inner, &detail, glyph * 0.058)?;
        }
    }
    Ok(())
}
