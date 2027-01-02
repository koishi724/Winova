//! Quick Look: press the space bar on a file and see it, without opening it.
//!
//! It is its own top-level window rather than a panel inside the browser for
//! one reason: the picture has to be allowed to be bigger than the window the
//! user is browsing in. A preview clipped to the window it belongs to is a
//! column, not a preview.
//!
//! Drawn through `UpdateLayeredWindow`, not a composition visual. A brand new
//! composition window shows one frame of nothing before its tree lands — the
//! "transparent box" the shell's menus used to open with — and a panel that
//! flickers on every arrow key is worse than no panel. Here the bitmap, the
//! position and the visibility are one call, so the first frame is already the
//! finished preview.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    thread,
    time::Instant,
};

use anyhow::{Context, Result};
use muelle_canvas::{Align, Color, Device, Paint, Quality, Radius, Rect, TextStyle, Weight};
use muelle_core::motion::ease_out_cubic;
use muelle_shell::icons::IconImage;
use muelle_ui::{FileKind, Theme, draw_file_icon, type_scale};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
        },
        Media::{timeBeginPeriod, timeEndPeriod},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowRect,
            PostMessageW, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNA,
            ULW_ALPHA, UPDATE_LAYERED_WINDOW_FLAGS, WM_APP, WM_DESTROY, WM_ERASEBKGND, WNDCLASSW,
            WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            UpdateLayeredWindow,
        },
    },
    core::w,
};

/// Posted by the reader thread when the content is ready.
const CONTENT_READY: u32 = WM_APP + 61;

const WIDTH: i32 = 660;
const HEIGHT: i32 = 520;
const PAD: f32 = 18.0;

/// The panel flies from the row it belongs to into the middle of the browser
/// and back. A quarter of a second reads as motion; anything longer makes the
/// next key press feel ignored.
const FLY: f32 = 0.26;
/// Posted to ourselves for the next frame.
///
/// A `SetTimer` is rounded to the system clock tick, which puts a visible
/// stutter in a quarter-second motion even with the timer resolution raised.
/// Posting the tick makes the message loop run frames back to back instead, and
/// the short sleep keeps it from eating a core.
const FLY_TICK: u32 = WM_APP + 64;
/// How small the panel is when it leaves the row it belongs to.
const FLY_SCALE: f32 = 0.14;
const CORNER: f32 = 12.0;

/// What the panel is showing.
enum Content {
    Loading,
    Image {
        image: IconImage,
        subtitle: String,
        /// Draws a translucent play badge centered over video frames.
        video: bool,
    },
    Text {
        text: String,
        subtitle: String,
    },
    Meta {
        kind: FileKind,
        detail: String,
        extra: String,
    },
}

struct Look {
    hwnd: HWND,
    device: Device,
    layer: Layer,
    theme: Theme,
    /// The browser's window: the reader wakes that one, not this panel.
    owner: HWND,
    title: String,
    content: Content,
    path: PathBuf,
    results: Receiver<Content>,
    /// Beside the row the panel belongs to: where it flies back to.
    origin: (i32, i32),
    /// The middle of the browser: where it opens.
    center: (i32, i32),
    /// The last painted pixels, so a flight moves the panel without repainting.
    frame: Vec<u8>,
    /// The flight in progress, if any.
    anim: Option<Anim>,
    /// The desktop under the panel, taken once and blurred by hand.
    glass: Option<Glass>,
    /// A full-size transparent canvas the scaled frame is centred on.
    ///
    /// The window keeps one size for the whole flight: asking Windows for a new
    /// layered-window size every frame rebuilds the surface, and that was the
    /// cost that capped the motion at the clock tick.
    scratch: Vec<u8>,
    /// Left edge on screen, which the flight is moving.
    at: (i32, i32),
    /// Whether this panel currently holds a `timeBeginPeriod(1)` reservation.
    timer_held: bool,
}

impl Drop for Look {
    fn drop(&mut self) {
        if self.timer_held {
            self.timer_held = false;
            release_timer();
        }
    }
}

/// One trip: the panel grows out of `from_center` and lands on `to_center`.
///
/// The rows are the anchor, so the motion is a scale about the file that was
/// asked for, not a slide across the window: it leaves the file as a small
/// version of itself and arrives at full size in the middle.
struct Anim {
    /// Screen point the panel is centred on at the start and the end.
    from_center: (i32, i32),
    to_center: (i32, i32),
    from_scale: f32,
    to_scale: f32,
    started: Instant,
    /// True when the panel is on its way out and has to be destroyed at the end.
    closing: bool,
}

/// Where the panel is right now, in screen coordinates and pixels.
fn flight(anim: &Anim) -> (f32, i32, i32, i32, i32) {
    let t = (anim.started.elapsed().as_secs_f32() / FLY).clamp(0.0, 1.0);
    let eased = ease_out_cubic(t);
    let cx = anim.from_center.0 as f32 + (anim.to_center.0 - anim.from_center.0) as f32 * eased;
    let cy = anim.from_center.1 as f32 + (anim.to_center.1 - anim.from_center.1) as f32 * eased;
    let scale = anim.from_scale + (anim.to_scale - anim.from_scale) * eased;
    let width = (WIDTH as f32 * scale).round().max(1.0) as i32;
    let height = (HEIGHT as f32 * scale).round().max(1.0) as i32;
    let x = cx.round() as i32;
    let y = cy.round() as i32;
    (t, x, y, width, height)
}

/// The shell's own "reduce motion" switch, from Winova's settings.
///
/// Deliberately not `motion_enabled()` from `muelle_shell`: that one reads an
/// atomic the dock fills in for itself, and this is another process. It is also
/// deliberately not Windows' "animation effects" flag — the shell does not
/// inherit it, and inheriting it here would silence one panel while everything
/// else kept moving.
fn motion_enabled() -> bool {
    muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .map_or(true, |config| !config.reduce_motion)
}

/// Windows raises its timer resolution per process. Flights ask for 1 ms and
/// give it back when the last one lands; nesting is counted so two panels
/// cannot leave the machine on a fine clock.
static TIMER_HOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn hold_timer() {
    if TIMER_HOLD.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
        // SAFETY: a plain process-wide timer resolution request.
        unsafe {
            let _ = timeBeginPeriod(1);
        }
    }
}

fn release_timer() {
    let prev = TIMER_HOLD
        .fetch_update(
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
            |n| n.checked_sub(1),
        )
        .ok();
    if prev == Some(1) {
        // SAFETY: paired with the `timeBeginPeriod` above.
        unsafe {
            let _ = timeEndPeriod(1);
        }
    }
}

thread_local! {
    static LOOK: RefCell<Option<Look>> = const { RefCell::new(None) };
}

/// The message a browser window receives when the reader has an answer.
pub fn ready_message() -> u32 {
    CONTENT_READY
}

/// True while the panel is on screen.
pub fn is_open() -> bool {
    LOOK.with(|cell| cell.borrow().is_some())
}

/// The path currently shown in the Quick Look panel, if open.
pub fn current_path() -> Option<PathBuf> {
    LOOK.with(|cell| cell.borrow().as_ref().map(|look| look.path.clone()))
}

