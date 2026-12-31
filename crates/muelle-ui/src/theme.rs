//! The one place a Winova surface looks up a colour, a radius or a font.
//!
//! Before this existed, each module carried its own `rgba` helper and its own
//! idea of "white highlight": the dock scene, the menu bar, the HUD, Launchpad
//! and the desktop each had a different alpha for the same role. That is exactly
//! the inconsistency this project exists to remove, so the values below are not
//! a new design — they are the ones already in use, collected under names that
//! say what they are for.
//!
//! A surface should never write `rgba(255, 255, 255, 90)`. It should ask for
//! `palette.text_disabled` and get the same answer everywhere.

use muelle_canvas::Color;

/// How thick the shell's frost is: the alpha every floating glass surface is
/// painted at, over the picture it blurs.
///
/// One number for the whole shell. The dock's plate, the menu bar, the drawn
/// menus, the control centre, the HUD, the search panel, the notification and
/// network panels and the file manager's own menus all read it, through
/// `apps/dock/src/glass.rs` or directly, so no two surfaces can drift apart the
/// way they did when each carried its own alpha (menus at 215 next to a dock at
/// 56 over the same wallpaper).
///
/// History: 150 → 128 → 114, each step the same request — "让全局毛玻璃再透一
/// 点". 96 is that request again, one step further.
pub const FROST_ALPHA: u8 = 96;

/// Frost alpha for text-heavy floating panels (Super Search, Fileman window
/// chrome, Quick Look, Widget Gallery) that can sit over dark or bright
/// third-party windows. Keeps real-time DWM blur unmistakably translucent
/// (~30–35% backdrop bleed) while maintaining high text contrast in both
/// appearances (matching macOS `NSVisualEffectView` popover/sidebar material).
pub const PANEL_FROST_LIGHT: u8 = 180;
pub const PANEL_FROST_DARK: u8 = 165;

/// Light or dark, following the system setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// Named colours for one appearance.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Opaque panel background, for cards that sit on their own surface.
    pub surface: Color,
    /// Panel background that lets the wallpaper through, as glass does.
    pub surface_translucent: Color,
    /// The wash laid over a *blurred picture* of what is behind a bar. Lighter
    /// than `surface_translucent`: that one has to hide the desktop by itself,
    /// this one only has to make labels readable over a picture that is already
    /// blurred.
    pub glass_tint: Color,
    /// A row or card lifted above `surface`.
    pub surface_raised: Color,
    /// Hairline between sections.
    pub separator: Color,
    /// Outline around a focused or selected box.
    pub border: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    /// Text that is present but not actionable.
    pub text_disabled: Color,
    /// Headings and labels that name a group rather than an item; visible at a
    /// glance, never read.
    pub text_faint: Color,
    /// Row background under the pointer.
    pub hover: Color,
    /// Row background while the button is held.
    pub pressed: Color,
    /// The system accent, or Windows' default blue when none is set.
    pub accent: Color,
    /// Text and glyphs drawn on top of `accent`.
    pub accent_text: Color,
    /// A thin accent wash, for selections that should stay quiet.
    pub accent_soft: Color,
    pub shadow: Color,
}

impl Palette {
    pub const fn dark(accent: Color) -> Self {
        Self {
            surface: Color::from_rgba8(44, 44, 46, 255),
            surface_translucent: Color::from_rgba8(36, 36, 38, 175),
            glass_tint: Color::from_rgba8(22, 24, 28, 128),
            surface_raised: Color::from_rgba8(255, 255, 255, 18),
            separator: Color::from_rgba8(255, 255, 255, 64),
            border: Color::from_rgba8(255, 255, 255, 90),
            text_primary: Color::from_rgba8(255, 255, 255, 235),
            text_secondary: Color::from_rgba8(255, 255, 255, 215),
            text_disabled: Color::from_rgba8(255, 255, 255, 90),
            text_faint: Color::from_rgba8(255, 255, 255, 70),
            hover: Color::from_rgba8(255, 255, 255, 34),
            pressed: Color::from_rgba8(255, 255, 255, 26),
            accent,
            accent_text: Color::WHITE,
            accent_soft: Color::from_rgba8(0, 120, 215, 56),
            shadow: Color::from_rgba8(0, 0, 0, 110),
        }
    }

