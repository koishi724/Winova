//! The clock: one dial, sized to the square, with no plate behind it.
//!
//! A circle is the card. It repaints once a minute — a minute hand that jumps
//! is what a clock on a wall does, and a card redrawing sixty times a second
//! for a hand nobody watches is a card that spins a fan up. The date is in the
//! menu bar already, so the dial carries only the time.

use anyhow::Result;
use muelle_canvas::{D2d, Paint, Rect, Weight};

use super::{
    card::{self, TAU, style},
    Look,
};

pub struct Clock {
    hour: u32,
    minute: u32,
    key: Option<(u32, u32)>,
}

impl Clock {
    pub fn new() -> Self {
        let (_, _, _, hour, minute, _) = muelle_shell::system::display_parts();
        Self {
            hour,
            minute,
            key: None,
        }
    }

    pub fn tick(&mut self) -> bool {
        let (_, _, _, hour, minute, _) = muelle_shell::system::display_parts();
        if self.key == Some((hour, minute)) {
            return false;
        }
        self.hour = hour;
        self.minute = minute;
        self.key = Some((self.hour, self.minute));
        true
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        let side = look.side;
        // The circle fills the square: the sheet's unit is the dial's box.
        let (cx, cy) = (side / 2.0, side / 2.0);
        let r = side * 0.485;
        card::disc(canvas, cx, cy, r, look.face())?;

        // A dial reads by its marks, not by their length. The hour marks are
        // short, which is what leaves the numbers the room to be big; the four
        // the eye looks for first carry the accent. The quarter marks between
        // them are only a hint, so they are drawn in a faded ink.
        let tick_width = (2.2f32).max(r * 0.030);
        let faint = Paint::faded(look.ink(), 0.32);
        let (outer, inner) = (r * 0.93, r * 0.865);
        for step in 0..60 {
            let angle = step as f32 * TAU / 60.0;
            let (sin, cos) = angle.sin_cos();
            let point = |radius: f32| (cx + radius * sin, cy - radius * cos);
            if step % 5 == 0 {
                let key = (step / 5) % 3 == 0;
                canvas.line_round(
                    point(outer),
                    point(inner),
                    &Paint::solid(if key { look.accent() } else { look.ink() }),
                    if key { tick_width * 1.4 } else { tick_width },
                )?;
            } else {
                canvas.line_round(point(outer), point(r * 0.905), &faint, tick_width * 0.55)?;
            }
        }

        let number_radius = r * 0.66;
        let size = (r * 0.185).max(8.0);
        for hour in 1..=12 {
            let angle = hour as f32 * TAU / 12.0;
            let (sin, cos) = angle.sin_cos();
            let key = matches!(hour, 12 | 3 | 6 | 9);
            let box_size = size * 2.2;
            card::centered(
                canvas,
                &hour.to_string(),
                Rect::new(
                    cx + number_radius * sin - box_size / 2.0,
                    cy - number_radius * cos - box_size / 2.0,
                    box_size,
                    box_size,
                ),
                &style(size, if key { Weight::Semibold } else { Weight::Regular }),
                look.ink(),
            )?;
        }

        // Both hands in the dial's own ink. A red hour hand made the time read
        // as an alarm, and it fought the accent on the key marks.
        let hand = Paint::solid(look.ink());
        let hour_angle = (self.hour % 12) as f32 * 30.0 + self.minute as f32 * 0.5;
        let (hour_sin, hour_cos) = (hour_angle * std::f32::consts::PI / 180.0).sin_cos();
        canvas.line_round(
            (cx, cy),
            (cx + r * 0.38 * hour_sin, cy - r * 0.38 * hour_cos),
            &hand,
            (3.6f32).max(r * 0.075),
        )?;
        let minute_angle = self.minute as f32 * 6.0;
        let (minute_sin, minute_cos) = (minute_angle * std::f32::consts::PI / 180.0).sin_cos();
        canvas.line_round(
            (cx, cy),
            (cx + r * 0.56 * minute_sin, cy - r * 0.56 * minute_cos),
            &hand,
            (2.0f32).max(r * 0.042),
        )?;
        card::disc(canvas, cx, cy, (2.6f32).max(r * 0.05), look.ink())?;
        Ok(())
    }
}
