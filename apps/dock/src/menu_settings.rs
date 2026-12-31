//! The window behind "自定义右键菜单…".
//!
//! A window, not a menu. Every program that registers a context-menu verb adds
//! a row, and a list that grows has to scroll: a menu you dismiss and re-open
//! for each switch cannot hold it. This one stays, scrolls, and writes every
//! flip through to `desktop.json` as it happens.
//!
//! Drawn with the same glass and the same face as the menus it configures, so
//! it reads as part of the shell rather than a settings page bolted on.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicIsize, Ordering},
};

use anyhow::Result;
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Input::KeyboardAndMouse::VK_ESCAPE,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, IDC_ARROW,
                LoadCursorW, PostMessageW, RegisterClassW,
                SetCursor, SetForegroundWindow, WM_DESTROY,
                WS_EX_TOPMOST,
                WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_SETCURSOR, WNDCLASSW,
                WNDCLASS_STYLES,
                WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
};
use muelle_canvas::{Color, D2d, Paint, Quality, Radius, Rect as Shape, TextStyle, Weight};

use crate::{
    backdrop,
    gfx::{Gfx, Ink},
    layered::Layered,
    menu,
    menu_prefs::{self, Group, ROWS},
};

/// Logical size of the panel.
const W: f32 = 470.0;
const H: f32 = 620.0;
/// Header above the scroll viewport, footer below it.
const HEADER: f32 = 78.0;
const FOOTER: f32 = 66.0;
const PAD: f32 = 20.0;
/// How far the window's shadow reaches outside it, logical pixels. The bitmap
/// is this much larger than the window on every side, and the window is drawn
/// at that offset inside it.
const SHADOW_PAD: f32 = 16.0;
/// How far the shadow is pushed down, in logical pixels.
/// The same drop the desktop menu uses: two panels that sit next to each other
/// cannot disagree about where their shadow falls.
use crate::menu::SHADOW_DROP;
const SECTION: f32 = 30.0;
const ROW: f32 = 34.0;
const SWITCH_W: f32 = 38.0;
const SWITCH_H: f32 = 22.0;
const TITLE_SIZE: f32 = crate::type_scale::TITLE;
const LABEL_SIZE: f32 = crate::type_scale::STRONG;
const HINT_SIZE: f32 = crate::type_scale::CAPTION;

/// Posted to the desktop window after a flip, so it can persist the change.
const TO_OWNER: u32 = crate::desktop::WM_PREFS;

static WINDOW: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

struct Ui {
    window: Layered,
    /// Where the window stands: a repaint hands the pixels back through the
    /// same call that put it there, so it has to keep the corner.
    x: i32,
    y: i32,
    gfx: Gfx,
    owner: HWND,
    dark: bool,
    scale: f32,
    width: f32,
    height: f32,
    /// The desktop behind the window, taken when it opened.
    shot: Option<backdrop::Glass>,
    glass: bool,
    scroll: f32,
    /// Where a click lands, in content space (logical, from the first row).
    hits: Vec<Hit>,
    /// Header and footer controls, in window space: they do not scroll.
    buttons: Vec<Hit>,
    viewport_height: f32,
    content_height: f32,
}

#[derive(Clone)]
struct Hit {
    top: f32,
    height: f32,
    /// Horizontal span, logical. Rows take the whole width; the two footer
    /// buttons share the row and must not answer for each other.
    left: f32,
    right: f32,
    action: Action,
}

#[derive(Clone)]
enum Action {
    /// A switch: the row's key.
    Flip(String),
    ShowAll,
    Close,
}