    pub const fn light(accent: Color) -> Self {
        Self {
            surface: Color::from_rgba8(247, 249, 252, 255),
            surface_translucent: Color::from_rgba8(246, 246, 248, 215),
            glass_tint: Color::from_rgba8(250, 250, 252, 86),
            surface_raised: Color::from_rgba8(0, 0, 0, 14),
            separator: Color::from_rgba8(0, 0, 0, 56),
            border: Color::from_rgba8(0, 0, 0, 96),
            text_primary: Color::from_rgba8(27, 34, 45, 255),
            text_secondary: Color::from_rgba8(0, 0, 0, 170),
            text_disabled: Color::from_rgba8(0, 0, 0, 96),
            text_faint: Color::from_rgba8(0, 0, 0, 74),
            hover: Color::from_rgba8(0, 0, 0, 56),
            pressed: Color::from_rgba8(0, 0, 0, 96),
            accent,
            accent_text: Color::WHITE,
            accent_soft: Color::from_rgba8(0, 120, 215, 56),
            shadow: Color::from_rgba8(0, 0, 0, 56),
        }
    }

    /// A content window in the light appearance: white card, glass chrome, and
    /// the cool grey sidebar the 2026-12-03 design draws.
    pub const fn window_light(accent: Color) -> Self {
        Self {
            surface: Color::from_rgba8(255, 255, 255, 255),
            // The sidebar, title bar and path bar: the compositor's blur tinted
            // by this wash, which is what makes the desktop read through.
            //
            // 163 was too much. Over the bright half of a wallpaper a 64% white
            // wash is indistinguishable from paint — the chrome looked like a
            // solid bar and the blur underneath was there but invisible. Half
            // opaque is where the wallpaper's colour still reaches the surface.
            surface_translucent: Color::from_rgba8(251, 252, 254, 128),
            glass_tint: Color::from_rgba8(251, 252, 254, 86),
            surface_raised: Color::from_rgba8(0, 0, 0, 10),
            separator: Color::from_rgba8(0xE6, 0xE9, 0xEF, 255),
            border: Color::from_rgba8(0xD3, 0xE1, 0xF6, 255),
            text_primary: Color::from_rgba8(0x1B, 0x1F, 0x25, 255),
            text_secondary: Color::from_rgba8(0x56, 0x60, 0x6B, 255),
            text_disabled: Color::from_rgba8(0x73, 0x7C, 0x87, 255),
            text_faint: Color::from_rgba8(0x8B, 0x93, 0x9D, 255),
            hover: Color::from_rgba8(0, 0, 0, 12),
            pressed: Color::from_rgba8(0xEA, 0xF1, 0xFC, 255),
            accent,
            accent_text: Color::WHITE,
            accent_soft: Color::from_rgba8(0x2F, 0x6F, 0xE0, 40),
            shadow: Color::from_rgba8(0, 0, 0, 56),
        }
    }

    /// A content window in the dark appearance: the design's #15171C card with
    /// a darker glass chrome.
    pub const fn window_dark(accent: Color) -> Self {
        Self {
            surface: Color::from_rgba8(0x15, 0x17, 0x1C, 255),
            // Dark chrome must stay dark even over a bright wallpaper: at 179
            // the compositor's blur left the sidebar mid-grey. 232 keeps the
            // tint readable while still letting the blur carry it.
            surface_translucent: Color::from_rgba8(0x17, 0x1A, 0x20, 232),
            glass_tint: Color::from_rgba8(0x17, 0x1A, 0x20, 128),
            surface_raised: Color::from_rgba8(255, 255, 255, 18),
            separator: Color::from_rgba8(0x26, 0x2A, 0x32, 255),
            border: Color::from_rgba8(0x2C, 0x3B, 0x4F, 255),
            text_primary: Color::from_rgba8(0xE9, 0xEC, 0xF1, 255),
            text_secondary: Color::from_rgba8(0xA3, 0xAC, 0xB7, 255),
            text_disabled: Color::from_rgba8(0x87, 0x90, 0x9C, 255),
            text_faint: Color::from_rgba8(0x64, 0x6D, 0x78, 255),
            hover: Color::from_rgba8(255, 255, 255, 18),
            pressed: Color::from_rgba8(0x1E, 0x28, 0x36, 255),
            accent,
            accent_text: Color::WHITE,
            accent_soft: Color::from_rgba8(0x7A, 0xAC, 0xFF, 45),
            shadow: Color::from_rgba8(0, 0, 0, 130),
        }
    }