/// Opens the panel for `path`, or points an open one at a new file.
pub fn show(device: &Device, theme: Theme, owner: HWND, path: &Path, anchor: (i32, i32)) -> Result<()> {
    let open = LOOK.with(|cell| cell.borrow().is_some());
    if open {
        let same = LOOK.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|look| look.path.as_path() == path)
                .unwrap_or(true)
        });
        LOOK.with(|cell| {
            if let Some(look) = cell.borrow_mut().as_mut() {
                look.origin = anchor;
                if look.anim.as_ref().is_some_and(|anim| anim.closing) {
                    look.anim = None;
                    look.at = look.center;
                    if look.timer_held {
                        look.timer_held = false;
                        release_timer();
                    }
                }
                if !same {
                    look.path = path.to_path_buf();
                    look.title = name_of(path);
                    look.content = Content::Loading;
                }
                if let Err(error) = look.paint() {
                    note(&format!("cambio: {error:#}"));
                }
            }
        });
        if !same {
            let owner = LOOK.with(|cell| cell.borrow().as_ref().map_or(owner, |look| look.owner));
            let results = spawn_reader(path.to_path_buf(), owner);
            LOOK.with(|cell| {
                if let Some(look) = cell.borrow_mut().as_mut() {
                    look.results = results;
                }
            });
        }
        return Ok(());
    }

    let hwnd = create_window()?;
    let layer = Layer::new(hwnd)?;
    let results = spawn_reader(path.to_path_buf(), owner);
    let origin = anchor;
    let center = centered(owner);
    let motion = motion_enabled();
    // Taken before the first `present`, so the picture is the desktop and not
    // the panel itself; skipped when system transparency is turned off.
    let glass = if muelle_shell::system::transparency_enabled() {
        capture(center.0, center.1, WIDTH, HEIGHT)
    } else {
        None
    };
    let flying = motion.then(|| Anim {
        from_center: origin,
        to_center: (center.0 + WIDTH / 2, center.1 + HEIGHT / 2),
        from_scale: FLY_SCALE,
        to_scale: 1.0,
        started: Instant::now(),
        closing: false,
    });
    let look = Look {
        hwnd,
        device: device.clone(),
        layer,
        theme,
        owner,
        title: name_of(path),
        content: Content::Loading,
        path: path.to_path_buf(),
        results,
        origin,
        center,
        frame: Vec::new(),
        anim: flying,
        glass,
        scratch: vec![0u8; (WIDTH * HEIGHT * 4) as usize],
        at: if motion {
            (origin.0 - WIDTH / 2, origin.1 - HEIGHT / 2)
        } else {
            center
        },
        timer_held: false,
    };
    LOOK.with(|cell| *cell.borrow_mut() = Some(look));
    LOOK.with(|cell| {
        if let Some(look) = cell.borrow_mut().as_mut()
            && let Err(error) = look.paint()
        {
            note(&format!("primer marco: {error:#}"));
        }
    });
    if motion {
        LOOK.with(|cell| {
            if let Some(look) = cell.borrow_mut().as_mut()
                && !look.timer_held
            {
                hold_timer();
                look.timer_held = true;
            }
        });
        // SAFETY: our own window; pace frames with a 16 ms timer instead of
        // spinning `Sleep(1)` on the UI thread.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(
                Some(hwnd),
                1,
                16,
                None,
            );
            let _ = PostMessageW(Some(hwnd), FLY_TICK, WPARAM(0), LPARAM(0));
        }
    }
    Ok(())
}

/// Points an open panel at a new selection.
///
/// The panel itself stays in the middle — that is the whole point of taking it
/// out of the row — but the place it flies back to follows the selection, so a
/// quick space after an arrow key still returns to the right row.
pub fn follow(anchor: (i32, i32)) -> Result<()> {
    LOOK.with(|cell| {
        if let Some(look) = cell.borrow_mut().as_mut() {
            // The row the panel grew out of, so it shrinks back to the file
            // that is selected when the user puts it away.
            look.origin = anchor;
        }
        Ok(())
    })
}

/// Takes the reader's answer and paints it. Called from the browser's message
/// loop when `ready_message()` arrives.
pub fn flush() -> Result<()> {
    LOOK.with(|cell| {
        if let Some(look) = cell.borrow_mut().as_mut()
            && let Ok(content) = look.results.try_recv()
        {
            look.content = content;
            if let Err(error) = look.paint() {
                note(&format!("contenido: {error:#}"));
            }
        }
        Ok(())
    })
}

/// Sends the panel back to the row it came from, then closes it.
///
/// Closing is a flight too: a window that vanishes between two key presses
/// reads as a glitch, one that shrinks back to where it belongs reads as the
/// panel going away.
pub fn close() {
    if !motion_enabled() {
        close_now();
        return;
    }
    LOOK.with(|cell| {
        let mut slot = cell.borrow_mut();
        let Some(look) = slot.as_mut() else {
            return;
        };
        if look.anim.as_ref().is_some_and(|anim| anim.closing) {
            return;
        }
        // It leaves from wherever it is: a close pressed mid-flight folds the
        // panel back from that size instead of snapping to full size first.
        let (_, x, y, width, _) = look
            .anim
            .as_ref()
            .map(flight)
            .unwrap_or((1.0, look.at.0 + WIDTH / 2, look.at.1 + HEIGHT / 2, WIDTH, HEIGHT));
        look.anim = Some(Anim {
            from_center: (x, y),
            to_center: look.origin,
            from_scale: width as f32 / WIDTH as f32,
            to_scale: FLY_SCALE,
            started: Instant::now(),
            closing: true,
        });
        if !look.timer_held {
            hold_timer();
            look.timer_held = true;
        }
        // SAFETY: our own window; pace frames with a 16 ms timer.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(
                Some(look.hwnd),
                1,
                16,
                None,
            );
            let _ = PostMessageW(Some(look.hwnd), FLY_TICK, WPARAM(0), LPARAM(0));
        }
    });
}

/// One frame of the flight. Called from the panel's message loop.
pub fn tick() {
    let mut finished = false;
    LOOK.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return;
        };
        let Some(look) = slot.as_mut() else {
            return;
        };
        let Some((t, closing)) = look
            .anim
            .as_ref()
            .map(|anim| (flight(anim).0, anim.closing))
        else {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(look.hwnd), 1);
            }
            return;
        };
        if t >= 1.0 {
            look.anim = None;
            finished = closing;
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(look.hwnd), 1);
            }
            if look.timer_held {
                look.timer_held = false;
                release_timer();
            }
            // The landing frame: the panel has to be complete at the end of a
            // flight — repainted exactly on its mark, at full strength.
            if !closing {
                look.at = look.center;
                let _ = look.paint();
            }
            return;
        }
        // One frame of the same cached picture, scaled to where the flight has
        // the panel now. Repainting per frame would put a Direct2D pass and a
        // text layout in the middle of a 60 fps budget.
        let _ = look.present_frame();
    });
    if finished {
        close_now();
    }
}

/// Takes the panel down at once, after its flight back has landed.
fn close_now() {
    if let Some(look) = LOOK.with(|cell| cell.borrow_mut().take()) {
        // SAFETY: our own window and timer; `Drop` releases `timer_held` once.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(look.hwnd), 1);
            let _ = DestroyWindow(look.hwnd);
        }
    }
}

