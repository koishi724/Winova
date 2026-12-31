import io

p = 'apps/dock/src/hud.rs'
s = io.open(p, encoding='utf-8').read()

s = s.replace("""use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    media::{self, Track},
    strings,
};""", """use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    media::{self, Track},
    scene::Theme,
    strings,
};""")

s = s.replace("""static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub fn start(gfx: &Gfx) -> Result<()> {
    let hud = Hud::new(gfx)?;""", """static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The card is one of the shell's surfaces: its colour comes from the same
/// theme the dock and the menu bar are built from, never from a second idea of
/// light or dark.
#[derive(Clone, Copy)]
struct Palette {
    glass: bool,
    tint: Color,
    edge: Color,
    rule: Color,
    track: Color,
    hover: Color,
    ink: Ink,
}

impl Palette {
    fn of(theme: &Theme) -> Self {
        let light = theme.light;
        Self {
            glass: theme.glass(),
            tint: theme.tint(),
            edge: if light {
                rgba(0, 0, 0, 42)
            } else {
                rgba(255, 255, 255, 52)
            },
            rule: if light {
                rgba(0, 0, 0, 26)
            } else {
                rgba(255, 255, 255, 24)
            },
            track: if light {
                rgba(0, 0, 0, 30)
            } else {
                rgba(255, 255, 255, 34)
            },
            hover: if light {
                rgba(0, 0, 0, 16)
            } else {
                rgba(255, 255, 255, 18)
            },
            ink: if light { Ink::Dark } else { Ink::Light },
        }
    }
}

pub fn start(gfx: &Gfx, theme: &Theme) -> Result<()> {
    let hud = Hud::new(gfx, Palette::of(theme))?;""")

s = s.replace("""pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    HUD.with(|cell| *cell.borrow_mut() = None);
}""", """pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    HUD.with(|cell| *cell.borrow_mut() = None);
}

/// Rebuilds the card after a theme change: every brush on it carries the ink
/// of the old theme, so a repaint means starting over.
pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    start(gfx, theme)
}""")

s = s.replace("""impl Hud {
    fn new(gfx: &Gfx) -> Result<Self> {""", """impl Hud {
    fn new(gfx: &Gfx, palette: Palette) -> Result<Self> {""")

s = s.replace("""    appear: Spring,
    closing: bool,
    dragging: bool,""", """    palette: Palette,
    appear: Spring,
    closing: bool,
    dragging: bool,""")
s = s.replace("""            appear: Spring::at(0.0, OMEGA),
            closing: true,""", """            palette,
            appear: Spring::at(0.0, OMEGA),
            closing: true,""")

s = s.replace("""        let mut glass_clip = None;
        if backdrop
            && let Ok(backdrop_brush) = c.CreateHostBackdropBrush()
        {""", """        let mut glass_clip = None;
        if backdrop
            && palette.glass
            && let Ok(backdrop_brush) = c.CreateHostBackdropBrush()
        {""")

s = s.replace("""        card_shape.SetFillBrush(&c.CreateColorBrushWithColor(if backdrop {
            rgba(26, 31, 37, 178)
        } else {
            rgba(24, 28, 33, 246)
        })?)?;
        card_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(if backdrop {
            rgba(222, 234, 251, 31)
        } else {
            rgba(255, 255, 255, 26)
        })?)?;""", """        card_shape.SetFillBrush(&c.CreateColorBrushWithColor(palette.tint)?)?;
        card_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(palette.edge)?)?;""")

s = s.replace("""            rgba(255, 255, 255, 34),
            None,
        )?;
        bar_track.SetOffset""", """            palette.track,
            None,
        )?;
        bar_track.SetOffset""")

s = s.replace("""        rule.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 20))?)?;""",
              """        rule.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;""")

s = s.replace("""            rgba(255, 255, 255, 16),
            None,
        )?;
        device_hit.SetOffset""", """            palette.hover,
            None,
        )?;
        device_hit.SetOffset""")

s = s.replace("""        line.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 24))?)?;""",
              """        line.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;""")

s = s.replace("""            Some(rgba(255, 255, 255, 26)),""", """            Some(palette.edge),""")

s = s.replace("""                rgba(255, 255, 255, 22),
                None,
            )?;""", """                self.palette.hover,
                None,
            )?;""")

s = s.replace("""        shape.SetFillBrush(&c.CreateColorBrushWithColor(if self.muted {
            rgba(255, 255, 255, 90)
        } else {""", """        shape.SetFillBrush(&c.CreateColorBrushWithColor(if self.muted {
            if self.palette.ink == Ink::Dark {
                rgba(0, 0, 0, 110)
            } else {
                rgba(255, 255, 255, 90)
            }
        } else {""")

cut = s.index('let mut hud = Self {')
head, tail = s[:cut], s[cut:]
head = head.replace('Ink::Light', 'palette.ink')
tail = tail.replace('let ink = Ink::Light;', 'let ink = self.palette.ink;')
tail = tail.replace('Ink::Light', 'self.palette.ink')
s = head + tail

io.open(p, 'w', encoding='utf-8').write(s)
print('hud patched')
