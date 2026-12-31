//! The player card: whatever the system's media session is playing.
//!
//! Text and controls come from the same SMTC watch the HUD uses, so the card
//! shows the track the volume keys would pause. Presses land on three hit
//! boxes; a press that moves is a drag, and the host takes over before the
//! card ever sees it.

use anyhow::Result;
use muelle_canvas::{Align, D2d, Paint, Rect, Weight};
use windows::Win32::Foundation::{HWND, WPARAM};

use super::{
    card::{self, style},
    Look,
};
use crate::media::{self, Control, Track};

/// Posted by the media worker when the session, the track or the state moved.
pub const MEDIA_CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 81;

/// The eighth note from `sample/note.svg`, in the 24-unit box every glyph in the
/// shell is authored in. The artwork's own view box was 589.18x860.47 with the
/// outline translated by (-236.58, -86.1); the path below is that outline with
/// the translation folded in and the whole shape scaled by 24/860.47 so it
/// stands upright in the box, centred. Nothing else is changed: one contour,
/// head stem and flag as the designer drew them.
const NOTE: &str = concat!(
    "M 20.195 6.058 C 20.086 5.127 19.569 4.227 18.863 3.588 ",
    "C 17.671 2.509 16.182 2.158 14.672 1.781 ",
    "C 13.88 1.582 13.059 1.238 12.627 0.544 ",
    "C 12.49 0.323 12.359 0.045 12.102 0.004 ",
    "C 11.902 -0.027 11.707 0.116 11.613 0.294 ",
    "C 11.518 0.472 11.501 0.681 11.486 0.883 ",
    "C 11.141 5.519 11.05 10.177 10.874 14.821 ",
    "C 10.844 15.637 10.773 16.544 10.175 17.1 ",
    "C 9.71 17.532 9.031 17.641 8.396 17.632 ",
    "C 7.761 17.623 7.124 17.517 6.495 17.601 ",
    "C 5.55 17.735 4.714 18.284 4.214 19.097 ",
    "C 2.815 21.413 5.066 23.7 7.361 23.971 ",
    "C 8.846 24.147 10.402 23.519 11.35 22.362 ",
    "C 12.222 21.297 12.471 19.948 12.265 18.615 ",
    "C 12.025 17.065 12.224 15.347 12.251 13.769 ",
    "C 12.311 10.287 12.406 6.804 12.406 3.32 ",
    "C 12.419 2.769 12.791 2.344 13.367 2.435 ",
    "C 14.304 2.581 15.089 3.35 15.384 4.19 ",
    "C 15.765 5.277 16.23 6.369 17.034 7.215 ",
    "C 17.575 7.785 18.591 8.729 19.421 8.214 ",
    "C 19.792 7.983 20.016 7.57 20.127 7.147 ",
    "C 20.217 6.791 20.24 6.422 20.195 6.058 Z",
);

pub struct Music {
    watch: Option<media::Watch>,
    track: Option<Track>,
    key: Option<(u64, bool, bool, bool, bool, String, String)>,
}

impl Music {
    pub fn new(hwnd: HWND) -> Self {
        // `WINOVA_MEDIA_NONE` holds the card on its empty state, which is the
        // only way to see the placeholder without stopping whatever is playing.
        let watch = if std::env::var_os("WINOVA_MEDIA_NONE").is_some() {
            None
        } else {
            media::Watch::start(hwnd, MEDIA_CHANGED)
        };
        let track = watch.as_ref().and_then(media::Watch::snapshot);
        Self {
            watch,
            track,
            key: None,
        }
    }

    pub fn tick(&mut self) -> bool {
        let fresh = self.watch.as_ref().and_then(media::Watch::snapshot);
        let key = fresh.as_ref().map(|track| {
            (
                track.art,
                track.playing,
                track.previous,
                track.toggle,
                track.next,
                track.title.clone(),
                track.artist.clone(),
            )
        });
        if key.as_ref() == self.key.as_ref() {
            return false;
        }
        self.key = key;
        self.track = fresh;
        true
    }