impl Look {
    /// Draws the panel and hands it to Windows in one call.
    fn paint(&mut self) -> Result<()> {
        let theme = self.theme;
        let palette = theme.palette;
        let pixels = self.device.paint_pixels(
            WIDTH as u32,
            HEIGHT as u32,
            1.0,
            (0.0, 0.0),
            |d2d| {
                let bounds = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
                // Unified panel glass recipe (`PANEL_FROST_LIGHT/DARK` over
                // blurred backdrop; opaque shell surface when transparency is off).
                let mut tint = if theme.appearance.is_dark() {
                    Color::from_rgba8(42, 42, 45, 255)
                } else {
                    Color::from_rgba8(230, 230, 233, 255)
                };
                if let Some(glass) = &self.glass {
                    d2d.image(
                        &glass.bgra,
                        glass.width,
                        glass.height,
                        bounds,
                        Quality::Linear,
                    )?;
                    tint = if theme.appearance.is_dark() {
                        Color::from_rgba8(32, 34, 38, muelle_ui::PANEL_FROST_DARK)
                    } else {
                        Color::from_rgba8(246, 246, 248, muelle_ui::PANEL_FROST_LIGHT)
                    };
                }
                d2d.fill_rounded(bounds, Radius::circular(CORNER), &Paint::solid(tint))?;
                // A hairline of light along the top edge: without it a glass
                // panel on a white page is indistinguishable from paper.
                d2d.stroke_rounded(
                    bounds,
                    Radius::circular(CORNER),
                    &Paint::solid(Color::from_rgba8(255, 255, 255, 120)),
                    1.0,
                )?;
                d2d.stroke_rounded(
                    Rect::new(0.5, 0.5, WIDTH as f32 - 1.0, HEIGHT as f32 - 1.0),
                    Radius::circular(CORNER),
                    &Paint::solid(palette.border),
                    1.0,
                )?;
                let subtitle = match &self.content {
                    Content::Loading => "正在读取预览…",
                    Content::Image { subtitle, .. } => subtitle.as_str(),
                    Content::Text { subtitle, .. } => subtitle.as_str(),
                    Content::Meta { detail, .. } => detail.as_str(),
                };
                d2d.text(
                    &self.title,
                    Rect::new(PAD, 12.0, WIDTH as f32 - PAD * 2.0, 22.0),
                    &TextStyle {
                        family: theme.type_scale.family,
                        size: type_scale::STRONG,
                        weight: Weight::Medium,
                        align: Align::Left,
                        tracking: 0.0,
                        wrap: false,
                    },
                    &Paint::solid(palette.text_primary),
                )?;
                if !subtitle.is_empty() {
                    d2d.text(
                        subtitle,
                        Rect::new(PAD, 35.0, WIDTH as f32 - PAD * 2.0, 16.0),
                        &TextStyle {
                            family: theme.type_scale.family,
                            size: type_scale::CAPTION,
                            weight: Weight::Regular,
                            align: Align::Left,
                            tracking: 0.0,
                            wrap: false,
                        },
                        &Paint::solid(palette.text_secondary),
                    )?;
                }
                let body = Rect::new(
                    PAD,
                    58.0,
                    WIDTH as f32 - PAD * 2.0,
                    HEIGHT as f32 - 58.0 - PAD,
                );
                match &self.content {
                    Content::Loading => {
                        d2d.text(
                            "正在读取…",
                            body,
                            &TextStyle {
                                family: theme.type_scale.family,
                                size: type_scale::BODY,
                                weight: Weight::Regular,
                                align: Align::Center,
                                tracking: 0.0,
                                wrap: false,
                            },
                            &Paint::solid(palette.text_disabled),
                        )?;
                    }
                    Content::Image { image, video, .. } => {
                        let fit = fit_inside(
                            (image.width as f32, image.height as f32),
                            (body.width, body.height),
                        );
                        let target = Rect::new(
                            body.x + (body.width - fit.0) / 2.0,
                            body.y + (body.height - fit.1) / 2.0,
                            fit.0,
                            fit.1,
                        );
                        d2d.image(&image.bgra, image.width, image.height, target, Quality::Cubic)?;
                        if *video {
                            // Centered translucent play pill over the video frame.
                            let badge = 56.0;
                            let bx = target.x + (target.width - badge) / 2.0;
                            let by = target.y + (target.height - badge) / 2.0;
                            let pill = Rect::new(bx, by, badge, badge);
                            d2d.fill_rounded(
                                pill,
                                Radius::circular(badge / 2.0),
                                &Paint::solid(Color::from_rgba8(18, 20, 26, 178)),
                            )?;
                            d2d.stroke_rounded(
                                pill,
                                Radius::circular(badge / 2.0),
                                &Paint::solid(Color::from_rgba8(255, 255, 255, 160)),
                                1.25,
                            )?;
                            d2d.text(
                                "▶",
                                Rect::new(bx + 2.0, by, badge, badge),
                                &TextStyle {
                                    family: theme.type_scale.family,
                                    size: 20.0,
                                    weight: Weight::Medium,
                                    align: Align::Center,
                                    tracking: 0.0,
                                    wrap: false,
                                },
                                &Paint::solid(Color::WHITE),
                            )?;
                        }
                    }
                    Content::Text { text, .. } => {
                        let mut y = body.y;
                        for line in text.lines().take(24) {
                            if y + 18.0 > body.bottom() {
                                break;
                            }
                            d2d.text(
                                line,
                                Rect::new(body.x, y, body.width, 18.0),
                                &TextStyle {
                                    family: theme.type_scale.family,
                                    size: type_scale::LABEL,
                                    weight: Weight::Regular,
                                    align: Align::Left,
                                    tracking: 0.0,
                                    wrap: false,
                                },
                                &Paint::solid(palette.text_primary),
                            )?;
                            y += 18.0;
                        }
                    }
                    Content::Meta { kind, detail, extra } => {
                        draw_file_icon(
                            d2d,
                            *kind,
                            Rect::new((WIDTH as f32 - 64.0) / 2.0, body.y + 40.0, 64.0, 64.0),
                            64.0 * 0.58,
                            true,
                            palette.surface,
                        )?;
                        d2d.text(
                            detail,
                            Rect::new(body.x, body.y + 126.0, body.width, 24.0),
                            &TextStyle {
                                family: theme.type_scale.family,
                                size: type_scale::BODY,
                                weight: Weight::Regular,
                                align: Align::Center,
                                tracking: 0.0,
                                wrap: false,
                            },
                            &Paint::solid(palette.text_secondary),
                        )?;
                        if !extra.is_empty() {
                            d2d.text(
                                extra,
                                Rect::new(body.x, body.y + 156.0, body.width, 40.0),
                                &TextStyle {
                                    family: theme.type_scale.family,
                                    size: type_scale::LABEL,
                                    weight: Weight::Regular,
                                    align: Align::Center,
                                    tracking: 0.0,
                                    wrap: true,
                                },
                                &Paint::solid(palette.text_disabled),
                            )?;
                        }
                    }
                }
                Ok(())
            },
        )?;
        self.frame = pixels;
        self.present_frame()
    }