/// Opens the window, or brings the one already open to the front.
pub fn open(gfx: &Gfx, owner: HWND, dark: bool, scale: f32) -> Result<()> {
    if is_open() {
        // Already up: bring it forward instead of stacking a second copy.
        let hwnd = WINDOW.load(Ordering::Acquire);
        // SAFETY: a window this module created and has not destroyed.
        unsafe {
            let _ = SetForegroundWindow(HWND(hwnd as *mut core::ffi::c_void));
        }
        return Ok(());
    }

    let hwnd = create_window(dark)?;
    let width = (W * scale).round().max(320.0);
    let height = (H * scale).round().max(360.0);
    let (x, y) = centred(hwnd, width, height);
    let glass = muelle_shell::system::transparency_enabled();
    let mut ui = Ui {
        window: Layered::new(hwnd)?,
        x,
        y,
        gfx: gfx.clone(),
        owner,
        dark,
        scale,
        width,
        height,
        // Taken before the window exists: what is behind the panel is what its
        // glass shows, and the moment it is on screen it is behind us.
        shot: if glass {
            backdrop::capture(x, y, width as i32, height as i32)
        } else {
            None
        },
        glass,
        scroll: 0.0,
        hits: Vec::new(),
        buttons: Vec::new(),
        viewport_height: (height - (HEADER * scale).round() - (FOOTER * scale).round())
            .max(60.0),
        content_height: 0.0,
    };
    // The first paint is also the call that shows the window, so the frame it
    // appears in is the finished panel.
    repaint(&mut ui)?;
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    UI.with(|slot| *slot.borrow_mut() = Some(ui));
    // SAFETY: our own window.
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

/// Repaints after a flip or a scroll.
pub fn refresh() {
    UI.with(|slot| {
        if let Some(ui) = slot.borrow_mut().as_mut()
            && let Err(error) = repaint(ui)
        {
            eprintln!("muelle: menú: {error:#}");
        }
    });
}

#[must_use]
pub fn is_open() -> bool {
    WINDOW.load(Ordering::Acquire) != 0
}

fn repaint(ui: &mut Ui) -> Result<()> {
    let (width, height) = (ui.width, ui.height);
    let scale = ui.scale;
    // Same arrangement as a menu panel: the bitmap carries the shadow, so it
    // is larger than the window by the shadow's reach on every side.
    let pad = (SHADOW_PAD * scale).round();
    let (surface, surface_height) = (width + pad * 2.0, height + pad * 2.0);
    let mut hits = Vec::new();
    let mut buttons = Vec::new();
    let mut content_height = 0.0f32;
    let pixels = ui.gfx.device().paint_pixels(
        surface as u32,
        surface_height as u32,
        1.0,
        (pad, pad),
        |canvas| paint(ui, canvas, &mut hits, &mut buttons, &mut content_height),
    )?;
    ui.hits = hits;
    ui.buttons = buttons;
    ui.content_height = content_height;
    let limit = (content_height - ui.viewport_height).max(0.0) / scale;
    ui.scroll = ui.scroll.clamp(0.0, limit);
    ui.window.present(
        ui.x - pad as i32,
        ui.y - pad as i32,
        surface as i32,
        surface_height as i32,
        &pixels,
    )
}

/// Paints the window and, in the same pass, records where its controls are.
///
/// One pass for both is what keeps the picture and the hit boxes from drifting
/// apart: a row is drawn at the same `y` that a click is tested against.
fn paint(
    ui: &Ui,
    canvas: &D2d,
    hits: &mut Vec<Hit>,
    buttons: &mut Vec<Hit>,
    content_height: &mut f32,
) -> Result<()> {
    let scale = ui.scale;
    let px = |value: f32| (value * scale).round();
    let ink = if ui.dark { Ink::Light } else { Ink::Dark };
    let width = ui.width / scale;
    let bounds = Shape::new(0.0, 0.0, ui.width, ui.height);

    // The shadow first, so the glass is painted over it and the pane keeps its
    // own colour instead of a shadowed one.
    menu::cast_shadow(
        canvas,
        bounds,
        px(10.0),
        px(SHADOW_PAD),
        (SHADOW_DROP * scale).round(),
    )?;

    // Glass, the same recipe as a menu panel: the desktop as it was when the
    // window opened, then the tint, both cut to the window's rounded outline.
    let mut outline = canvas.path()?;
    outline.rounded_rect(bounds, px(10.0));
    let mask = outline.build()?;
    canvas.push_mask(&mask, bounds, 1.0)?;
    if let Some(shot) = &ui.shot {
        canvas.image(&shot.bgra, shot.width, shot.height, bounds, Quality::Cubic)?;
    }
    let tone = crate::glass::Tone::of(ui.dark);
    let tint = if ui.glass {
        crate::glass::tint(tone)
    } else {
        crate::glass::opaque(tone)
    };
    canvas.fill_rect(bounds, &Paint::solid(menu::paint_color(tint)))?;
    canvas.pop_mask();

    // The list scrolls inside the band between header and footer; nothing is
    // drawn over the header or under the footer.
    let viewport_top = px(HEADER);
    let viewport_height = (ui.height - px(HEADER) - px(FOOTER)).max(1.0);
    canvas.push_clip(Shape::new(0.0, viewport_top, ui.width, viewport_height));

    // Content space is logical and starts at the first heading; the scroll is
    // taken out here so every row below can be placed in it.
    let at = |y: f32| viewport_top + px(y - ui.scroll);
    let mut y = 0.0f32;

    let heading = |canvas: &D2d, y: &mut f32, text: &str| -> Result<()> {
        let run = ui.gfx.text_run(text, scale, crate::type_scale::LABEL, Weight::Semibold, None)?;
        canvas.text(
            &run.text,
            Shape::new(px(PAD), at(*y + 12.0), run.width, run.height),
            &style(scale, crate::type_scale::LABEL, Weight::Semibold),
            &Paint::solid(ink.color().with_alpha(ink.alpha() * 0.6)),
        )?;
        *y += SECTION;
        Ok(())
    };

    // A hint that has to wrap: one box of text, drawn at the panel's width.
    let note = |canvas: &D2d, y: &mut f32, text: &str| -> Result<()> {
        let run = ui.gfx.text_run(
            text,
            scale,
            HINT_SIZE,
            Weight::Regular,
            Some(px(width - PAD * 2.0)),
        )?;
        canvas.text(
            &run.text,
            Shape::new(px(PAD), at(*y + 6.0), run.width, run.height),
            &style(scale, HINT_SIZE, Weight::Regular),
            &Paint::solid(ink.color().with_alpha(ink.alpha() * 0.6)),
        )?;
        *y += run.height / scale + 12.0;
        Ok(())
    };

    let row = |canvas: &D2d,
                   y: &mut f32,
                   hits: &mut Vec<Hit>,
                   text: &str,
                   on: bool,
                   action: Action|
     -> Result<()> {
        let run = ui.gfx.text_run(
            text,
            scale,
            LABEL_SIZE,
            Weight::Medium,
            Some(px(width - PAD * 2.0 - SWITCH_W - 14.0)),
        )?;
        canvas.text(
            &run.text,
            Shape::new(
                px(PAD),
                at(*y + (ROW - run.height / scale) / 2.0),
                run.width,
                run.height,
            ),
            &style(scale, LABEL_SIZE, Weight::Medium),
            &Paint::solid(ink.color().with_alpha(ink.alpha())),
        )?;
        switch(
            canvas,
            px(width - PAD - SWITCH_W),
            at(*y + (ROW - SWITCH_H) / 2.0),
            on,
            scale,
        )?;
        hits.push(Hit {
            top: *y,
            height: ROW,
            left: 0.0,
            right: width,
            action,
        });
        *y += ROW;
        Ok(())
    };

    for group in [Group::File, Group::Desktop] {
        heading(
            canvas,
            &mut y,
            match group {
                Group::File => "文件与文件夹",
                Group::Desktop => "桌面空白处",
            },
        )?;
        for (key, label, which) in ROWS {
            if *which != group {
                continue;
            }
            row(
                canvas,
                &mut y,
                hits,
                label,
                menu_prefs::visible(key),
                Action::Flip((*key).to_owned()),
            )?;
        }
        y += 8.0;
    }

    heading(canvas, &mut y, "第三方程序")?;
    note(
        canvas,
        &mut y,
        "见过的程序都记在这儿，默认全开；不再用的关掉就行。",
    )?;
    let verbs = menu_prefs::verb_rows();
    for (verb, label) in verbs {
        let key = format!("verb:{verb}");
        row(
            canvas,
            &mut y,
            hits,
            &label,
            menu_prefs::visible(&key),
            Action::Flip(key),
        )?;
    }
    // Room under the last row so it does not sit against the footer's edge.
    y += 10.0;
    *content_height = y * scale;
    canvas.pop_clip();

    title(ui, canvas, ink)?;
    *buttons = footer(ui, canvas, ink, width)?;
    Ok(())
}

fn style(scale: f32, size: f32, weight: Weight) -> TextStyle {
    TextStyle::new(crate::gfx::interface_font(), size * scale).weight(weight)
}

fn title(ui: &Ui, canvas: &D2d, ink: Ink) -> Result<()> {
    let scale = ui.scale;
    let px = |value: f32| (value * scale).round();
    let width = ui.width / scale;
    let run = ui
        .gfx
        .text_run("自定义右键菜单", scale, TITLE_SIZE, Weight::Semibold, None)?;
    canvas.text(
        &run.text,
        Shape::new(px(PAD), px(18.0), run.width, run.height),
        &style(scale, TITLE_SIZE, Weight::Semibold),
        &Paint::solid(ink.color().with_alpha(ink.alpha())),
    )?;
    let note = ui.gfx.text_run(
        "关掉的行立刻从菜单里消失。新装的程序只要右键一次，就会自动加进来。",
        scale,
        HINT_SIZE,
        Weight::Regular,
        Some(px(width - PAD * 2.0)),
    )?;
    canvas.text(
        &note.text,
        Shape::new(px(PAD), px(42.0), note.width, note.height),
        &style(scale, HINT_SIZE, Weight::Regular),
        &Paint::solid(ink.color().with_alpha(ink.alpha() * 0.6)),
    )?;
    Ok(())
}

fn footer(ui: &Ui, canvas: &D2d, ink: Ink, width: f32) -> Result<Vec<Hit>> {
    let scale = ui.scale;
    let px = |value: f32| (value * scale).round();
    let top = ui.height / scale - FOOTER;
    let pill_h = px(32.0);
    let pill_y = px(top + 12.0);
    // A hairline for the secondary button: white on dark, black on light, weak
    // enough to read as an outline rather than a second filled control.
    let rim = if ui.dark {
        Color::from_rgba8(255, 255, 255, 44)
    } else {
        Color::from_rgba8(0, 0, 0, 38)
    };

    // Secondary: "show everything again", the undo for twenty switches.
    let reset = ui
        .gfx
        .text_run("全部显示", scale, LABEL_SIZE, Weight::Medium, None)?;
    let reset_w = px(reset.width / scale + 28.0);
    let reset_x = px(PAD);
    canvas.stroke_rounded(
        Shape::new(reset_x + 0.5, pill_y + 0.5, reset_w - 1.0, pill_h - 1.0),
        Radius::circular(pill_h / 2.0),
        &Paint::solid(rim),
        1.0,
    )?;
    canvas.text(
        &reset.text,
        Shape::new(
            (reset_x + (reset_w - reset.width) / 2.0).round(),
            (pill_y + (pill_h - reset.height) / 2.0).round(),
            reset.width,
            reset.height,
        ),
        &style(scale, LABEL_SIZE, Weight::Medium),
        &Paint::solid(ink.color().with_alpha(ink.alpha())),
    )?;

    let done = ui.gfx.text_run("完成", scale, LABEL_SIZE, Weight::Medium, None)?;
    let pill_w = px(done.width / scale + 40.0);
    let pill_x = px(width - PAD) - pill_w;
    canvas.fill_rounded(
        Shape::new(pill_x, pill_y, pill_w, pill_h),
        Radius::circular(pill_h / 2.0),
        &Paint::solid(Color::from_rgba8(10, 132, 255, 240)),
    )?;
    canvas.text(
        &done.text,
        Shape::new(
            (pill_x + (pill_w - done.width) / 2.0).round(),
            (pill_y + (pill_h - done.height) / 2.0).round(),
            done.width,
            done.height,
        ),
        &style(scale, LABEL_SIZE, Weight::Medium),
        &Paint::solid(Ink::Light.color()),
    )?;

    // Each button answers for its own span only: the row is shared, and
    // whichever is listed first would otherwise swallow the other's clicks.
    Ok(vec![
        Hit {
            top: pill_y / scale,
            height: pill_h / scale,
            left: reset_x / scale,
            right: (reset_x + reset_w) / scale,
            action: Action::ShowAll,
        },
        Hit {
            top: pill_y / scale,
            height: pill_h / scale,
            left: pill_x / scale,
            right: (pill_x + pill_w) / scale,
            action: Action::Close,
        },
    ])
}

/// A macOS-style switch: a pill that fills when on, with the knob at either end.
fn switch(canvas: &D2d, x: f32, y: f32, on: bool, scale: f32) -> Result<()> {
    let width = (SWITCH_W * scale).round();
    let height = (SWITCH_H * scale).round();
    let knob = height - 4.0 * scale;
    let radius = height / 2.0;
    let bounds = Shape::new(x, y, width, height);
    if on {
        canvas.fill_rounded(
            bounds,
            Radius::circular(radius),
            &Paint::solid(Color::from_rgba8(10, 132, 255, 255)),
        )?;
    } else {
        canvas.fill_rounded(
            bounds,
            Radius::circular(radius),
            &Paint::solid(Color::from_rgba8(128, 128, 128, 104)),
        )?;
        canvas.stroke_rounded(
            Shape::new(x + 0.5, y + 0.5, width - 1.0, height - 1.0),
            Radius::circular(radius),
            &Paint::solid(Color::from_rgba8(0, 0, 0, 26)),
            1.0,
        )?;
    }
    let knob_x = if on {
        x + width - knob - 2.0 * scale
    } else {
        x + 2.0 * scale
    };
    canvas.fill_ellipse(
        Shape::new(knob_x, y + 2.0 * scale, knob, knob),
        &Paint::solid(Color::from_rgba8(255, 255, 255, 252)),
    )
}

fn create_window(_dark: bool) -> Result<HWND> {
    use std::sync::OnceLock;
    static CLASS: OnceLock<()> = OnceLock::new();
    // SAFETY: the class is registered once with a procedure that lives for the
    // whole process; the window is configured before it is shown.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaMenuSettings");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                // No `CS_DROPSHADOW`: it casts from the window's rectangle, and
                // this window is layered, so its rounded corners would come out
                // square. `menu::cast_shadow` paints it instead.
                style: WNDCLASS_STYLES::default(),
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            // Topmost like the menus: the shell's own surfaces must not hide
            // behind whatever window happens to be in front.
            // Layered: pixels, position and visibility reach Windows in one
            // call, so there is no frame of this window without its content.
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Winova"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(hwnd)
    }
}