    pub fn message(&mut self, message: u32, _wparam: WPARAM) -> bool {
        if message != MEDIA_CHANGED {
            return false;
        }
        self.tick()
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        card::plate(canvas, look)?;
        let side = look.side;
        let Some(track) = self.track.as_ref() else {
            // The mark is the card's only content here, so it is drawn a shade
            // stronger than `faint`, which is tuned for things that sit beside
            // text rather than standing in for it.
            self.note(
                canvas,
                side / 2.0,
                side * 0.40,
                side * 0.36,
                look.faint().with_alpha(0.36),
            )?;
            card::centered(
                canvas,
                "没有正在播放",
                Rect::new(0.0, side * 0.62, side, side * 0.10),
                &card::cjk(side * 0.062, Weight::Medium),
                look.sub(),
            )?;
            return Ok(());
        };

        let cover = side * 0.48;
        let left = (side - cover) / 2.0;
        let top = side * 0.05;
        let image = self
            .watch
            .as_ref()
            .and_then(|watch| watch.artwork(track.art));
        match image {
            Some(image) => {
                let bitmap = canvas.bitmap(&image.bgra, image.width, image.height)?;
                // The cover is square and the plate is not: the picture gets
                // the card's own corner, cut with a layer rather than a rect.
                let box_ = Rect::new(left, top, cover, cover);
                let mut builder = canvas.path()?;
                builder.rounded_rect(box_, side * 0.055);
                let mask = builder.build()?;
                canvas.push_mask(&mask, box_, 1.0)?;
                canvas.draw_bitmap(&bitmap, box_, 1.0)?;
                canvas.pop_mask();
            }
            None => {
                canvas.fill_rounded(
                    Rect::new(left, top, cover, cover),
                    muelle_canvas::Radius::circular(side * 0.06),
                    &Paint::solid(if look.dark {
                        card::rgba(255, 255, 255, 16)
                    } else {
                        card::rgba(14, 15, 18, 10)
                    }),
                )?;
                self.note(
                    canvas,
                    side / 2.0,
                    top + cover / 2.0,
                    cover * 0.56,
                    look.faint().with_alpha(0.38),
                )?;
            }
        }

        canvas.text(
            &track.title,
            Rect::new(side * 0.07, side * 0.585, side * 0.86, side * 0.09),
            &style(side * 0.062, Weight::Semibold).align(Align::Center),
            &Paint::solid(look.ink()),
        )?;
        canvas.text(
            &track.artist,
            Rect::new(side * 0.07, side * 0.665, side * 0.86, side * 0.08),
            &style(side * 0.048, Weight::Regular).align(Align::Center),
            &Paint::solid(look.sub()),
        )?;

        let y = side * 0.845;
        let step = side * 0.20;
        let buttons = [
            (side / 2.0 - step, Button::Previous),
            (side / 2.0, Button::Toggle),
            (side / 2.0 + step, Button::Next),
        ];
        for (cx, button) in buttons {
            let enabled = match button {
                Button::Previous => track.previous,
                Button::Toggle => track.toggle,
                Button::Next => track.next,
            };
            let ink = if enabled { look.ink() } else { look.faint() };
            let size = side * 0.052;
            match button {
                Button::Previous => {
                    triangle(canvas, cx + size * 0.12, y, size, -1.0, ink)?;
                    canvas.line(
                        (cx - size * 0.5, y - size * 0.55),
                        (cx - size * 0.5, y + size * 0.55),
                        &Paint::solid(ink),
                        size * 0.16,
                    )?;
                }
                Button::Toggle if track.playing => {
                    for offset in [-0.32f32, 0.32] {
                        canvas.fill_rounded(
                            Rect::new(
                                cx + size * offset - size * 0.12,
                                y - size * 0.55,
                                size * 0.24,
                                size * 1.1,
                            ),
                            muelle_canvas::Radius::circular(size * 0.06),
                            &Paint::solid(ink),
                        )?;
                    }
                }
                Button::Toggle => triangle(canvas, cx, y, size, 1.0, ink)?,
                Button::Next => {
                    triangle(canvas, cx - size * 0.12, y, size, 1.0, ink)?;
                    canvas.line(
                        (cx + size * 0.5, y - size * 0.55),
                        (cx + size * 0.5, y + size * 0.55),
                        &Paint::solid(ink),
                        size * 0.16,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A press inside one of the three buttons: `true` when the card has to be
    /// redrawn, which is never — the session reports back and `tick` sees it.
    pub fn click(&mut self, x: f32, y: f32, look: &Look) -> Result<bool> {
        let side = look.side;
        if (y - side * 0.845).abs() > side * 0.10 {
            return Ok(false);
        }
        let step = side * 0.20;
        let control = if (x - (side / 2.0 - step)).abs() <= side * 0.09 {
            Control::Previous
        } else if (x - (side / 2.0 + step)).abs() <= side * 0.09 {
            Control::Next
        } else if (x - side / 2.0).abs() <= side * 0.09 {
            Control::PlayPause
        } else {
            return Ok(false);
        };
        if let (Some(watch), Some(track)) = (self.watch.as_ref(), self.track.as_ref()) {
            watch.send(track, control);
        }
        Ok(false)
    }

    /// The placeholder mark, drawn from the shell's own artwork
    /// (`sample/note.svg`): one closed outline, so it is a single fill at any
    /// size instead of three primitives that have to be spaced by hand.
    /// `height` is the mark's tall side; the outline is narrower than it is tall
    /// and sits centred in the square it is given.
    fn note(
        &self,
        canvas: &D2d,
        cx: f32,
        cy: f32,
        height: f32,
        color: muelle_canvas::Color,
    ) -> Result<()> {
        let shape = canvas.shape(NOTE)?;
        let box_ = Rect::new(cx - height / 2.0, cy - height / 2.0, height, height);
        canvas.fill_shape(&shape, box_, &Paint::solid(color))
    }
}

#[derive(Clone, Copy)]
enum Button {
    Previous,
    Toggle,
    Next,
}

fn triangle(canvas: &D2d, cx: f32, cy: f32, size: f32, direction: f32, color: muelle_canvas::Color) -> Result<()> {
    let points = [
        (cx - size * 0.42 * direction, cy - size * 0.58),
        (cx + size * 0.52 * direction, cy),
        (cx - size * 0.42 * direction, cy + size * 0.58),
    ];
    canvas.fill_polygon(&points, &Paint::solid(color))
}