    /// Hands the current picture to the window, scaled to wherever the flight
    /// has the panel at this moment.
    fn present_frame(&mut self) -> Result<()> {
        let Some((closing, t, x, y, width, height)) = self.anim.as_ref().map(|anim| {
            let (t, x, y, width, height) = flight(anim);
            (anim.closing, t, x, y, width, height)
        }) else {
            return self
                .layer
                .present(self.at.0, self.at.1, WIDTH, HEIGHT, &self.frame, 255);
        };
        let eased = ease_out_cubic(t);
        let alpha = if closing {
            (255.0 * (1.0 - eased)) as u8
        } else {
            (255.0 * eased) as u8
        };
        // Scaling the finished frame, not repainting at the new size: the
        // content would reflow on every frame, and a text layout per frame is
        // what made this look like a slideshow.
        let scaled = resample(
            &self.frame,
            WIDTH as usize,
            HEIGHT as usize,
            width as usize,
            height as usize,
        );
        let at = (x - WIDTH / 2, y - HEIGHT / 2);
        if (width, height) == (WIDTH, HEIGHT) && alpha == 255 {
            // The last frame of a flight: nothing to scale, nothing to stage.
            self.at = at;
            return self
                .layer
                .present(at.0, at.1, WIDTH, HEIGHT, &self.frame, 255);
        }
        // Centred on a transparent full-size canvas: the window never changes
        // size during a flight, which is what keeps the frames coming faster
        // than the 15.6 ms clock tick.
        self.scratch.fill(0);
        let (left, top) = ((WIDTH - width) / 2, (HEIGHT - height) / 2);
        let canvas_stride = WIDTH as usize * 4;
        let frame_stride = width as usize * 4;
        for row in 0..height as usize {
            let  dst = (top as usize + row) * canvas_stride + (left as usize) * 4;
            let src = row * frame_stride;
            self.scratch[dst..dst + frame_stride]
                .copy_from_slice(&scaled[src..src + frame_stride]);
        }
        self.at = at;
        self.layer
            .present(at.0, at.1, WIDTH, HEIGHT, &self.scratch, alpha)
    }
}

/// Bilinear resample of a premultiplied BGRA image.
///
/// Premultiplied alpha is what makes a plain bilinear pass correct here: the
/// colour channels are already weighted by coverage, so interpolating them
/// straight does not bleed the transparent corners into the panel.
fn resample(source: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == dw && sh == dh {
        return source.to_vec();
    }
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    // Separable: one pass across, one down. Sampling every pixel with the four
    // corners costs four times as much and lands in the frame budget of a
    // flight, which is what made the motion feel like a slideshow.
    let mut across = vec![0u8; dw * sh * 4];
    let x_ratio = sw as f32 / dw as f32;
    for y in 0..sh {
        let row = y * sw;
        for x in 0..dw {
            let sx = ((x as f32 + 0.5) * x_ratio - 0.5).max(0.0);
            let x0 = (sx as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;
            let dst = (y * dw + x) * 4;
            let a = (row + x0) * 4;
            let b = (row + x1) * 4;
            for channel in 0..4 {
                let left = source[a + channel] as f32;
                let right = source[b + channel] as f32;
                across[dst + channel] = (left + (right - left) * fx) as u8;
            }
        }
    }
    let y_ratio = sh as f32 / dh as f32;
    for y in 0..dh {
        let sy = ((y as f32 + 0.5) * y_ratio - 0.5).max(0.0);
        let y0 = (sy as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f32;
        let top = y0 * dw * 4;
        let bottom = y1 * dw * 4;
        let dst = y * dw * 4;
        for i in 0..dw * 4 {
            let a = across[top + i] as f32;
            let b = across[bottom + i] as f32;
            out[dst + i] = (a + (b - a) * fy) as u8;
        }
    }
    out
}

/// A blurred picture of the desktop under the panel.
///
/// A layered window cannot ask DWM for a backdrop — the blur has to be pixels
/// it owns — so the picture is taken once when the panel opens and carried by
/// it. That is also what the shell's menus do, and the two then look alike.
struct Glass {
    bgra: Vec<u8>,
    width: u32,
    height: u32,
}

/// Screen pixels per blur pixel.
const SCALE: usize = 4;
/// Box radius on the downscaled copy, twice.
const BLUR: usize = 6;

fn capture(x: i32, y: i32, width: i32, height: i32) -> Option<Glass> {
    let (width, height) = (width.max(1), height.max(1));
    let mut shot = vec![0u8; (width * height * 4) as usize];
    // SAFETY: the DIB is created for exactly this rectangle, the blit writes
    // only inside it, and every handle is released before returning.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: rows top down, the order the blur walks them in.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let Some(bitmap) = bitmap else {
            let _ = DeleteDC(memory);
            let _ = ReleaseDC(None, screen);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            let _ = ReleaseDC(None, screen);
            return None;
        }
        let previous = SelectObject(memory, bitmap.into());
        // A failed blit leaves the buffer black, which reads as dimmed glass
        // rather than as a missing panel.
        let _ = BitBlt(memory, 0, 0, width, height, Some(screen), x, y, SRCCOPY);
        std::ptr::copy_nonoverlapping(bits.cast::<u8>(), shot.as_mut_ptr(), shot.len());
        let _ = SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        let _ = ReleaseDC(None, screen);
    }

    let (w, h) = (width as usize, height as usize);
    let (sw, sh) = ((w / SCALE).max(1), (h / SCALE).max(1));
    let mut small = vec![0u8; sw * sh * 4];
    for sy in 0..sh {
        for sx in 0..sw {
            let src = ((sy * SCALE).min(h - 1) * w + (sx * SCALE).min(w - 1)) * 4;
            let dst = (sy * sw + sx) * 4;
            small[dst..dst + 4].copy_from_slice(&shot[src..src + 4]);
        }
    }
    for _ in 0..2 {
        blur_horizontal(&mut small, sw, sh);
        blur_vertical(&mut small, sw, sh);
    }

    let mut bgra = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = ((y / SCALE).min(sh - 1) * sw + (x / SCALE).min(sw - 1)) * 4;
            let dst = (y * w + x) * 4;
            bgra[dst..dst + 4].copy_from_slice(&small[src..src + 4]);
        }
    }
    // The panel has no DWM frame to round it, so the corners are cut here, in
    // the pixels — and premultiplied, which is the form Direct2D wants.
    for y in 0..h {
        for x in 0..w {
            let alpha = corner_alpha(x, y, w, h);
            if alpha < 255 {
                let i = (y * w + x) * 4;
                for channel in 0..3 {
                    bgra[i + channel] = (bgra[i + channel] as u32 * alpha as u32 / 255) as u8;
                }
                bgra[i + 3] = alpha;
            }
        }
    }
    Some(Glass {
        bgra,
        width: width as u32,
        height: height as u32,
    })
}

/// How opaque the pixel at `(x, y)` is inside a `CORNER`-radius rectangle.
fn corner_alpha(x: usize, y: usize, width: usize, height: usize) -> u8 {
    let r = CORNER;
    let fx = x as f32;
    let fy = y as f32;
    let dx = if fx < r {
        r - fx
    } else if fx > width as f32 - r {
        fx - (width as f32 - r)
    } else {
        0.0
    };
    let dy = if fy < r {
        r - fy
    } else if fy > height as f32 - r {
        fy - (height as f32 - r)
    } else {
        0.0
    };
    let distance = (dx * dx + dy * dy).sqrt();
    if distance <= r - 0.5 {
        255
    } else if distance >= r + 0.5 {
        0
    } else {
        ((r + 0.5 - distance) * 255.0) as u8
    }
}

fn blur_horizontal(pixels: &mut [u8], width: usize, height: usize) {
    let mut line = vec![0u8; width * 4];
    for y in 0..height {
        line.copy_from_slice(&pixels[y * width * 4..(y + 1) * width * 4]);
        for x in 0..width {
            let lo = x.saturating_sub(BLUR);
            let hi = (x + BLUR).min(width - 1);
            let count = (hi - lo + 1) as u32;
            let mut sum = [0u32; 3];
            for xx in lo..=hi {
                let i = xx * 4;
                for channel in 0..3 {
                    sum[channel] += line[i + channel] as u32;
                }
            }
            let dst = (y * width + x) * 4;
            for channel in 0..3 {
                pixels[dst + channel] = (sum[channel] / count) as u8;
            }
        }
    }
}

