//! Desktop widget adapter for an isolated third-party extension process
//! (`winova-ext`).
//!
//! Pixels arrive through named shared memory (`BGRA8` premultiplied); clicks
//! are forwarded over the Named Pipe. If the extension crashes or times out,
//! this card renders a safe placeholder with a clickable "重试" button without
//! affecting Winova's desktop or frame rate.

use std::sync::Arc;

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Radius, Rect, Weight};
use winova_ext::{ExtState, ExtensionHost, InstalledExtension};

use super::{Look, card};

pub struct ExtWidget {
    widget_id: String,
    surface_id: String,
    display_name: String,
    host: Arc<ExtensionHost>,
    last_frame_ver: u64,
    last_state: ExtState,
}

impl ExtWidget {
    pub fn new(ext: InstalledExtension, surface_id: String, look: &Look) -> Self {
        let widget_id = format!("ext:{}:{surface_id}", ext.manifest.id);
        let display_name = ext.manifest.name.clone();
        let host = crate::ext_runtime::host_for(&ext.manifest.id)
            .unwrap_or_else(|| Arc::new(ExtensionHost::spawn(ext, look.scale, look.dark)));
        let last_state = host.state();
        Self {
            widget_id,
            surface_id,
            display_name,
            host,
            last_frame_ver: 0,
            last_state,
        }
    }

    pub fn id(&self) -> &str {
        &self.widget_id
    }

    pub fn label(&self) -> &str {
        &self.display_name
    }

    pub fn tick(&mut self) -> bool {
        let ver = self.host.frame_version();
        let state = self.host.state();
        let changed = ver != self.last_frame_ver || state != self.last_state;
        self.last_frame_ver = ver;
        self.last_state = state;
        changed
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        let bounds = Rect::new(0.0, 0.0, look.width, look.side);
        let radius = Radius::circular(look.radius());

        if let Some(frame) = self.host.latest_frame(&self.surface_id)
            && frame.width > 0
            && frame.height > 0
            && frame.bgra.len() == (frame.width as usize) * (frame.height as usize) * 4
        {
            if let Ok(bmp) = canvas.bitmap(&frame.bgra, frame.width, frame.height) {
                canvas.fill_rounded(
                    bounds,
                    radius,
                    &Paint::solid(Color::from_rgba8(11, 21, 24, 245)),
                )?;
                canvas.draw_bitmap(&bmp, bounds, 1.0)?;
                return Ok(());
            }
        }

        // Fallback placeholder when starting, errored, or disabled.
        card::plate(canvas, look)?;
        let status = match self.host.state() {
            ExtState::Starting => "扩展启动中…".to_owned(),
            ExtState::Running => "等待首帧渲染…".to_owned(),
            ExtState::Error(msg) => msg,
            ExtState::Disabled(msg) => msg,
        };

        let pad = 14.0;
        canvas.text(
            &self.display_name,
            Rect::new(pad, pad, look.width - pad * 2.0, 24.0),
            &card::cjk(13.5, Weight::Semibold),
            &Paint::solid(look.ink()),
        )?;

        canvas.text(
            &status,
            Rect::new(
                pad,
                pad + 26.0,
                look.width - pad * 2.0,
                (look.side - pad * 2.0 - 58.0).max(20.0),
            ),
            &card::cjk(11.0, Weight::Regular),
            &Paint::solid(look.sub()),
        )?;

        if matches!(self.host.state(), ExtState::Error(_) | ExtState::Disabled(_)) {
            let btn = Rect::new(pad, look.side - pad - 28.0, 74.0, 26.0);
            canvas.fill_rounded(
                btn,
                Radius::circular(7.0),
                &Paint::solid(Color::from_rgba8(0, 156, 184, 235)),
            )?;
            canvas.text(
                "重试",
                Rect::new(btn.x, btn.y + 4.0, btn.width, 18.0),
                &card::cjk(11.5, Weight::Semibold).align(Align::Center),
                &Paint::solid(Color::from_rgba8(255, 255, 255, 255)),
            )?;
        }

        Ok(())
    }

    pub fn click(&mut self, x: f32, y: f32, look: &Look) -> Result<bool> {
        if matches!(self.host.state(), ExtState::Error(_) | ExtState::Disabled(_))
            && y >= look.side - 46.0
        {
            self.host.retry();
            return Ok(true);
        }
        self.host.send_input(&self.surface_id, x, y, "left", "click");
        Ok(false)
    }
}