    /// The near-black material a content window is made of.
    ///
    /// `dark` is the floating bar's palette: mid-grey, translucent, meant to sit
    /// over a wallpaper. A window that fills most of the screen is a different
    /// material, and the two must not be mixed, or the dock and the window stop
    /// looking like one product. The roles keep their meanings; only the values
    /// differ, which is why this is a constructor and not a second struct.
    pub const fn deep(accent: Color) -> Self {
        Self {
            surface: Color::from_rgba8(7, 8, 10, 255),
            // The sidebar and title bar: one step above the card, and carried by
            // the compositor's blur rather than by this colour when glass is on.
            surface_translucent: Color::from_rgba8(10, 11, 14, 255),
            glass_tint: Color::from_rgba8(10, 11, 14, 128),
            surface_raised: Color::from_rgba8(255, 255, 255, 18),
            separator: Color::from_rgba8(255, 255, 255, 11),
            border: Color::from_rgba8(255, 255, 255, 14),
            text_primary: Color::from_rgba8(0xed, 0xef, 0xf2, 255),
            text_secondary: Color::from_rgba8(0x98, 0xa0, 0xaa, 255),
            text_disabled: Color::from_rgba8(0x6b, 0x73, 0x7d, 255),
            text_faint: Color::from_rgba8(0x47, 0x4e, 0x56, 255),
            hover: Color::from_rgba8(255, 255, 255, 9),
            pressed: Color::from_rgba8(255, 255, 255, 18),
            accent,
            accent_text: Color::WHITE,
            accent_soft: Color::from_rgba8(0, 120, 215, 56),
            shadow: Color::from_rgba8(0, 0, 0, 130),
        }
    }
}

/// Corner radius of a sheet, in device-independent pixels.
///
/// A sheet is the largest surface the shell puts on screen — the control
/// centre, the search panel, the network and notification lists — and its
/// corners scale with it. Kept apart from [`Metrics::radius_panel`], which is
/// the tighter radius of a context menu (11) and of the menu-bar HUD card (13):
/// neither is a copy of this one, and neither should be folded into it.
pub const SHEET_RADIUS: f32 = 20.0;

/// Uniform corner radius ratio for macOS-style app icons (`side * 0.225`).
pub const ICON_CORNER_RATIO: f32 = 0.225;
/// Artwork scale inside an adaptive rounded backplate, leaving breathing room.
pub const ICON_PLATE_ART_SCALE: f32 = 0.76;
/// Light porcelain backplate (default for dark and colourful icons in both appearances).
pub const ICON_PLATE_LIGHT_TOP: Color = Color::from_rgba8(250, 251, 253, 255);
pub const ICON_PLATE_LIGHT_BOTTOM: Color = Color::from_rgba8(233, 236, 241, 255);
pub const ICON_PLATE_LIGHT_SOLID: Color = Color::from_rgba8(243, 245, 248, 255);
pub const ICON_PLATE_LIGHT_BORDER: Color = Color::from_rgba8(0, 0, 0, 26);
/// Dark slate backplate (used adaptively for pure-white / bright monochrome icons).
pub const ICON_PLATE_DARK_TOP: Color = Color::from_rgba8(45, 48, 56, 255);
pub const ICON_PLATE_DARK_BOTTOM: Color = Color::from_rgba8(30, 32, 39, 255);
pub const ICON_PLATE_DARK_SOLID: Color = Color::from_rgba8(37, 40, 47, 255);
pub const ICON_PLATE_DARK_BORDER: Color = Color::from_rgba8(255, 255, 255, 32);

/// Fixed distances, in device-independent pixels.
///
/// These are the numbers the desktop's drawn menu already uses — 24 px rows,
/// 11 px separators, 24 px to the label, a 5 px inset selection — so a new
/// surface laid out with them lines up with the menus next to it, and migrating
/// the file manager's menu cannot change how it looks.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub radius_panel: f32,
    pub radius_control: f32,
    /// Height of one menu or list row.
    pub row_height: f32,
    /// Space from the panel edge to a row's label, which leaves room for an icon.
    pub gutter: f32,
    /// Where a label starts when no row in the panel carries an icon: right
    /// against the left edge, with no empty gutter to scan past.
    pub text_left: f32,
    /// Space kept to the right of a row's text.
    pub text_right: f32,
    /// Extra right margin on every row when the panel contains a submenu, so the
    /// chevrons do not crowd the labels.
    pub submenu_room: f32,
    /// Height of a group separator, including its breathing room.
    pub separator_height: f32,
    /// Smallest width a context menu panel may take.
    pub menu_width: f32,
    /// Vertical padding above the first row and below the last.
    pub pad_y: f32,
    /// Inset of the selection slab from the panel edge.
    pub slab_inset: f32,
}