fn blur_vertical(pixels: &mut [u8], width: usize, height: usize) {
    let mut column = vec![0u8; height * 4];
    for x in 0..width {
        for y in 0..height {
            let src = (y * width + x) * 4;
            column[y * 4..y * 4 + 4].copy_from_slice(&pixels[src..src + 4]);
        }
        for y in 0..height {
            let lo = y.saturating_sub(BLUR);
            let hi = (y + BLUR).min(height - 1);
            let count = (hi - lo + 1) as u32;
            let mut sum = [0u32; 3];
            for yy in lo..=hi {
                let i = yy * 4;
                for channel in 0..3 {
                    sum[channel] += column[i + channel] as u32;
                }
            }
            let dst = (y * width + x) * 4;
            for channel in 0..3 {
                pixels[dst + channel] = (sum[channel] / count) as u8;
            }
        }
    }
}

/// The middle of the browser: where the panel opens and stays while it is up.
fn centered(owner: HWND) -> (i32, i32) {
    // SAFETY: read-only queries on our own windows.
    let (screen_w, screen_h) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let mut window = RECT::default();
    // SAFETY: the rectangle is a live stack slot for the call.
    let middle = match unsafe { GetWindowRect(owner, &mut window) } {
        Ok(()) => (
            (window.left + window.right) / 2 - WIDTH / 2,
            (window.top + window.bottom) / 2 - HEIGHT / 2,
        ),
        Err(_) => ((screen_w - WIDTH) / 2, (screen_h - HEIGHT) / 2),
    };
    (
        middle.0.clamp(12, (screen_w - WIDTH - 12).max(12)),
        middle.1.clamp(12, (screen_h - HEIGHT - 12).max(12)),
    )
}