/// Centre of the owner's monitor, in device pixels.
fn centred(hwnd: HWND, width: f32, height: f32) -> (i32, i32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a live MONITORINFO of the size it declares.
    let ok = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info)
    };
    if !ok.as_bool() {
        return (200, 120);
    }
    let area = info.rcWork;
    (
        area.left + ((area.right - area.left) as f32 - width) as i32 / 2,
        area.top + ((area.bottom - area.top) as f32 - height) as i32 / 2,
    )
}

/// The control under a point, in logical client units.
fn hit(ui: &Ui, x: f32, y: f32) -> Option<Action> {
    // Footer buttons first: their hit boxes carry their own span, so a click on
    // one cannot be answered by the other.
    for button in &ui.buttons {
        if y >= button.top && y < button.top + button.height && x >= button.left && x <= button.right
        {
            return Some(button.action.clone());
        }
    }
    let viewport_top = HEADER;
    let viewport_bottom = viewport_top + ui.viewport_height / ui.scale;
    if y < viewport_top || y >= viewport_bottom {
        return None;
    }
    for entry in &ui.hits {
        let top = viewport_top + entry.top - ui.scroll;
        if y >= top && y < top + entry.height && x >= entry.left && x <= entry.right {
            return Some(entry.action.clone());
        }
    }
    None
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let client = POINT {
                x: (l.0 & 0xFFFF) as i16 as i32,
                y: ((l.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let action = UI.with(|slot| {
                let borrow = slot.borrow();
                let ui = borrow.as_ref()?;
                // The window is larger than the pane by the shadow's reach, so
                // a client point is that much above and left of the pane.
                let pad = (SHADOW_PAD * ui.scale).round();
                hit(
                    ui,
                    (client.x as f32 - pad) / ui.scale,
                    (client.y as f32 - pad) / ui.scale,
                )
            });
            match action {
                Some(Action::Flip(key)) => {
                    menu_prefs::flip(&key);
                    refresh();
                    notify();
                }
                Some(Action::ShowAll) => {
                    menu_prefs::show_all();
                    refresh();
                    notify();
                }
                Some(Action::Close) => {
                    // SAFETY: our own window.
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            UI.with(|slot| {
                if let Some(ui) = slot.borrow_mut().as_mut() {
                    let limit = (ui.content_height - ui.viewport_height).max(0.0) / ui.scale;
                    ui.scroll = (ui.scroll - delta * ROW * 1.5).clamp(0.0, limit);
                }
            });
            // The panel is one bitmap: a scroll is a repaint, not a nudge.
            refresh();
            LRESULT(0)
        }
        WM_KEYDOWN if w.0 as u32 == VK_ESCAPE.0 as u32 => {
            // SAFETY: our own window.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // SAFETY: the stock arrow is owned by Windows.
            if let Ok(arrow) = unsafe { LoadCursorW(None, IDC_ARROW) } {
                unsafe { SetCursor(Some(arrow)) };
            }
            LRESULT(1)
        }
        WM_DESTROY => {
            WINDOW.store(0, Ordering::Release);
            UI.with(|slot| *slot.borrow_mut() = None);
            LRESULT(0)
        }
        _ => {
            // SAFETY: default handling for our own window.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
    }
}

/// Tells the desktop window to persist what the switches now hold.
fn notify() {
    let owner = UI.with(|slot| slot.borrow().as_ref().map(|ui| ui.owner));
    let Some(owner) = owner else {
        return;
    };
    if owner.0.is_null() {
        return;
    }
    // SAFETY: our own window; posting only.
    unsafe {
        let _ = PostMessageW(Some(owner), TO_OWNER, WPARAM(0), LPARAM(0));
    }
}
