//! The occupancy card: three ring gauges and three coloured rows.
//!
//! The sheet's card, kept to its ratios: the rings take the upper half, their
//! outer diameter a little over 41 % of the square, and the three rows of text
//! sit below them in their own metric's colour. The track under each arc is the
//! same hue, darkened, so the ring reads as a gauge even in a glance.
//!
//! Storage is read/write time, not free space: the card answers "is the disk
//! busy", which is what a machine's occupancy means here.

use anyhow::Result;
use muelle_canvas::{D2d, Paint, Rect, Weight};
use muelle_shell::resources::{Sampler, Totals};

use super::{
    card::{self, rgb, style},
    Look,
};

/// One row's hue: the arc is the brightest version, the track the same colour
/// sunk into the plate, the text the shade that reads best on white.
struct Metric {
    arc: muelle_canvas::Color,
    track: muelle_canvas::Color,
    ink: muelle_canvas::Color,
}

const METRICS: [Metric; 3] = [
    // CPU
    Metric {
        arc: rgb(0xFF, 0x2A, 0x6D),
        track: rgb(0x7A, 0x1C, 0x36),
        ink: rgb(0xE1, 0x2C, 0x64),
    },
    // RAM
    Metric {
        arc: rgb(0x92, 0xE8, 0x00),
        track: rgb(0x2F, 0x6B, 0x0C),
        ink: rgb(0x63, 0xAC, 0x00),
    },
    // Storage activity
    Metric {
        arc: rgb(0x14, 0xA0, 0xDC),
        track: rgb(0x11, 0x4E, 0x70),
        ink: rgb(0x2B, 0x9F, 0xD4),
    },
];

pub struct Occupancy {
    sampler: Sampler,
    totals: Totals,
    key: Option<(i32, i32, i32, &'static str)>,
}

impl Occupancy {
    pub fn new() -> Self {
        let mut sampler = Sampler::new();
        let totals = sampler.sample();
        Self {
            sampler,
            totals,
            key: None,
        }
    }

    pub fn tick(&mut self) -> bool {
        self.totals = self.sampler.sample();
        let key = (
            percent(self.totals.cpu),
            self.totals.ram.round() as i32,
            percent(self.totals.disk_busy),
            self.totals.disk_label,
        );
        if self.key == Some(key) {
            return false;
        }
        self.key = Some(key);
        true
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        card::plate(canvas, look)?;
        let side = look.side;
        let middle = side * 0.305;
        let width = side * 0.041;
        // Two pixels of plate between the rings was narrow enough that the
        // antialiased edges of both neighbours met inside the gap: the mixed
        // edge colours read as a dark outline, and the seams along the rings
        // looked like jaggies. There has to be plate in there, not a blend.
        let gap = side * 0.0145;
        let outer = side * 0.2075 - width / 2.0;
        // The rings sit against the left edge, a touch outside the text: the
        // sheet puts them there rather than in the middle of the plate.
        let center = side * 0.064 + side * 0.2075;

        let values = [
            percent(self.totals.cpu) as f32,
            self.totals.ram.round(),
            percent(self.totals.disk_busy) as f32,
        ];
        for (index, metric) in METRICS.iter().enumerate() {
            let radius = outer - index as f32 * (width + gap);
            card::gauge(
                canvas,
                center,
                middle,
                radius,
                width,
                values[index],
                metric.track,
                metric.arc,
            )?;
        }

        // One run per row, in the metric's colour: on this card the colour is
        // the label.
        let labels = ["CPU", "RAM", self.totals.disk_label];
        let em = side * 0.094;
        let pitch = side * 0.102;
        let mut center_y = side * 0.641;
        for (index, label) in labels.iter().enumerate() {
            let value = format!("{label} {}%", percent(Some(values[index])));
            let ink = if look.dark {
                METRICS[index].arc
            } else {
                METRICS[index].ink
            };
            canvas.text(
                &value,
                Rect::new(
                    side * 0.093,
                    center_y - pitch / 2.0,
                    look.width - side * 0.186,
                    pitch,
                ),
                &style(em, Weight::Semibold),
                &Paint::solid(ink),
            )?;
            center_y += pitch;
        }
        Ok(())
    }
}

fn percent(value: Option<f32>) -> i32 {
    value.map_or(0, |value| value.round().clamp(0.0, 100.0) as i32)
}
