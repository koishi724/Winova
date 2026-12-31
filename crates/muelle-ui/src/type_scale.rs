//! The type ladder: every font size a Winova surface draws with.
//!
//! Written down because the panels had drifted: before this module the shell
//! used twenty-one different sizes between 9.5 and 46 px, and the same idea —
//! "the name under an icon" — was 13.0 on the desktop and 12.5 in the launcher.
//! A reader could not tell a deliberate difference from an accident.
//!
//! Two of the rungs are not ours to invent: [`CAPTION`] and [`BODY`] are the
//! values [`crate::TypeScale::system`] already hands to the file window and the
//! list and menu painters, so the shell and those surfaces agree by
//! construction rather than by both sides quoting the same number twice.
//!
//! It lives here rather than in the shell because the file window draws text of
//! its own, and a second copy of the ladder would drift exactly the way the
//! first one did.
//!
//! The rules:
//!
//! - A new surface picks a rung. It does not write a number.
//! - A rung that does not fit means the rung is wrong — say so in
//!   `docs/type-scale.html` and change it here, once.
//! - The `HERO_*` values are not rungs. They are one-off display sizes (the
//!   launcher's edge cue, a preview's oversized glyph) and they are allowed to
//!   differ from each other. Do not "tidy" them into the ladder.
//! - Widgets do not appear here. They size text as a ratio of the card's side
//!   (see `widgets::card`), because a widget is resizable and a panel is not.

/// Timestamps, provenance, the smallest secondary line in a dense row.
pub const MICRO: f32 = 10.5;

/// Secondary labels, status lines, subtitles. Equals the theme's `caption`.
pub const CAPTION: f32 = 11.0;

/// Row titles, group headings, chips, list item names.
pub const LABEL: f32 = 12.5;

/// Body text, application names, what the menu bar writes. Equals the theme's
/// `body`.
pub const BODY: f32 = 13.5;

/// Menu items and settings labels: one step above body on purpose, because a
/// menu is read at a glance and the panel behind it is blurry.
pub const STRONG: f32 = 14.5;

/// Panel titles.
pub const TITLE: f32 = 16.0;

/// Big numbers — volume, usage percent, the search field's own text.
pub const NUMBER: f32 = 19.0;

/// The launcher's edge-turn arrow. A display size, not a rung.
pub const HERO_CUE: f32 = 22.0;

/// A preview's oversized figure.
pub const HERO_NUMBER: f32 = 26.0;

/// A result row's leading glyph.
pub const HERO_ICON: f32 = 38.0;

/// A preview's oversized symbol.
pub const HERO_ART: f32 = 46.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// The two shared rungs have to keep matching the theme, or the shell and
    /// the file window start drifting again and nobody notices.
    #[test]
    fn the_shared_rungs_match_the_theme() {
        let scale = crate::TypeScale::system();
        assert_eq!(CAPTION, scale.caption);
        assert_eq!(BODY, scale.body);
    }

    /// A ladder only works if it is in order. A stray edit that makes `LABEL`
    /// bigger than `BODY` would be invisible in code review.
    #[test]
    fn the_rungs_ascend() {
        let rungs = [MICRO, CAPTION, LABEL, BODY, STRONG, TITLE, NUMBER];
        for pair in rungs.windows(2) {
            assert!(pair[0] < pair[1], "{pair:?}");
        }
        for hero in [HERO_CUE, HERO_NUMBER, HERO_ICON, HERO_ART] {
            assert!(hero > NUMBER);
        }
    }
}