fn create_window() -> Result<HWND> {
    // SAFETY: registering a class of our own; the name is a literal.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaQuickLook");
        let descriptor = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&descriptor);
        let style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            style,
            class,
            w!("预览"),
            WS_POPUP,
            0,
            0,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(hwnd)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        FLY_TICK | windows::Win32::UI::WindowsAndMessaging::WM_TIMER => {
            tick();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// Reads `path` on a worker and wakes `owner` when the answer is in. A late
/// answer from a file that is no longer shown is dropped with its receiver.
fn spawn_reader(path: PathBuf, owner: HWND) -> Receiver<Content> {
    let (sender, results) = channel();
    let handle = owner.0 as usize;
    thread::spawn(move || {
        let content = read(&path);
        let _ = sender.send(content);
        // SAFETY: the handle is captured as a number; posting to a window that
        // has gone away is a no-op Windows ignores.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(handle as *mut core::ffi::c_void)),
                CONTENT_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
    results
}

/// Diagnostics go to a file: this is a GUI subsystem, `eprintln!` is lost.
pub fn note(line: &str) {
    use std::io::Write;
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = PathBuf::from(base).join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("quicklook.log"))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn read(path: &Path) -> Content {
    let name = name_of(path);
    if path.is_dir() {
        return read_folder_preview(path);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let kind = FileKind::of(&name, false);
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let size_text = crate::model::format_size(size);

    // 1. Adobe Photoshop PSD / PSB: pure-Rust fast embedded thumbnail (resource
    // 1036) with full merged composite fallback (Raw & PackBits RLE).
    if matches!(ext.as_str(), "psd" | "psb") {
        if let Some((image, meta)) = read_psd_preview(path, &size_text) {
            return Content::Image {
                image,
                subtitle: meta,
                video: false,
            };
        }
        return Content::Meta {
            kind: FileKind::Image,
            detail: format!("Photoshop 文档  ·  {size_text}"),
            extra: "此 PSD 未包含可解码的预览缩略图或合并图层".into(),
        };
    }

    // 2. Video files: high-res shell frame + duration / resolution / fps metadata.
    if kind == FileKind::Video
        || matches!(
            ext.as_str(),
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" | "flv" | "ts" | "mpg" | "mpeg" | "3gp"
        )
    {
        let info = muelle_shell::images::media_info(path);
        let subtitle = format_video_subtitle(info.as_ref(), &size_text);
        if let Ok(image) = muelle_shell::icons::load_thumbnail(&path.to_string_lossy(), 720) {
            return Content::Image {
                image,
                subtitle,
                video: true,
            };
        }
        return Content::Meta {
            kind: FileKind::Video,
            detail: subtitle,
            extra: "按 Enter 使用默认播放器打开".into(),
        };
    }

    // 3. Audio files: embedded album art (when available) + artist / album / duration.
    if kind == FileKind::Audio
        || matches!(
            ext.as_str(),
            "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma"
        )
    {
        let info = muelle_shell::images::media_info(path);
        let subtitle = format_audio_subtitle(info.as_ref(), &size_text);
        let extra = info
            .as_ref()
            .map(|i| {
                let mut parts = Vec::new();
                if let Some(artist) = &i.artist {
                    parts.push(artist.clone());
                }
                if let Some(album) = &i.album {
                    parts.push(album.clone());
                }
                parts.join("  ·  ")
            })
            .unwrap_or_default();
        if let Ok(image) = muelle_shell::icons::load_thumbnail(&path.to_string_lossy(), 420) {
            return Content::Image {
                image,
                subtitle: if extra.is_empty() {
                    subtitle
                } else {
                    format!("{extra}  ·  {subtitle}")
                },
                video: false,
            };
        }
        return Content::Meta {
            kind: FileKind::Audio,
            detail: subtitle,
            extra: if extra.is_empty() {
                "按 Enter 使用默认播放器播放".into()
            } else {
                extra
            },
        };
    }

    // 4. ZIP archives: show item count, total uncompressed size, and top entries.
    if ext == "zip" {
        return read_zip_preview(path, &size_text);
    }

    // 5. Images + PDF + rich shell-thumbnailable visual formats.
    let shell_visual = kind == FileKind::Image
        || matches!(
            ext.as_str(),
            "pdf" | "webp" | "heic" | "heif" | "avif" | "ico" | "cur" | "tif" | "tiff" | "dds"
                | "tga" | "bmp" | "gif" | "jfif" | "ai" | "eps" | "raw" | "cr2" | "nef" | "arw" | "dng"
        );
    if shell_visual {
        let info = muelle_shell::images::media_info(path);
        let dim = info
            .as_ref()
            .and_then(|i| Some((i.width?, i.height?)))
            .map(|(w, h)| format!("{w} × {h}  ·  "))
            .unwrap_or_default();
        let subtitle = format!("{}{}  ·  {size_text}", dim, kind_name(path));
        if let Ok(image) = muelle_shell::icons::load_thumbnail(&path.to_string_lossy(), 720) {
            return Content::Image {
                image,
                subtitle,
                video: false,
            };
        }
        // Fallback direct WIC decode for raw image files when shell thumbnailer is unavailable.
        if size <= 40 * 1024 * 1024
            && let Ok(bytes) = std::fs::read(path)
            && let Some(image) = muelle_shell::images::decode_scaled(&bytes, 720)
        {
            return Content::Image {
                image,
                subtitle,
                video: false,
            };
        }
    }

    // 6. Plain text / code / config / markdown / subtitle files.
    if is_text(path) {
        return match std::fs::File::open(path).and_then(|file| {
            use std::io::Read;
            let mut buf = Vec::with_capacity(24 * 1024);
            file.take(24 * 1024).read_to_end(&mut buf)?;
            Ok(buf)
        }) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let lines = text.lines().count();
                let subtitle = format!(
                    "{}  ·  {size_text}  ·  显示前 {lines} 行",
                    kind_name(path)
                );
                Content::Text { text, subtitle }
            }
            Err(_) => Content::Meta {
                kind,
                detail: "无法读取".to_string(),
                extra: String::new(),
            },
        };
    }

    // 7. Generic fallback: try shell thumbnail (e.g. Office docs / shortcuts),
    // otherwise show crisp metadata card.
    Content::Meta {
        kind,
        detail: detail_of(path),
        extra: "按 Enter 使用默认应用打开".to_string(),
    }
}

fn read_folder_preview(path: &Path) -> Content {
    let Ok(read) = std::fs::read_dir(path) else {
        return Content::Meta {
            kind: FileKind::Folder,
            detail: "文件夹  ·  无权限读取".into(),
            extra: String::new(),
        };
    };
    let mut folders = 0usize;
    let mut files = 0usize;
    let mut total_bytes = 0u64;
    let mut lines = Vec::new();
    for entry in read.flatten() {
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_dir {
            folders += 1;
            if lines.len() < 20 {
                lines.push(format!("▸ {name}/"));
            }
        } else {
            files += 1;
            let len = meta.as_ref().map_or(0, |m| m.len());
            total_bytes += len;
            if lines.len() < 20 {
                lines.push(format!("  {name}  ({})", crate::model::format_size(len)));
            }
        }
    }
    let total = folders + files;
    if total > 20 {
        lines.push(format!("… 其余 {} 项未展开", total - 20));
    }
    let subtitle = format!(
        "文件夹  ·  {folders} 个文件夹 · {files} 个文件  ·  {}",
        crate::model::format_size(total_bytes)
    );
    if lines.is_empty() {
        Content::Meta {
            kind: FileKind::Folder,
            detail: "空文件夹".into(),
            extra: String::new(),
        }
    } else {
        Content::Text {
            text: lines.join("\n"),
            subtitle,
        }
    }
}

fn read_zip_preview(path: &Path, size_text: &str) -> Content {
    let Ok(file) = std::fs::File::open(path) else {
        return Content::Meta {
            kind: FileKind::Archive,
            detail: format!("ZIP 压缩包  ·  {size_text}"),
            extra: "无法读取压缩包".into(),
        };
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return Content::Meta {
            kind: FileKind::Archive,
            detail: format!("ZIP 压缩包  ·  {size_text}"),
            extra: "压缩包格式无效或已加密".into(),
        };
    };
    let total = zip.len();
    let mut uncompressed = 0u64;
    let mut lines = Vec::new();
    for i in 0..total {
        if let Ok(item) = zip.by_index_raw(i) {
            uncompressed += item.size();
            if lines.len() < 21 {
                let name = item.name().unwrap_or_default();
                if item.is_dir() {
                    lines.push(format!("▸ {name}"));
                } else {
                    lines.push(format!(
                        "  {name}  ({})",
                        crate::model::format_size(item.size())
                    ));
                }
            }
        }
    }
    if total > 21 {
        lines.push(format!("… 其余 {} 项（双击或按 Enter 浏览）", total - 21));
    }
    let subtitle = format!(
        "ZIP 压缩包  ·  {total} 项  ·  压缩 {size_text} / 解压后 {}",
        crate::model::format_size(uncompressed)
    );
    Content::Text {
        text: lines.join("\n"),
        subtitle,
    }
}

fn format_duration(secs: f64) -> String {
    let total = secs.round().max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn format_video_subtitle(info: Option<&muelle_shell::images::MediaInfo>, size_text: &str) -> String {
    let mut parts = vec!["视频".to_string()];
    if let Some(i) = info {
        if let Some(d) = i.duration_secs {
            parts.push(format_duration(d));
        }
        if let (Some(w), Some(h)) = (i.width, i.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(fps) = i.fps
            && fps >= 1.0
        {
            parts.push(format!("{fps:.0} fps"));
        }
    }
    parts.push(size_text.to_string());
    parts.push("按 Enter 播放".to_string());
    parts.join("  ·  ")
}

fn format_audio_subtitle(info: Option<&muelle_shell::images::MediaInfo>, size_text: &str) -> String {
    let mut parts = vec!["音频".to_string()];
    if let Some(i) = info {
        if let Some(d) = i.duration_secs {
            parts.push(format_duration(d));
        }
        if let Some(kbps) = i.bitrate_kbps
            && kbps > 0
        {
            parts.push(format!("{kbps} kbps"));
        }
    }
    parts.push(size_text.to_string());
    parts.join("  ·  ")
}

/// Pure-Rust Adobe Photoshop `.psd` / `.psb` Quick Look decoder.
///
/// 1. Fast path (<5 ms even on 500 MB files): scans the Image Resources section
///    for `8BIM` resource `1036` (Photoshop 5+ JFIF JPEG thumbnail) or `1033`,
///    and decodes the embedded JPEG via Windows WIC.
/// 2. Fallback path: skips Layer & Mask Info to the merged Image Data section
///    and decodes Raw (`0`) or PackBits RLE (`1`) planar 8-bit RGB / RGBA /
///    Grayscale / CMYK directly into a downscaled premultiplied BGRA image.
fn read_psd_preview(path: &Path, size_text: &str) -> Option<(IconImage, String)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 26];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"8BPS" {
        return None;
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != 1 && version != 2 {
        return None;
    }
    let channels = u16::from_be_bytes([header[12], header[13]]);
    let height = u32::from_be_bytes([header[14], header[15], header[16], header[17]]);
    let width = u32::from_be_bytes([header[18], header[19], header[20], header[21]]);
    let depth = u16::from_be_bytes([header[22], header[23]]);
    let color_mode = u16::from_be_bytes([header[24], header[25]]);
    if width == 0 || height == 0 || channels == 0 {
        return None;
    }
    let mode_name = match color_mode {
        0 => "Bitmap",
        1 => "Grayscale",
        2 => "Indexed",
        3 => "RGB",
        4 => "CMYK",
        7 => "Multichannel",
        8 => "Duotone",
        9 => "Lab",
        _ => "PSD",
    };
    let kind_label = if version == 2 { "PSB" } else { "PSD" };
    let subtitle = format!("{kind_label}  ·  {width} × {height}  ·  {mode_name} {depth}-bit  ·  {size_text}");

    // Section 2: Color Mode Data
    let mut len4 = [0u8; 4];
    file.read_exact(&mut len4).ok()?;
    let color_len = u32::from_be_bytes(len4) as i64;
    file.seek(SeekFrom::Current(color_len)).ok()?;

    // Section 3: Image Resources (cap read at 32 MB for safety)
    file.read_exact(&mut len4).ok()?;
    let res_len = u32::from_be_bytes(len4) as usize;
    let res_start = file.stream_position().ok()?;
    if res_len > 0 && res_len <= 32 * 1024 * 1024 {
        let mut res_buf = vec![0u8; res_len];
        if file.read_exact(&mut res_buf).is_ok()
            && let Some(jpeg) = extract_psd_thumbnail_jpeg(&res_buf)
            && let Some(image) = muelle_shell::images::decode_scaled(jpeg, 720)
        {
            return Some((image, subtitle));
        }
    }
    file.seek(SeekFrom::Start(res_start + res_len as u64)).ok()?;

    // Fallback: Section 4 (Layer & Mask Info) -> Section 5 (Merged Image Data)
    let layer_len: u64 = if version == 2 {
        let mut len8 = [0u8; 8];
        file.read_exact(&mut len8).ok()?;
        u64::from_be_bytes(len8)
    } else {
        file.read_exact(&mut len4).ok()?;
        u64::from_be_bytes([0, 0, 0, 0, len4[0], len4[1], len4[2], len4[3]])
    };
    file.seek(SeekFrom::Current(layer_len as i64)).ok()?;

    // Only decode merged 8-bit planar composite when dimensions fit safely.
    if depth != 8 || width > 4096 || height > 4096 || !matches!(color_mode, 1 | 3 | 4) {
        return None;
    }
    let mut comp_bytes = [0u8; 2];
    file.read_exact(&mut comp_bytes).ok()?;
    let compression = u16::from_be_bytes(comp_bytes);
    let mut tail = Vec::new();
    file.take(64 * 1024 * 1024).read_to_end(&mut tail).ok()?;
    let image = decode_psd_image_data(
        &tail,
        version,
        width,
        height,
        channels,
        color_mode,
        compression,
    )?;
    Some((image, subtitle))
}

/// Scans a PSD Image Resources block for `8BIM` resource ID `1036` (Photoshop
/// 5+ JFIF thumbnail) or `1033` (Photoshop 4) and returns the raw JPEG slice.
fn extract_psd_thumbnail_jpeg(resources: &[u8]) -> Option<&[u8]> {
    let mut i = 0usize;
    while i + 12 <= resources.len() {
        let sig = &resources[i..i + 4];
        if sig != b"8BIM" && sig != b"8B64" {
            break;
        }
        let id = u16::from_be_bytes([resources[i + 4], resources[i + 5]]);
        i += 6;
        // Pascal string name padded to an even total byte count (including length byte).
        if i >= resources.len() {
            break;
        }
        let name_len = resources[i] as usize;
        let padded_name = (1 + name_len + 1) & !1;
        i += padded_name;
        if i + 4 > resources.len() {
            break;
        }
        let data_len =
            u32::from_be_bytes([resources[i], resources[i + 1], resources[i + 2], resources[i + 3]])
                as usize;
        i += 4;
        if i + data_len > resources.len() {
            break;
        }
        let data = &resources[i..i + data_len];
        if (id == 1036 || id == 1033) && data.len() > 28 {
            // Thumbnail resource header: 28 bytes; bytes 0..4 = format (1 = kJpegRGB).
            let format = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            if format == 1 {
                let jpeg = &data[28..];
                if jpeg.starts_with(&[0xFF, 0xD8]) {
                    return Some(jpeg);
                }
            }
        }
        i += (data_len + 1) & !1;
    }
    None
}

/// Decodes PSD Section 5 merged planar 8-bit image data (Raw `0` or PackBits RLE `1`).
fn decode_psd_image_data(
    data: &[u8],
    version: u16,
    width: u32,
    height: u32,
    channels: u16,
    color_mode: u16,
    compression: u16,
) -> Option<IconImage> {
    let w = width as usize;
    let h = height as usize;
    let plane_size = w.checked_mul(h)?;
    let need_channels = match color_mode {
        1 => 1usize,
        3 => (channels as usize).min(4).max(3),
        4 => 4usize,
        _ => return None,
    };
    if (channels as usize) < need_channels {
        return None;
    }

    let planes: Vec<Vec<u8>> = match compression {
        0 => {
            // Raw uncompressed planar data.
            if data.len() < plane_size * need_channels {
                return None;
            }
            (0..need_channels)
                .map(|c| data[c * plane_size..(c + 1) * plane_size].to_vec())
                .collect()
        }
        1 => {
            // PackBits RLE: row byte-counts table for ALL channels, followed by RLE rows.
            let count_bytes = if version == 2 { 4usize } else { 2usize };
            let total_rows = (channels as usize).checked_mul(h)?;
            let table_len = total_rows.checked_mul(count_bytes)?;
            if data.len() < table_len {
                return None;
            }
            let mut row_lens = Vec::with_capacity(total_rows);
            for r in 0..total_rows {
                let off = r * count_bytes;
                let len = if version == 2 {
                    u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
                        as usize
                } else {
                    u16::from_be_bytes([data[off], data[off + 1]]) as usize
                };
                row_lens.push(len);
            }
            let mut cursor = table_len;
            let mut out_planes = Vec::with_capacity(need_channels);
            for c in 0..need_channels {
                let mut plane = Vec::with_capacity(plane_size);
                for y in 0..h {
                    let rlen = row_lens[c * h + y];
                    if cursor + rlen > data.len() {
                        return None;
                    }
                    unpack_bits(&data[cursor..cursor + rlen], &mut plane, w);
                    cursor += rlen;
                }
                if plane.len() != plane_size {
                    plane.resize(plane_size, 255);
                }
                out_planes.push(plane);
            }
            out_planes
        }
        _ => return None,
    };

    let mut bgra = vec![0u8; plane_size * 4];
    for idx in 0..plane_size {
        let (r, g, b, a) = match color_mode {
            1 => {
                let v = planes[0][idx];
                (v, v, v, 255u8)
            }
            3 => {
                let a = if need_channels >= 4 {
                    planes[3][idx]
                } else {
                    255
                };
                (planes[0][idx], planes[1][idx], planes[2][idx], a)
            }
            4 => {
                // PSD CMYK stores inverted inks (0 = 100% ink, 255 = 0% ink).
                let c = planes[0][idx] as u32;
                let m = planes[1][idx] as u32;
                let y = planes[2][idx] as u32;
                let k = planes[3][idx] as u32;
                let r = ((c * k) / 255) as u8;
                let g = ((m * k) / 255) as u8;
                let b = ((y * k) / 255) as u8;
                (r, g, b, 255u8)
            }
            _ => (0, 0, 0, 255),
        };
        let dst = idx * 4;
        let alpha = u16::from(a);
        bgra[dst] = (u16::from(b) * alpha / 255) as u8;
        bgra[dst + 1] = (u16::from(g) * alpha / 255) as u8;
        bgra[dst + 2] = (u16::from(r) * alpha / 255) as u8;
        bgra[dst + 3] = a;
    }

    // Downscale large composites cleanly to <= 720px longest side.
    let longest = width.max(height);
    if longest > 720 {
        let scale = 720.0 / longest as f32;
        let dw = ((width as f32 * scale).round() as usize).max(1);
        let dh = ((height as f32 * scale).round() as usize).max(1);
        let scaled = resample(&bgra, w, h, dw, dh);
        return Some(IconImage {
            width: dw as u32,
            height: dh as u32,
            bgra: scaled,
        });
    }
    Some(IconImage {
        width,
        height,
        bgra,
    })
}

fn unpack_bits(src: &[u8], out: &mut Vec<u8>, expected_row: usize) {
    let start = out.len();
    let mut i = 0usize;
    while i < src.len() && out.len() - start < expected_row {
        let header = src[i] as i8;
        i += 1;
        if header >= 0 {
            let count = (header as usize + 1).min(src.len().saturating_sub(i));
            let take = count.min(expected_row - (out.len() - start));
            out.extend_from_slice(&src[i..i + take]);
            i += count;
        } else if header != -128 && i < src.len() {
            let count = ((1 - i32::from(header)) as usize).min(expected_row - (out.len() - start));
            let val = src[i];
            i += 1;
            out.resize(out.len() + count, val);
        }
    }
    let produced = out.len() - start;
    if produced < expected_row {
        out.resize(start + expected_row, 0);
    }
}

fn is_text(path: &Path) -> bool {
    if let Some(ext) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
    {
        return matches!(
            ext.as_str(),
            "txt" | "md" | "markdown" | "rs" | "toml" | "json" | "jsonc" | "jsonl" | "log"
                | "csv" | "tsv" | "ini" | "cfg" | "conf" | "env" | "yml" | "yaml" | "xml"
                | "svg" | "html" | "htm" | "css" | "scss" | "less" | "js" | "mjs" | "cjs"
                | "jsx" | "ts" | "tsx" | "py" | "pyw" | "rb" | "go" | "java" | "kt" | "swift"
                | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "php" | "lua" | "sql" | "sh"
                | "bash" | "zsh" | "fish" | "bat" | "cmd" | "ps1" | "psm1" | "lock" | "reg"
                | "inf" | "nfo" | "srt" | "vtt" | "ass" | "lrc" | "gitignore"
                | "gitattributes" | "editorconfig"
        );
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "readme" | "license" | "makefile" | "dockerfile" | ".gitignore" | ".env" | ".editorconfig"
            )
        })
}

fn detail_of(path: &Path) -> String {
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    format!("{}  ·  {}", crate::model::format_size(size), kind_name(path))
}

fn kind_name(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map_or_else(|| "文件".to_string(), |extension| extension.to_uppercase())
}

fn fit_inside(source: (f32, f32), room: (f32, f32)) -> (f32, f32) {
    if source.0 <= 0.0 || source.1 <= 0.0 {
        return room;
    }
    let scale = (room.0 / source.0).min(room.1 / source.1).min(1.0);
    (source.0 * scale, source.1 * scale)
}

/// A layered window and the DIB its pixels are written through.
///
/// The same mechanism the shell's menus use: `UpdateLayeredWindow` delivers the
/// bitmap, the position, the size and the visibility in one call, so there is
/// never a composed frame without the panel in it.
struct Layer {
    hwnd: HWND,
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Layer {
    fn new(hwnd: HWND) -> Result<Self> {
        // SAFETY: the screen DC is borrowed for the two calls that need it, and
        // every GDI object made here is released by `Drop`.
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let mut layer = Self {
                hwnd,
                screen,
                memory,
                bitmap: HBITMAP::default(),
                previous: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                width: 0,
                height: 0,
            };
            layer.reshape(WIDTH, HEIGHT)?;
            Ok(layer)
        }
    }

    fn present(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        pixels: &[u8],
        alpha: u8,
    ) -> Result<()> {
        let (width, height) = (width.max(1), height.max(1));
        // The buffer holds a full-size panel; a flight draws smaller frames
        // into its top-left corner and tells Windows to read only that much.
        if width > self.width || height > self.height {
            self.reshape(width.max(self.width), height.max(self.height))?;
        }
        let stride = self.width as usize * 4;
        let row_bytes = width as usize * 4;
        let rows = (pixels.len() / row_bytes).min(height as usize);
        // SAFETY: every row written is inside the DIB, which is `stride * height`
        // bytes and is only touched from this thread.
        unsafe {
            let base = self.bits;
            for row in 0..rows {
                let source = pixels.as_ptr().add(row * row_bytes);
                std::ptr::copy_nonoverlapping(source, base.add(row * stride), row_bytes);
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            // The flight fades the whole panel; the pixels keep their own alpha.
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: every handle passed here is live and owned by this struct.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                Some(self.screen),
                Some(&POINT { x, y }),
                Some(&SIZE {
                    cx: width,
                    cy: height,
                }),
                Some(self.memory),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                UPDATE_LAYERED_WINDOW_FLAGS(ULW_ALPHA.0),
            )
            .map_err(|error| {
                anyhow::anyhow!("UpdateLayeredWindow {width}x{height} at {x},{y}: {error}")
            })?;
        }
        // Shown after the bitmap, never before: a layered window's visible
        // content *is* its bitmap, so this is the step that makes it appear.
        // SAFETY: our own window; visibility only.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(self.hwnd, SW_SHOWNA);
        }
        Ok(())
    }

    #[allow(dead_code)]
    fn hide(&self) {
        // SAFETY: our own window.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn reshape(&mut self, width: i32, height: i32) -> Result<()> {
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: rows top down, the order every other buffer uses.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the header is initialized, the pointer is written by the call,
        // and the objects replace the ones released below.
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = SelectObject(self.memory, self.previous);
                let _ = DeleteObject(self.bitmap.into());
            }
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap =
                CreateDIBSection(Some(self.screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                    .context("a layered window needs a DIB to paint through")?;
            self.previous = SelectObject(self.memory, bitmap.into());
            self.bitmap = bitmap;
            self.bits = bits.cast();
            self.width = width;
            self.height = height;
        }
        Ok(())
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        // SAFETY: all three are GDI objects this struct created and still owns.
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = SelectObject(self.memory, self.previous);
                let _ = DeleteObject(self.bitmap.into());
            }
            let _ = DeleteDC(self.memory);
            let _ = ReleaseDC(None, self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_psd_resource_1036_jpeg_thumbnail() {
        let mut res = Vec::new();
        res.extend_from_slice(b"8BIM");
        res.extend_from_slice(&1036u16.to_be_bytes());
        res.extend_from_slice(&[0u8, 0u8]); // empty pascal name padded to 2 bytes
        let mut payload = vec![0u8; 28];
        payload[0..4].copy_from_slice(&1u32.to_be_bytes()); // kJpegRGB
        payload.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
        res.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        res.extend_from_slice(&payload);

        let jpeg = extract_psd_thumbnail_jpeg(&res).expect("should find 1036 jpeg");
        assert_eq!(&jpeg[0..4], &[0xFF, 0xD8, 0xFF, 0xE0]);
    }

    #[test]
    fn decodes_psd_raw_and_rle_rgb_composite() {
        // 2x1 RGB raw planar: pixel0=(200,100,50), pixel1=(10,20,30)
        let raw = [200u8, 10, 100, 20, 50, 30];
        let img = decode_psd_image_data(&raw, 1, 2, 1, 3, 3, 0).expect("raw psd");
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(&img.bgra[0..4], &[50, 100, 200, 255]);
        assert_eq!(&img.bgra[4..8], &[30, 20, 10, 255]);

        // 2x1 RGB PackBits RLE: each of 3 channels has 1 row of 2 repeated bytes
        let mut rle = Vec::new();
        // 3 row lengths (2 bytes each, value = 2 bytes per RLE row)
        for _ in 0..3 {
            rle.extend_from_slice(&2u16.to_be_bytes());
        }
        // R=255x2 (-1 => 0xFF), G=128x2, B=64x2
        rle.extend_from_slice(&[0xFF, 255, 0xFF, 128, 0xFF, 64]);
        let rle_img = decode_psd_image_data(&rle, 1, 2, 1, 3, 3, 1).expect("rle psd");
        assert_eq!(&rle_img.bgra[0..4], &[64, 128, 255, 255]);
        assert_eq!(&rle_img.bgra[4..8], &[64, 128, 255, 255]);
    }

    #[test]
    fn formats_video_durations_and_detects_code_files() {
        assert_eq!(format_duration(75.0), "01:15");
        assert_eq!(format_duration(3665.0), "1:01:05");
        assert!(is_text(Path::new("Cargo.toml")));
        assert!(is_text(Path::new("README")));
        assert!(is_text(Path::new("subtitles.srt")));
        assert!(!is_text(Path::new("design.psd")));
    }
}
