//! The calendar: this month, one square, today marked.
//!
//! Nothing to configure: it asks the system clock for the month and paints the
//! grid the way the sheet's plates are built — one accent, everything else ink
//! and half-ink. It repaints when the date changes, not on a timer.

use anyhow::Result;
use chrono::{Datelike, NaiveDate};
use muelle_canvas::{Align, D2d, Paint, Rect, Weight};

use super::{
    card::{self, cjk, style},
    Look,
};

pub struct Calendar {
    year: i32,
    month: u32,
    today: u32,
}

impl Calendar {
    pub fn new() -> Self {
        let (year, month, day, _, _, _) = muelle_shell::system::display_parts();
        Self {
            year,
            month,
            today: day,
        }
    }

    /// `true` when the day rolled over while the shell was up.
    pub fn tick(&mut self, _look: &Look) -> bool {
        let (year, month, day, _, _, _) = muelle_shell::system::display_parts();
        if self.year == year && self.month == month && self.today == day {
            return false;
        }
        self.year = year;
        self.month = month;
        self.today = day;
        true
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        card::plate(canvas, look)?;
        let side = look.side;
        let left = side * 0.088;
        let right = side * 0.088;
        let inside = side - left - right;

        canvas.text(
            &format!("{}月", self.month),
            Rect::new(left, side * 0.045, inside * 0.6, side * 0.12),
            &cjk(side * 0.085, Weight::Semibold),
            &Paint::solid(look.ink()),
        )?;
        canvas.text(
            &self.year.to_string(),
            Rect::new(left + inside * 0.4, side * 0.055, inside * 0.6, side * 0.11),
            &style(side * 0.052, Weight::Medium).align(Align::Right),
            &Paint::solid(look.sub()),
        )?;

        let column = inside / 7.0;
        let header = side * 0.055;
        const WEEK: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
        for (index, name) in WEEK.iter().enumerate() {
            canvas.text(
                name,
                Rect::new(left + column * index as f32, side * 0.205, column, header),
                &card::cjk(side * 0.048, Weight::Medium).align(Align::Center),
                &Paint::solid(look.faint()),
            )?;
        }

        let Some(first) = NaiveDate::from_ymd_opt(self.year, self.month, 1) else {
            return Ok(());
        };
        let lead = first.weekday().num_days_from_monday() as i32;
        let days = days_in_month(self.year, self.month);
        let pitch = side * 0.108;
        let top = side * 0.263;
        let size = side * 0.058;
        for day in 1..=days {
            let slot = lead + day as i32 - 1;
            let (col, row) = (slot % 7, slot / 7);
            if row > 5 {
                break;
            }
            let cx = left + column * (col as f32 + 0.5);
            let cy = top + pitch * (row as f32 + 0.5);
            let today = day == self.today;
            if today {
                card::disc(canvas, cx, cy, side * 0.042, look.accent())?;
            }
            card::centered(
                canvas,
                &day.to_string(),
                Rect::new(cx - column / 2.0, cy - pitch / 2.0, column, pitch),
                &style(size, if today { Weight::Semibold } else { Weight::Regular }),
                if today {
                    card::rgba(255, 255, 255, 255)
                } else if col >= 5 {
                    look.sub()
                } else {
                    look.ink()
                },
            )?;
        }
        Ok(())
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 { 1 } else { month + 1 };
    let year = if month == 12 { year + 1 } else { year };
    let first = NaiveDate::from_ymd_opt(year, next, 1);
    let previous = NaiveDate::from_ymd_opt(year, month, 1);
    match (first, previous) {
        (Some(first), Some(previous)) => (first - previous).num_days() as u32,
        _ => 30,
    }
}
