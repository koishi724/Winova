//! The shell's one glass recipe.
//!
//! Every frosted surface asks this module for its tint instead of picking one:
//! the dock, the menu bar, the drawn menus, the settings panel, the control
//! centre, the HUD and the file manager. Surfaces that pick their own greys
//! always end up as separate materials, and these had drifted far apart once
//! already — the menus sat at alpha 215 next to a dock at 56 over the same
//! wallpaper, and the desktop menu took the system appearance while the dock
//! menu took the shell's own setting, so one could be near-black while the
//! other was white.
//!
//! There is exactly one thickness, too. It used to be two — a "text" surface
//! stacked the tint twice so labels stayed readable, an "image" surface kept a
//! single layer — and that second knob is what let the menus drift a full step
//! denser than the dock after the panels moved to layered windows. A menu
//! became a grey card standing next to a glass bar. The knob is gone: one
//! colour, one alpha, and if the shell should be more or less transparent
//! there is one number to turn and every surface turns with it.

use windows::UI::Color;

/// Which of the two surfaces the shell can be.
///
/// The config has exactly one switch for this (`dark`). Everything frosted
/// reads that one value, so the dock, the menu bar, the menus and the HUD can
/// never disagree about whether the shell is light or dark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Light,
    Dark,
}

impl Tone {
    #[must_use]
    pub fn of(dark: bool) -> Self {
        if dark { Self::Dark } else { Self::Light }
    }

    #[must_use]
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }

    fn rgb(self) -> (u8, u8, u8) {
        match self {
            // Neutral, colourless greys. The wallpaper's colour is supposed to
            // arrive through the blur; mixing one in here is what makes two
            // surfaces read as two materials.
            Self::Light => (246, 246, 248),
            Self::Dark => (32, 34, 38),
        }
    }
}

/// How much tint a frosted surface puts over the blur.
///
/// The number lives in `muelle_ui::theme::FROST_ALPHA` because the file
/// manager's menus are painted in another process and had copied it by hand;
/// this module, the dock's plate, the menu bar, the control centre, the HUD and
/// every panel read that one constant, so they cannot disagree about how thick
/// the glass is.
const SURFACE_ALPHA: u8 = muelle_ui::FROST_ALPHA;

/// The tint for a frosted surface (Dock, Menu Bar, Control Center, HUD, Menus).
#[must_use]
pub fn tint(tone: Tone) -> Color {
    let (r, g, b) = tone.rgb();
    Color {
        A: SURFACE_ALPHA,
        R: r,
        G: g,
        B: b,
    }
}

/// The tint for text-heavy frosted panels (Super Search, Widget Gallery,
/// Fileman chrome, Quick Look) so secondary labels stay razor-sharp even over
/// dark IDE or pure-white windows while live blur still shines through.
#[must_use]
pub fn panel_tint(tone: Tone) -> Color {
    let (r, g, b) = tone.rgb();
    let alpha = match tone {
        Tone::Light => muelle_ui::PANEL_FROST_LIGHT,
        Tone::Dark => muelle_ui::PANEL_FROST_DARK,
    };
    Color {
        A: alpha,
        R: r,
        G: g,
        B: b,
    }
}

/// The same colour at full opacity, for blurred glass turned off.
///
/// Flattening the blur exposes the tint directly, and the blur's own tint is
/// too bright to sit flat under icons; this is the grey it averages out to.
#[must_use]
pub fn opaque(tone: Tone) -> Color {
    let (r, g, b) = match tone {
        Tone::Light => (230, 230, 233),
        Tone::Dark => (42, 42, 45),
    };
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

/// The alpha every frosted surface is painted at.
#[must_use]
pub fn surface_alpha() -> u8 {
    SURFACE_ALPHA
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_alpha_for_every_surface() {
        assert_eq!(tint(Tone::Light).A, SURFACE_ALPHA);
        assert_eq!(tint(Tone::Dark).A, SURFACE_ALPHA);
    }

    #[test]
    fn the_two_tones_are_actually_different() {
        assert!(tint(Tone::Light).R > 200);
        assert!(tint(Tone::Dark).R < 60);
    }

    #[test]
    fn a_surface_leaves_the_wallpaper_most_of_the_way_through() {
        assert!(SURFACE_ALPHA < 128, "the glass is meant to be see-through");
    }
}
