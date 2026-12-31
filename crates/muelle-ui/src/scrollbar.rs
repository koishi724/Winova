//! The scroll bar: its geometry, what a click on it means, and what a drag does.
//!
//! The bar is drawn thin and disappears when everything fits, which is the one
//! place where the shell follows Windows rather than macOS — an overlay bar that
//! fades out is prettier but makes a long folder feel unbounded.
//!
//! Hit testing returns what the pointer grabbed rather than mutating anything,
//! so a caller can decide whether a press started a drag before it commits to
//! one. The drag itself then only needs the offset the grab started at.

use muelle_canvas::{D2d, Paint, Radius, Rect};

use crate::list::Scroll;
use crate::theme::Theme;

/// Width of the bar. Thin enough to stay out of the way, wide enough to grab.
const WIDTH: f32 = 8.0;
/// Distance from the right edge of the list.
const MARGIN: f32 = 2.0;
/// A thumb never gets shorter than this, or a huge folder leaves nothing to hold.
const MIN_THUMB: f32 = 28.0;

/// Where the track and the thumb are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub track: Rect,
    pub thumb: Rect,
}

/// What the pointer took hold of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grab {
    /// The thumb, and how far down it the pointer landed. Keeping that distance
    /// is what stops the thumb from jumping under the cursor.
    Thumb { grip: f32 },
    /// The empty track, above or below the thumb.
    Track,
}

/// The bar for a scroll position, or `None` when everything fits.
pub fn layout(area: Rect, scroll: &Scroll) -> Option<Bar> {
    let content = scroll.content_height();
    if content <= area.height + 0.5 || area.height <= 0.0 {
        return None;
    }
    let track = Rect::new(
        area.x + area.width - WIDTH - MARGIN,
        area.y + MARGIN,
        WIDTH,
        area.height - MARGIN * 2.0,
    );
    let thumb_height = (area.height / content * track.height).max(MIN_THUMB);
    let progress = scroll.offset() / (content - area.height);
    let thumb = Rect::new(
        track.x,
        track.y + progress * (track.height - thumb_height),
        track.width,
        thumb_height,
    );
    Some(Bar { track, thumb })
}

/// What a press at `at` would grab, if anything.
pub fn hit(bar: &Bar, at: (f32, f32)) -> Option<Grab> {
    // A narrow bar is hard to hit exactly, so the whole right edge counts.
    if at.1 < bar.track.y || at.1 > bar.track.y + bar.track.height {
        return None;
    }
    if at.1 >= bar.thumb.y && at.1 <= bar.thumb.y + bar.thumb.height {
        return Some(Grab::Thumb {
            grip: at.1 - bar.thumb.y,
        });
    }
    Some(Grab::Track)
}

/// The offset a press on the track should scroll to: one page towards the
/// pointer, which is what every list does when it is not given a smooth-scroll
/// animation.
pub fn page_towards(bar: &Bar, scroll: &Scroll, at: (f32, f32)) -> f32 {
    let page = scroll.viewport_height() * 0.9;
    if at.1 < bar.thumb.y {
        scroll.offset() - page
    } else {
        scroll.offset() + page
    }
}

/// Moves the scroll to follow a drag, given what was grabbed and where the
/// pointer is now.
pub fn drag(scroll: &mut Scroll, bar: &Bar, grab: Grab, y: f32) {
    let Grab::Thumb { grip } = grab else {
        return;
    };
    let travel = bar.track.height - bar.thumb.height;
    if travel <= 0.0 {
        return;
    }
    let progress = ((y - grip - bar.track.y) / travel).clamp(0.0, 1.0);
    let max = scroll.content_height() - scroll.viewport_height();
    scroll.jump_to(progress * max.max(0.0));
}

/// Draws the bar. `active` lifts it while the pointer is on it, so a hairline
/// bar still shows where it is when the user looks for it.
pub fn paint(canvas: &D2d, theme: &Theme, bar: &Bar, active: bool) -> anyhow::Result<()> {
    let palette = theme.palette;
    let track = if active {
        palette.separator
    } else {
        palette.hover
    };
    let thumb = if active {
        palette.text_secondary
    } else {
        palette.text_disabled
    };
    let radius = Radius::circular(bar.track.width / 2.0);
    canvas.fill_rounded(bar.track, radius, &Paint::solid(track))?;
    canvas.fill_rounded(bar.thumb, radius, &Paint::solid(thumb))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Grab, drag, hit, layout, page_towards};
    use crate::list::Scroll;
    use muelle_canvas::Rect;

    fn scroll(offset: f32, viewport: f32, content: f32) -> Scroll {
        let mut scroll = Scroll::new();
        scroll.set_viewport(viewport);
        scroll.set_content(content);
        scroll.jump_to(offset);
        scroll
    }

    #[test]
    fn no_bar_when_everything_fits() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        assert!(layout(area, &scroll(0.0, 300.0, 300.0)).is_none());
    }

    #[test]
    fn thumb_travels_the_whole_track() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let top = layout(area, &scroll(0.0, 300.0, 900.0)).unwrap();
        let bottom = layout(area, &scroll(600.0, 300.0, 900.0)).unwrap();
        assert_eq!(top.thumb.y, top.track.y);
        assert!(
            (bottom.thumb.y + bottom.thumb.height - (bottom.track.y + bottom.track.height)).abs()
                < 0.01
        );
    }

    #[test]
    fn a_huge_list_still_leaves_a_grabbable_thumb() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let bar = layout(area, &scroll(0.0, 300.0, 3_000_000.0)).unwrap();
        assert!(bar.thumb.height >= super::MIN_THUMB);
    }

    #[test]
    fn hit_separates_thumb_from_track() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let bar = layout(area, &scroll(300.0, 300.0, 900.0)).unwrap();
        let middle = bar.thumb.y + bar.thumb.height / 2.0;
        assert!(matches!(hit(&bar, (bar.thumb.x, middle)), Some(Grab::Thumb { .. })));
        assert_eq!(hit(&bar, (bar.thumb.x, bar.track.y + 1.0)), Some(Grab::Track));
        assert_eq!(hit(&bar, (bar.thumb.x, bar.track.y - 20.0)), None);
    }

    #[test]
    fn dragging_keeps_the_grip_under_the_pointer() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut scroll = scroll(0.0, 300.0, 900.0);
        let bar = layout(area, &scroll).unwrap();
        // Grab the middle of the thumb and pull it to the bottom of the track.
        let grip = bar.thumb.height / 2.0;
        let grab = Grab::Thumb { grip };
        drag(&mut scroll, &bar, grab, bar.track.y + bar.track.height);
        assert!(
            (scroll.offset() - 600.0).abs() < 1.0,
            "offset was {}",
            scroll.offset()
        );
    }

    #[test]
    fn clicking_the_track_moves_one_page() {
        let area = Rect::new(0.0, 0.0, 400.0, 300.0);
        let scroll = scroll(300.0, 300.0, 900.0);
        let bar = layout(area, &scroll).unwrap();
        let below = page_towards(&bar, &scroll, (bar.track.x, bar.track.y + bar.track.height));
        let above = page_towards(&bar, &scroll, (bar.track.x, bar.track.y));
        assert!(below > 300.0 && above < 300.0);
    }
}