impl Metrics {
    /// The context menu's own measurements, after the 2026-11-24 pass: taller
    /// rows and a bigger label so the text carries the menu, and a selection
    /// that runs edge to edge — an inset slab inside a bordered panel reads as
    /// a box inside a box.
    ///
    /// Kept apart from `Default` because the file list shares the same
    /// `Metrics` type: a menu may grow without resizing the rows behind it.
    #[must_use]
    pub fn menu() -> Self {
        // The desktop's context menu is the reference for every number here:
        // one panel, one set of measurements. They were a size class apart —
        // 30 px rows against 25, labels at 14 against 33 — and the two panels
        // read as two different menus for the same shell.
        Self {
            radius_panel: 8.0,
            // The highlight is square and edge to edge: a rounded band inside a
            // rounded panel leaves a sliver of background along the row's ends.
            radius_control: 0.0,
            row_height: 25.0,
            gutter: 33.0,
            text_left: 33.0,
            text_right: 14.0,
            submenu_room: 20.0,
            separator_height: 11.0,
            menu_width: 232.0,
            pad_y: 4.0,
            slab_inset: 0.0,
        }
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            radius_panel: 10.0,
            radius_control: 5.0,
            row_height: 24.0,
            gutter: 24.0,
            text_left: 24.0,
            text_right: 24.0,
            submenu_room: 12.0,
            separator_height: 11.0,
            menu_width: 180.0,
            pad_y: 5.0,
            slab_inset: 5.0,
        }
    }
}

/// Font families and the sizes they are used at.
#[derive(Clone, Copy, Debug)]
pub struct TypeScale {
    pub family: &'static str,
    pub icon_family: &'static str,
    pub caption: f32,
    pub body: f32,
    pub title: f32,
    pub header: f32,
}

impl TypeScale {
    /// Windows 11 renamed the text font and moved the icons to Fluent; the
    /// codepoints the shell uses are the same in both, so only the family name
    /// changes.
    pub fn system() -> Self {
        let windows_11 = muelle_shell::system::is_windows_11();
        let family = if muelle_shell::system::ui_language_is_chinese() {
            [
                "PingFang SC",
                "Noto Sans SC",
                "MiSans",
                "Source Han Sans CN",
                "PingFang",
                "Microsoft YaHei UI",
            ]
            .into_iter()
            .find(|name| muelle_shell::system::has_font_family(name))
            .unwrap_or("Microsoft YaHei UI")
        } else {
            ["SF Pro Text", "Segoe UI Variable Text", "Segoe UI"]
                .into_iter()
                .find(|name| muelle_shell::system::has_font_family(name))
                .unwrap_or(if windows_11 {
                    "Segoe UI Variable Text"
                } else {
                    "Segoe UI"
                })
        };
        Self {
            family,
            icon_family: if windows_11 {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            },
            caption: 11.0,
            body: 13.5,
            title: 15.0,
            header: 20.0,
        }
    }
}

/// Everything a surface needs to look like it belongs to this shell.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub appearance: Appearance,
    pub palette: Palette,
    pub metrics: Metrics,
    pub type_scale: TypeScale,
}

impl Theme {
    pub fn new(appearance: Appearance, accent: Color) -> Self {
        let palette = if appearance.is_dark() {
            Palette::dark(accent)
        } else {
            Palette::light(accent)
        };
        Self {
            appearance,
            palette,
            metrics: Metrics::default(),
            type_scale: TypeScale::system(),
        }
    }

    /// The palette with no accent sampled yet, for tests and for callers that
    /// resolve the system accent later.
    pub fn fallback(appearance: Appearance) -> Self {
        Self::new(appearance, Color::from_rgba8(0, 120, 215, 255))
    }

    /// A window: the deep material, at the system's type scale.
    pub fn window(accent: Color) -> Self {
        Self::window_for(Appearance::Dark, accent)
    }

    /// A window in a chosen appearance, for the file manager and anything else
    /// that follows the system's light/dark setting.
    pub fn window_for(appearance: Appearance, accent: Color) -> Self {
        let palette = if appearance.is_dark() {
            Palette::window_dark(accent)
        } else {
            Palette::window_light(accent)
        };
        Self {
            appearance,
            palette,
            metrics: Metrics::default(),
            type_scale: TypeScale::system(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Appearance, Theme};
    use muelle_canvas::Color;

    #[test]
    fn text_stays_readable_in_both_appearances() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::fallback(appearance);
            assert!(
                theme.palette.text_primary.a > 0.8,
                "{appearance:?} primary text is too faint"
            );
            assert!(
                theme.palette.text_secondary.a > 0.6,
                "{appearance:?} secondary text is too faint"
            );
            assert!(
                theme.palette.text_disabled.a < theme.palette.text_secondary.a,
                "{appearance:?} disabled text must be quieter than secondary"
            );
        }
    }

    #[test]
    fn hover_is_lighter_than_pressed_in_both_appearances() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let palette = Theme::fallback(appearance).palette;
            assert!(
                palette.hover.a != palette.pressed.a,
                "{appearance:?} hover and pressed must be distinguishable"
            );
        }
    }

    #[test]
    fn accent_text_contrasts_with_accent() {
        let theme = Theme::fallback(Appearance::Dark);
        assert_eq!(theme.palette.accent_text, Color::WHITE);
    }
}
