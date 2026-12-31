//! Apple-style Screen Time card: used both as a 2×2 desktop widget and as a
//! 4×2 wide card inside Control Center.

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Radius, Rect, Weight};

use super::{Look, card};
use crate::screen_time::{self, ScreenTimeSnapshot};

const BAR_COLORS: [Color; 4] = [
    card::rgb(52, 132, 245),  // Blue
    card::rgb(42, 188, 198),  // Teal
    card::rgb(245, 148, 42),  // Amber
    card::rgb(162, 108, 240), // Purple
];

pub struct ScreenTime {
    last_total: u64,
    last_apps: usize,
}

impl ScreenTime {
    pub fn new() -> Self {
        Self {
            last_total: u64::MAX,
            last_apps: usize::MAX,
        }
    }

    pub fn tick(&mut self) -> bool {
        let snap = screen_time::snapshot();
        let changed = snap.today_secs != self.last_total || snap.apps.len() != self.last_apps;
        if changed {
            self.last_total = snap.today_secs;
            self.last_apps = snap.apps.len();
        }
        changed
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        let snap = screen_time::snapshot();
        paint_card_at(canvas, look, 0.0, 0.0, false, &snap, true)
    }
}

/// Shared painter for desktop square cards (`wide = false`), Control Center
/// wide cards (`wide = true, draw_plate = false`), and Widget Gallery previews
/// (`ox, oy` non-zero).
pub fn paint_card_at(
    canvas: &D2d,
    look: &Look,
    ox: f32,
    oy: f32,
    wide: bool,
    snap: &ScreenTimeSnapshot,
    draw_plate: bool,
) -> Result<()> {
    if draw_plate {
        card::plate_in(canvas, look, ox, oy)?;
    }
    let (w, h) = (look.width, look.side);
    let pad = (h * 0.085).clamp(8.0, 14.0);
    let ink = look.ink();
    let sub = look.sub();

    // Header row: "屏幕使用时间" + delta vs yesterday
    let cap_size = (h * 0.072).clamp(8.5, 11.5);
    let header_y = oy + pad * 0.80;
    canvas.text(
        "屏幕使用时间",
        Rect::new(ox + pad, header_y, w - pad * 2.0, cap_size * 1.4),
        &card::cjk(cap_size, Weight::Medium),
        &Paint::solid(sub),
    )?;

    if snap.yesterday_secs > 0 {
        let diff = snap.today_secs as f64 - snap.yesterday_secs as f64;
        let pct = (diff / snap.yesterday_secs as f64 * 100.0).round() as i64;
        let delta = if pct >= 0 {
            format!("较昨日 +{pct}%")
        } else {
            format!("较昨日 {pct}%")
        };
        let d_size = (h * 0.062).clamp(8.0, 10.5);
        canvas.text(
            &delta,
            Rect::new(ox + pad, header_y, w - pad * 2.0, cap_size * 1.4),
            &card::cjk(d_size, Weight::Regular).align(Align::Right),
            &Paint::solid(sub),
        )?;
    }

    // Hero total duration
    let total_text = screen_time::format_duration(snap.today_secs);
    let total_size = if wide {
        (h * 0.135).clamp(15.0, 20.0)
    } else {
        (h * 0.130).clamp(11.5, 19.0)
    };
    let total_y = header_y + cap_size * 1.35;
    canvas.text(
        &total_text,
        Rect::new(ox + pad, total_y, w - pad * 2.0, total_size * 1.30),
        &card::cjk(total_size, Weight::Bold),
        &Paint::solid(ink),
    )?;

    // 24-hour activity sparkbar
    let chart_top = total_y + total_size * 1.42;
    let chart_h = if wide { h * 0.21 } else { h * 0.16 };
    let chart_w = (w - pad * 2.0).max(16.0);
    let max_bar = snap.hourly_secs.iter().copied().max().unwrap_or(0).max(60) as f32;
    let slot = chart_w / 24.0;
    let bar_w = (slot * 0.56).clamp(1.5, 6.0);
    let track_color = look.faint();
    let bar_accent = if look.is_glass() {
        card::rgba(116, 184, 255, 235)
    } else {
        BAR_COLORS[0]
    };

    for (hour, &secs) in snap.hourly_secs.iter().enumerate() {
        let x = ox + pad + hour as f32 * slot + (slot - bar_w) / 2.0;
        let frac = (secs as f32 / max_bar).clamp(0.0, 1.0);
        let bh = (chart_h * frac).max(if secs > 0 { 3.0 } else { 2.0 });
        let y = chart_top + chart_h - bh;
        let color = if secs > 0 { bar_accent } else { track_color };
        canvas.fill_rounded(
            Rect::new(x, y, bar_w, bh),
            Radius::circular((bar_w / 2.0).min(2.0)),
            &Paint::solid(color),
        )?;
    }

    if wide {
        let tick_size = 8.5;
        let tick_y = chart_top + chart_h + 2.0;
        for (h_idx, label) in [(0, "0"), (6, "6"), (12, "12"), (18, "18")] {
            let x = ox + pad + h_idx as f32 * slot;
            canvas.text(
                label,
                Rect::new(x, tick_y, 24.0, 11.0),
                &card::style(tick_size, Weight::Regular),
                &Paint::solid(sub),
            )?;
        }
    }

    // Top apps list with clean vertical separation between text and bar
    let list_top = chart_top + chart_h + if wide { 16.0 } else { 7.0 };
    let max_rows = if wide { 3 } else if h < 110.0 { 2 } else { 3 };
    let avail_h = (oy + h - pad * 0.75 - list_top).max(16.0);
    let row_h = avail_h / max_rows as f32;
    let top_app_secs = snap.apps.first().map_or(1, |a| a.seconds.max(1)) as f32;

    if snap.apps.is_empty() {
        canvas.text(
            "切换应用后开始统计",
            Rect::new(ox + pad, list_top, chart_w, row_h),
            &card::cjk((h * 0.068).clamp(8.5, 11.0), Weight::Regular),
            &Paint::solid(sub),
        )?;
        return Ok(());
    }

    let name_size = (row_h * 0.40).clamp(8.0, 11.0);
    let dur_size = (row_h * 0.36).clamp(7.5, 10.5);
    let bar_h = (row_h * 0.14).clamp(2.0, 3.2);
    for (i, app) in snap.apps.iter().take(max_rows).enumerate() {
        let y = list_top + i as f32 * row_h;
        let color = BAR_COLORS[i % BAR_COLORS.len()];
        let dot = (row_h * 0.24).clamp(4.0, 6.0);
        let text_h = (row_h * 0.56).max(10.0);
        card::disc(canvas, ox + pad + dot / 2.0, y + text_h * 0.52, dot / 2.0, color)?;

        let dur = screen_time::format_short(app.seconds);
        let dur_w = (w * 0.22).clamp(26.0, 46.0);
        let name_x = ox + pad + dot + 5.0;
        let name_w = (ox + w - pad - dur_w - name_x - 4.0).max(16.0);
        canvas.text(
            &app.display_name,
            Rect::new(name_x, y, name_w, text_h),
            &card::cjk(name_size, Weight::Medium),
            &Paint::solid(ink),
        )?;
        canvas.text(
            &dur,
            Rect::new(ox + w - pad - dur_w, y, dur_w, text_h),
            &card::style(dur_size, Weight::Regular).align(Align::Right),
            &Paint::solid(sub),
        )?;

        let bar_y = y + text_h + (row_h - text_h - bar_h) * 0.42;
        let full_w = (ox + w - pad - name_x).max(10.0);
        canvas.fill_rounded(
            Rect::new(name_x, bar_y, full_w, bar_h),
            Radius::circular(bar_h / 2.0),
            &Paint::solid(look.faint()),
        )?;
        let fill_w = (full_w * (app.seconds as f32 / top_app_secs)).clamp(bar_h, full_w);
        canvas.fill_rounded(
            Rect::new(name_x, bar_y, fill_w, bar_h),
            Radius::circular(bar_h / 2.0),
            &Paint::solid(color),
        )?;
    }

    Ok(())
}
