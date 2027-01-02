//! Genie animation: a window flies into the dock when minimized and back out
//! when restored from the dock.
//!
//! Windows cannot deform another app's window, Windows 11 ignores the shell's
//! minimize-target hint, and a minimized window can no longer be captured. So,
//! to minimize:
//!
//! 1. one live DWM thumbnail is shown exactly where the window was (nothing
//!    changes on screen);
//! 2. at the same moment a worker thread copies that rectangle from the
//!    screen: a snapshot, as macOS also uses for its genie;
//! 3. the snapshot becomes one composition surface shared by thin horizontal
//!    strips (plain composition visuals) that follow the genie curves
//!    (`muelle_core::genie`), and they start flying at once;
//! 4. the stand-in stays under them for two more frames: composition commits
//!    asynchronously while DWM drops a thumbnail on the very next frame, and
//!    removing it at once left a frame with neither, a visible flash.
//!
//! The stand-in goes up before the dock even knows where the window will land
//! (`Flight::start`, then `Flight::aim`): the window has already vanished, and
//! every millisecond until the stand-in shows is a flash of the desktop.
//!
//! Until the strips move, the window just sits there, and that pause reads as
//! lag. It is the screen copy, 30-80 ms that GDI takes whatever the size, so
//! nothing else waits on it: no frames are counted before it, and none after.
//! Waiting two frames on each side used to add up to about 200 ms.
//!
//! The dock does not move the strips itself. Each strip gets two expression
//! animations (offset and scale) that read two shared values, `bend` and
//! `shift`, and those two are keyframe animations: the system compositor runs
//! the whole flight on its own thread at the display's refresh rate. Placing
//! ~300 strips from the UI thread every frame was measured at 8-10 ms a frame
//! and made the compositor skip every other refresh.
//!
//! To restore, the same strips play backwards from a quarter-size copy of that
//! snapshot (a [`Snapshot`], kept while the window is minimized), and the real
//! window is restored underneath once they reach full size. A window that was
//! not minimized with the genie has no snapshot and restores without it.
//!
//! Many DWM thumbnails instead of a snapshot were measured and rejected: DWM
//! drops frames beyond about 16 of them (plan section 8).
//!
//! Everything lives on a transparent overlay window that exists only while
//! the animation runs. The system's own minimize animation must already be
//! off for the window (see `App::calm_windows`): it starts before the dock
//! hears about the minimize and cannot be cancelled afterwards.

use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering},
        mpsc::{Receiver, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_core::genie::{Edges, Genie};
use muelle_shell::{icons::IconImage, screen, system::uses_light_theme, tracker};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    UI::Composition::{
        CompositionBatchCompletedEventArgs, CompositionBatchTypes, CompositionPropertySet,
        CompositionScopedBatch, CompositionStretch, ContainerVisual, Desktop::DesktopWindowTarget,
        SpriteVisual,
    },
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
                DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmFlush, DwmRegisterThumbnail,
                DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
            },
        },
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, GetClassNameW,
            GetWindowDisplayAffinity, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST,
            IsWindowVisible, LWA_ALPHA, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetLayeredWindowAttributes,
            SetWindowDisplayAffinity, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
            WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{BOOL, HSTRING, IInspectable, Interface, h, w},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{gfx::Gfx, window_frame};

const DURATION_SECONDS: f32 = muelle_core::motion::duration::FLIGHT;
/// Screen rows per strip: the edge of the funnel steps by at most a few pixels.
const STRIP_ROWS: u32 = 3;
const MAX_STRIPS: u32 = 400;
/// Samples of the bend and slide curves handed to the compositor, which
/// interpolates between them at the display's refresh rate.
const KEYFRAMES: u32 = 30;
/// Extra source rows each strip draws below itself. Strips sit at fractional
/// positions while they fly; overlapping the next one (same pixels) leaves no
/// seam between their antialiased edges.
const OVERLAP_ROWS: f32 = 1.0;
/// How long a minimize waits to learn its dock slot before giving up. The
/// dock is rebuilding its scene at that moment, so the slot can arrive a few
/// frames late; the flight stays invisible but alive until then.
const AIM_WAIT: Duration = Duration::from_millis(120);
/// Frames the strips and the stand-in overlap before the stand-in goes.
const HANDOVER_FRAMES: u32 = 5;
/// The dock's own thumbnail fades in over the last part of the animation.
const LANDING_START: f32 = 0.8;
/// How long the last frame of a restore stays up, so the real window has
/// certainly appeared underneath it.
const SETTLE: Duration = Duration::from_millis(120);
/// A safety net if Windows drops the scoped-batch completion event.
const ANIMATION_EVENT_FALLBACK: Duration = Duration::from_millis(600);
/// Abandon a stalled screen copy instead of keeping its overlay and frame loop alive.
const CAPTURE_TIMEOUT: Duration = Duration::from_millis(750);
const FLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
/// Several windows can be minimized in quick succession. One outstanding
/// screen copy per flight would otherwise make the second and third lose
/// their animation entirely; four is enough for a burst of clicks while
/// keeping GDI work bounded.
const MAX_CAPTURES: u8 = 4;
static CAPTURE_BUSY: AtomicU8 = AtomicU8::new(0);
static CAPTURE_SCREEN_LOCK: Mutex<()> = Mutex::new(());
static CAPTURING_STAND: AtomicIsize = AtomicIsize::new(0);

/// `true` while any flight stand-in is waiting for its isolated screen copy.
#[must_use]
pub fn is_capturing() -> bool {
    CAPTURE_BUSY.load(Ordering::Acquire) > 0
}

/// The `WinovaFlight` stand-in HWND currently being photographed, or `0`.
#[must_use]
pub fn capturing_stand() -> isize {
    CAPTURING_STAND.load(Ordering::Acquire)
}

/// Own shell overlays that must stay out of a flight stand-in's screen copy
/// (including other concurrent `WinovaFlight` stages and `WinovaMenuBar`).
const STAND_CAPTURE_EXCLUDED: &[&str] = &[
    "WinovaFlight",
    "WinovaMenuBar",
    "WinovaControlCenter",
    "WinovaNetwork",
    "WinovaNotifications",
    "WinovaHud",
    "WinovaMenu",
    "WinovaMenuSettings",
    "WinovaSearch",
    "WinovaLaunchpad",
    "WinovaMultiWindowView",
];

struct StandCaptureGuard {
    excluded: Vec<HWND>,
}

impl StandCaptureGuard {
    fn enter(stand_raw: isize) -> Self {
        CAPTURING_STAND.store(stand_raw, Ordering::Release);
        let stand = HWND(stand_raw as *mut _);
        let mut state = (stand_raw, Vec::<HWND>::new());
        // SAFETY: `state` outlives `EnumWindows` and is only accessed on this
        // thread while `CAPTURE_SCREEN_LOCK` serializes flight captures.
        unsafe {
            let _ = SetWindowDisplayAffinity(stand, WDA_NONE);
            let _ = EnumWindows(
                Some(collect_other_overlays),
                LPARAM((&raw mut state) as isize),
            );
            for window in &state.1 {
                let _ = SetWindowDisplayAffinity(*window, WDA_EXCLUDEFROMCAPTURE);
            }
            // Wait one DWM frame so `ShowWindow(stand)`, `HWND_TOPMOST`, and
            // all display-affinity exclusions are live before `BitBlt` reads.
            let _ = DwmFlush();
        }
        Self { excluded: state.1 }
    }
}

impl Drop for StandCaptureGuard {
    fn drop(&mut self) {
        // SAFETY: Handles belong to this process and were excluded in `enter`.
        unsafe {
            for window in &self.excluded {
                let _ = SetWindowDisplayAffinity(*window, WDA_NONE);
            }
        }
        CAPTURING_STAND.store(0, Ordering::Release);
    }
}

unsafe extern "system" fn collect_other_overlays(window: HWND, param: LPARAM) -> BOOL {
    // SAFETY: `param` points to `(stand_raw, Vec<HWND>)` on the caller stack.
    let (stand_raw, found) = unsafe { &mut *(param.0 as *mut (isize, Vec<HWND>)) };
    if window.0 as isize == *stand_raw {
        return BOOL::from(true);
    }
    // SAFETY: Read-only queries on the live window supplied by `EnumWindows`.
    let ours = unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&raw mut pid));
        pid == std::process::id()
    };
    if !ours || !unsafe { IsWindowVisible(window).as_bool() } {
        return BOOL::from(true);
    }
    let mut name = [0u16; 64];
    let length = unsafe { GetClassNameW(window, &mut name) };
    if length <= 0 {
        return BOOL::from(true);
    }
    let class = String::from_utf16_lossy(&name[..length as usize]);
    if STAND_CAPTURE_EXCLUDED.contains(&class.as_str()) {
        let mut affinity = WDA_NONE.0;
        unsafe {
            let _ = GetWindowDisplayAffinity(window, &raw mut affinity);
        }
        if affinity != WDA_EXCLUDEFROMCAPTURE.0 {
            found.push(window);
        }
    }
    BOOL::from(true)
}

/// Captures `visible` while isolating `stand_raw` from other concurrent flight
/// stand-ins and shell overlays, after flushing DWM composition.
fn capture_stand_rect(stand_raw: isize, visible: RECT) -> Option<IconImage> {
    let _lock = CAPTURE_SCREEN_LOCK.lock().ok()?;
    let _guard = StandCaptureGuard::enter(stand_raw);
    screen::capture(visible)
}

struct CapturePermit;

impl CapturePermit {
    fn acquire() -> Option<Self> {
        CAPTURE_BUSY
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used < MAX_CAPTURES).then_some(used + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for CapturePermit {
    fn drop(&mut self) {
        _ = CAPTURE_BUSY.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a minimized window looked like, to fly it back out of the dock.
/// Half the resolution in each direction: a quarter of the memory, and the
/// softness does not show in a half-second animation.
pub struct Snapshot {
    image: IconImage,
    /// Where the window was, in screen coordinates.
    window: RECT,
}

impl Snapshot {
    /// Width of the window divided by its height.
    pub fn aspect(&self) -> f32 {
        let window = self.window;
        (window.right - window.left) as f32 / (window.bottom - window.top).max(1) as f32
    }
}

struct Piece {
    visual: SpriteVisual,
    /// First source row and row count, in snapshot pixels.
    top: f32,
    rows: f32,
}

struct Captured {
    image: IconImage,
    restore: IconImage,
}

enum Phase {
    /// The stand-in thumbnail is on screen while a worker copies the screen.
    Standing {
        thumbnail: isize,
        shot: Receiver<Option<Captured>>,
        started: Instant,
    },
    Flying {
        start: Instant,
        /// Kept alive: the compositor uses this to signal the true endpoint.
        animation: FlightAnimation,
        /// The stand-in of a minimize and the frames it has overlapped the
        /// strips, until they are certainly on screen.
        stand_in: Option<(isize, u32)>,
    },
    /// A restore has reached full size and waits for the real window.
    Settling { until: Instant },
}

/// Owns the property set and animation batch until the compositor confirms
/// every keyframe has finished.
struct FlightAnimation {
    _drive: CompositionPropertySet,
    _batch: CompositionScopedBatch,
    completed: Arc<AtomicBool>,
}

pub struct Flight {
    /// The window being minimized or restored.
    pub hwnd: isize,
    created_at: Instant,
    foreground: isize,
    overlay: HWND,
    /// The window under the overlay that holds a minimize's stand-in.
    stand: Option<HWND>,
    root: ContainerVisual,
    /// The monitor the overlay covers.
    screen: RECT,
    genie: Genie,
    /// The dock slot is known (a minimize learns it a little after it starts).
    aimed: bool,
    phase: Phase,
    /// Out of the dock instead of into it.
    restoring: bool,
    /// The real window still has to be restored (restore flights only).
    restore_pending: bool,
    /// Reduced restore pixels prepared on the capture worker.
    captured: Option<(IconImage, RECT)>,
    /// Which pre-built composition stage this flight owns until it ends.
    stage: usize,
    /// The live window has been moved off screen once the strips took over.
    live_parked: bool,
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Standard forwarding; the overlay handles no messages itself.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn is_empty(rect: RECT) -> bool {
    rect.right <= rect.left || rect.bottom <= rect.top
}

/// Averages each 2×2 block of pixels into one.
fn halved(image: &IconImage) -> IconImage {
    let (width, height) = ((image.width / 2).max(1), (image.height / 2).max(1));
    let stride = image.width as usize * 4;
    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        // The last row or column of a one-pixel-wide image pairs with itself.
        let upper = (y * 2).min(image.height as usize - 1) * stride;
        let lower = (y * 2 + 1).min(image.height as usize - 1) * stride;
        for x in 0..width as usize {
            let left = (x * 2).min(image.width as usize - 1) * 4;
            let right = (x * 2 + 1).min(image.width as usize - 1) * 4;
            for channel in 0..4 {
                let sum = u16::from(image.bgra[upper + left + channel])
                    + u16::from(image.bgra[upper + right + channel])
                    + u16::from(image.bgra[lower + left + channel])
                    + u16::from(image.bgra[lower + right + channel]);
                bgra.push((sum / 4) as u8);
            }
        }
    }
    IconImage {
        width,
        height,
        bgra,
    }
}

/// A transparent, click-through window that covers `screen` during a flight.
fn create_window(screen: RECT) -> Option<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let class = w!("WinovaFlight");
    // SAFETY: Standard class registration and window creation on the UI
    // thread; the window is destroyed here on failure, or by `Flight::drop`.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            }) != 0
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        // A layered window composes nothing until its alpha is set: without
        // this the whole flight is invisible.
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        // Full screen, and a rounded corner here would reveal the desktop.
        window_frame::apply(hwnd, !uses_light_theme(), false);
        Some(hwnd)
    }
}

/// The windows a flight draws on, made once and reused.
///
/// A minimize has about one frame between the window vanishing and the
/// desktop showing, and making two windows (and a composition target onto one
/// of them) does not fit in it. So both windows exist from the start, hidden,
/// and a flight only registers the thumbnail and shows them.
pub struct FlightStage {
    /// Where the strips are drawn.
    overlay: HWND,
    /// Just under it, holding the thumbnail that covers a minimize.
    stand: HWND,
    /// Kept alive: it owns the overlay's visual tree.
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    /// The monitor rectangle the windows were made for.
    screen: RECT,
}

impl FlightStage {
    pub fn new(gfx: &Gfx, screen: RECT) -> Option<Self> {
        let stand = create_window(screen)?;
        // SAFETY: Both windows are created here; the stand-in is destroyed on
        // failure, and both by `Drop`.
        let Some((overlay, target, root)) = create_overlay(gfx, screen) else {
            unsafe {
                let _ = DestroyWindow(stand);
            }
            return None;
        };
        // The copy surface is made here, at startup, not during a minimize.
        screen::prewarm(screen);
        Some(Self {
            overlay,
            stand,
            _target: target,
            root,
            screen,
        })
    }

    /// Prepares the stage for a flight over `screen`: the strips of the last
    /// one go, and both windows follow the monitor if it changed.
    fn begin(&mut self, screen: RECT) {
        if self.screen != screen {
            self.screen = screen;
            let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
            // SAFETY: Our own live windows; only their place and size change.
            unsafe {
                for window in [self.overlay, self.stand] {
                    let _ = SetWindowPos(
                        window,
                        None,
                        screen.left,
                        screen.top,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
        if let Ok(children) = self.root.Children() {
            let _ = children.RemoveAll();
        }
    }
}

impl Drop for FlightStage {
    fn drop(&mut self) {
        // SAFETY: Our own windows, destroyed once, at shutdown.
        unsafe {
            let _ = DestroyWindow(self.stand);
            let _ = DestroyWindow(self.overlay);
        }
    }
}

/// The window the strips are drawn on, with the root of its visual tree.
fn create_overlay(gfx: &Gfx, screen: RECT) -> Option<(HWND, DesktopWindowTarget, ContainerVisual)> {
    let overlay = create_window(screen)?;
    // SAFETY: `overlay` is the live window created above; it is destroyed
    // here on failure, or by `Flight::drop`.
    unsafe {
        let tree = || -> Result<(DesktopWindowTarget, ContainerVisual)> {
            let target = gfx
                .compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(overlay, true)?;
            let root = gfx.compositor.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
            target.SetRoot(&root)?;
            Ok((target, root))
        };
        match tree() {
            Ok((target, root)) => Some((overlay, target, root)),
            Err(_) => {
                let _ = DestroyWindow(overlay);
                None
            }
        }
    }
}

/// Cuts `image` into the strips of a window `window_height` screen pixels tall.
fn cut(
    gfx: &Gfx,
    root: &ContainerVisual,
    image: &IconImage,
    window_height: u32,
) -> Result<Vec<Piece>> {
    let surface = gfx.image_surface(image)?;
    let count = (window_height / STRIP_ROWS).clamp(1, MAX_STRIPS);
    // A full-size image is cut on whole rows, so the first frame matches the
    // screen exactly; a reduced one on fractions, so every strip is stretched
    // by the same amount.
    let exact = image.height == window_height;
    let row = |index: u32| {
        let row = index as f32 * image.height as f32 / count as f32;
        if exact { row.floor() } else { row }
    };
    let compositor = &gfx.compositor;
    let children = root.Children()?;
    (0..count)
        .map(|index| {
            let (top, rows) = (row(index), row(index + 1) - row(index));
            let brush = compositor.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::None)?;
            brush.SetHorizontalAlignmentRatio(0.0)?;
            brush.SetVerticalAlignmentRatio(0.0)?;
            // Bring this strip's first row to the top of the visual.
            brush.SetTransformMatrix(Matrix3x2::translation(0.0, -top))?;
            // The visual has the strip's natural size; its animated scale
            // squeezes it into place.
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetSize(Vector2 {
                X: image.width as f32,
                Y: rows + OVERLAP_ROWS,
            })?;
            visual.SetBrush(&brush)?;
            children.InsertAtTop(&visual)?;
            Ok(Piece { visual, top, rows })
        })
        .collect()
}

/// Hands the flight to the compositor: every strip follows `genie` for
/// `DURATION_SECONDS`, into the slot or (`reverse`) out of it.
///
/// The expressions are `Genie::frame` written for the compositor: a strip's
/// top is its resting row plus `shift`, its bottom stops at the slot, and its
/// sides follow the cosine funnel scaled by `bend`.
/// Ties every strip to two shared values, `bend` and `shift`, set to the
/// first frame of the flight (the window, or the slot when `reverse`); the
/// strips stay still until [`launch`] animates those values.
fn bind(
    gfx: &Gfx,
    genie: &Genie,
    pieces: &[Piece],
    image: (f32, f32),
    reverse: bool,
) -> Result<CompositionPropertySet> {
    let compositor = &gfx.compositor;
    let (window, slot) = (genie.window, genie.slot);
    let travel = (slot.bottom - window.top).max(0.0);
    let at = |progress: f32| if reverse { 1.0 - progress } else { progress };

    let drive = compositor.CreatePropertySet()?;
    drive.InsertScalar(h!("bend"), Genie::bend(at(0.0)))?;
    drive.InsertScalar(h!("shift"), Genie::slide(at(0.0)) * travel)?;

    // How far along the funnel the middle of the strip is, eased by a cosine.
    let curve = format!(
        "((1 - Cos(3.14159265 * Clamp(((y0 + Min(y1, {bottom:.3} - d.shift)) * 0.5 + d.shift - ({top:.3})) / {span:.3}, 0, 1))) * 0.5 * d.bend)",
        bottom = slot.bottom,
        top = window.top,
        span = (slot.top - window.top).max(1.0),
    );
    let offset = format!(
        "Vector3(({left:.3}) + ({shrink:.3}) * {curve}, y0 + d.shift, 0)",
        left = window.left,
        shrink = slot.left - window.left,
    );
    let scale = format!(
        "Vector3((({width:.3}) + ({narrow:.3}) * {curve}) / {source:.3}, Max(Min(y1, {bottom:.3} - d.shift) - y0, 0) / rows, 1)",
        width = window.right - window.left,
        narrow = (slot.right - slot.left) - (window.right - window.left),
        source = image.0,
        bottom = slot.bottom,
    );
    let offset = compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(offset))?;
    let scale = compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(scale))?;
    offset.SetReferenceParameter(h!("d"), &drive)?;
    scale.SetReferenceParameter(h!("d"), &drive)?;

    // Screen rows per source row.
    let stretch = (window.bottom - window.top) / image.1;
    for piece in pieces {
        let y0 = window.top + piece.top * stretch;
        let y1 = y0 + piece.rows * stretch;
        // Each start takes a copy of the animation with these values.
        offset.SetScalarParameter(h!("y0"), y0)?;
        offset.SetScalarParameter(h!("y1"), y1)?;
        scale.SetScalarParameter(h!("y0"), y0)?;
        scale.SetScalarParameter(h!("y1"), y1)?;
        scale.SetScalarParameter(h!("rows"), piece.rows)?;
        piece.visual.StartAnimation(h!("Offset"), &offset)?;
        piece.visual.StartAnimation(h!("Scale"), &scale)?;
    }
    Ok(drive)
}

/// Starts the flight bound by [`bind`]: the compositor animates `bend` and
/// `shift` for `DURATION_SECONDS` at the display's refresh rate.
fn launch(
    gfx: &Gfx,
    genie: &Genie,
    drive: &CompositionPropertySet,
    reverse: bool,
) -> Result<FlightAnimation> {
    let compositor = &gfx.compositor;
    let batch = compositor.CreateScopedBatch(CompositionBatchTypes::Animation)?;
    let completed = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&completed);
    let handler: TypedEventHandler<IInspectable, CompositionBatchCompletedEventArgs> =
        TypedEventHandler::new(move |_, _| {
            signal.store(true, Ordering::Release);
            Ok(())
        });
    batch.Completed(&handler)?;
    let travel = (genie.slot.bottom - genie.window.top).max(0.0);
    let at = |progress: f32| if reverse { 1.0 - progress } else { progress };
    let linear = compositor.CreateLinearEasingFunction()?;
    let duration = TimeSpan {
        Duration: (DURATION_SECONDS * 1e7) as i64,
    };
    let animate = |name: &HSTRING, curve: fn(f32) -> f32, amount: f32| -> Result<()> {
        let animation = compositor.CreateScalarKeyFrameAnimation()?;
        animation.SetDuration(duration)?;
        for step in 0..=KEYFRAMES {
            let progress = step as f32 / KEYFRAMES as f32;
            animation.InsertKeyFrameWithEasingFunction(
                progress,
                curve(at(progress)) * amount,
                &linear,
            )?;
        }
        drive.StartAnimation(name, &animation)?;
        Ok(())
    };
    animate(h!("bend"), Genie::bend, 1.0)?;
    animate(h!("shift"), Genie::slide, travel)?;
    batch.End()?;
    Ok(FlightAnimation {
        _drive: drive.clone(),
        _batch: batch,
        completed,
    })
}

/// Nothing is drawn below the slot: strips vanish as they enter it.
fn clip_at_slot(gfx: &Gfx, root: &ContainerVisual, genie: &Genie, screen: RECT) -> Result<()> {
    let below = (screen.bottom - screen.top) as f32 - genie.slot.bottom;
    let clip = gfx
        .compositor
        .CreateInsetClipWithInsets(0.0, 0.0, 0.0, below.max(0.0))?;
    root.SetClip(&clip)?;
    Ok(())
}

fn local(rect: RECT, screen: RECT) -> Edges {
    Edges {
        left: (rect.left - screen.left) as f32,
        top: (rect.top - screen.top) as f32,
        right: (rect.right - screen.left) as f32,
        bottom: (rect.bottom - screen.top) as f32,
    }
}

impl Flight {
    /// Puts up the stand-in of a window that is being minimized, where it was
    /// (`from`, a screen rectangle; `screen` is the monitor the overlay
    /// covers). The flight takes off once [`Flight::aim`] gives it its slot.
    ///
    /// `from` is the whole window, invisible borders included, where its live
    /// thumbnail goes; `frame` is the part that showed on screen, which the
    /// genie copies and flies (the work area for a maximized window, so no
    /// strip of the menu bar or desktop around it comes along).
    pub fn start(
        stage: &mut FlightStage,
        hwnd: isize,
        from: RECT,
        frame: RECT,
        screen: RECT,
        wake: HWND,
    ) -> Option<Self> {
        // A timed-out GDI call cannot be cancelled safely. Keep at most one
        // outstanding copy, including a worker whose overlay was abandoned.
        let capture_permit = CapturePermit::acquire()?;
        // Only what is on screen can be copied from it.
        let visible = intersect(frame, screen);
        if is_empty(visible) {
            return None;
        }
        stage.begin(screen);
        let stand = stage.stand;
        // The stand-in is all that stands between the window vanishing and the
        // desktop showing, and DWM only keeps a window's picture while a
        // visible thumbnail points at it: register and show it before anything
        // else, including the copy and the overlay.
        // SAFETY: Both windows belong to the stage and are live; only the
        // thumbnail is this flight's, and it is unregistered by `Drop`.
        let thumbnail = unsafe {
            let Ok(thumbnail) = DwmRegisterThumbnail(stand, HWND(hwnd as *mut _)) else {
                return None;
            };
            // The stand-in: the whole window, exactly where it was.
            let properties = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: from.left - screen.left,
                    top: from.top - screen.top,
                    right: from.right - screen.left,
                    bottom: from.bottom - screen.top,
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(thumbnail, &properties);
            let _ = SetWindowDisplayAffinity(stand, WDA_NONE);
            // Bring overlay + stand to the very top of the topmost band BEFORE
            // starting the worker so neither other topmost apps nor other
            // flight stages sit above `stand` while it is photographed.
            let _ = SetWindowPos(
                stage.overlay,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                stand,
                Some(stage.overlay),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            // Flush one DWM composition frame so the live stand-in thumbnail is
            // visible on screen BEFORE the caller minimizes/parks the window,
            // eliminating the single-frame flash right before minimize starts.
            let _ = DwmFlush();
            thumbnail
        };
        // Copying the screen takes long enough to show, so it runs on a worker
        // from here, right after the stand-in: the worker flushes DWM and
        // excludes every other shell overlay/flight so only `stand` is copied.
        let (sender, shot) = channel();
        // Raw, so the worker can carry them: `HWND` is not `Send`.
        let wake = wake.0 as isize;
        let stand_raw = stand.0 as isize;
        let capture = thread::Builder::new()
            .name("muelle-capture".into())
            .spawn(move || {
                let _permit = capture_permit;
                let shot = capture_stand_rect(stand_raw, visible).map(|image| Captured {
                    restore: halved(&image),
                    image,
                });
                let _ = sender.send(shot);
                // The dock steps flights on a timer; the strips start a frame
                // sooner if it hears about the copy as soon as it lands.
                // SAFETY: Posting to our own UI window, which outlives this.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(HWND(wake as *mut _)),
                        crate::app::FLIGHT_SHOT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        if capture.is_err() {
            // SAFETY: Our own thumbnail and stage windows, released once.
            unsafe {
                let _ = DwmUnregisterThumbnail(thumbnail);
                let _ = ShowWindow(stand, SW_HIDE);
                let _ = ShowWindow(stage.overlay, SW_HIDE);
            }
            return None;
        }
        let window = local(visible, screen);
        Some(Self {
            hwnd,
            created_at: Instant::now(),
            foreground: tracker::foreground_window(),
            overlay: stage.overlay,
            stand: Some(stand),
            root: stage.root.clone(),
            screen,
            // Until `aim`, the slot is the window itself.
            genie: Genie {
                window,
                slot: window,
            },
            aimed: false,
            phase: Phase::Standing {
                thumbnail,
                shot,
                started: Instant::now(),
            },
            restoring: false,
            restore_pending: false,
            captured: None,
            stage: 0,
            live_parked: false,
        })
    }

    /// Flies a minimized window out of its dock slot (`slot`, a screen
    /// rectangle) back to where `snapshot` was taken. The caller restores the
    /// real window when [`Flight::take_restore`] says so.
    pub fn restore(
        gfx: &Gfx,
        stage: &mut FlightStage,
        hwnd: isize,
        snapshot: &Snapshot,
        slot: RECT,
        screen: RECT,
    ) -> Option<Self> {
        let window = intersect(snapshot.window, screen);
        if is_empty(window) {
            return None;
        }
        stage.begin(screen);
        let root = stage.root.clone();
        let height = (window.bottom - window.top) as u32;
        let genie = Genie {
            window: local(window, screen),
            slot: local(slot, screen),
        };
        let image = &snapshot.image;
        let size = (image.width as f32, image.height as f32);
        let animation = clip_at_slot(gfx, &root, &genie, screen)
            .and_then(|()| cut(gfx, &root, image, height))
            .and_then(|pieces| bind(gfx, &genie, &pieces, size, true))
            .and_then(|drive| launch(gfx, &genie, &drive, true));
        let Ok(animation) = animation else {
            return None;
        };
        let flight = Self {
            hwnd,
            created_at: Instant::now(),
            foreground: tracker::foreground_window(),
            overlay: stage.overlay,
            stand: None,
            root,
            screen,
            genie,
            aimed: true,
            phase: Phase::Flying {
                start: Instant::now(),
                animation,
                stand_in: None,
            },
            restoring: true,
            restore_pending: true,
            captured: None,
            stage: 0,
            live_parked: false,
        };
        // SAFETY: Our own live window.
        unsafe {
            let _ = ShowWindow(flight.overlay, SW_SHOWNOACTIVATE);
        }
        Some(flight)
    }

    /// Flies a minimized window out of its dock slot using the window's **real**
    /// pixels, when our own minimize genie never captured it (Win+D, the taskbar,
    /// a capture that timed out).
    ///
    /// Windows keeps a minimized window's last picture while a thumbnail points
    /// at it, the way the taskbar's previews do. That thumbnail holds the
    /// window's place while a worker copies it; the copy then flies out while
    /// the real window stays minimized until the strips land. The old fallback
    /// flew the app icon instead, so every such restore showed a giant logo.
    pub fn restore_live(
        stage: &mut FlightStage,
        hwnd: isize,
        from: RECT,
        frame: RECT,
        slot: RECT,
        screen: RECT,
        wake: HWND,
    ) -> Option<Self> {
        // A timed-out GDI copy cannot be cancelled; keep one worker at a time.
        let capture_permit = CapturePermit::acquire()?;
        let visible = intersect(frame, screen);
        if is_empty(visible) {
            return None;
        }
        stage.begin(screen);
        let stand = stage.stand;
        // Register before the copy: DWM only keeps the picture while a visible
        // thumbnail points at it, and the worker reads what DWM composes next.
        let thumbnail = unsafe {
            let Ok(thumbnail) = DwmRegisterThumbnail(stand, HWND(hwnd as *mut _)) else {
                return None;
            };
            let properties = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: from.left - screen.left,
                    top: from.top - screen.top,
                    right: from.right - screen.left,
                    bottom: from.bottom - screen.top,
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(thumbnail, &properties);
            let _ = SetWindowDisplayAffinity(stand, WDA_NONE);
            let _ = SetWindowPos(
                stage.overlay,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetWindowPos(
                stand,
                Some(stage.overlay),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            // Flush one DWM composition frame so the live stand-in thumbnail is
            // visible on screen BEFORE the caller minimizes/parks the window,
            // eliminating the single-frame flash right before minimize starts.
            let _ = DwmFlush();
            thumbnail
        };
        let (sender, shot) = channel();
        // Raw: `HWND` is not `Send`.
        let wake = wake.0 as isize;
        let stand_raw = stand.0 as isize;
        let capture = thread::Builder::new()
            .name("muelle-restore-capture".into())
            .spawn(move || {
                let _permit = capture_permit;
                let shot = capture_stand_rect(stand_raw, visible).map(|image| Captured {
                    restore: halved(&image),
                    image,
                });
                let _ = sender.send(shot);
                // The dock steps flights on a timer; a wake makes the strips
                // start a frame sooner once the copy lands.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(HWND(wake as *mut _)),
                        crate::app::FLIGHT_SHOT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        if capture.is_err() {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumbnail);
                let _ = ShowWindow(stand, SW_HIDE);
                let _ = ShowWindow(stage.overlay, SW_HIDE);
            }
            return None;
        }
        let genie = Genie {
            window: local(visible, screen),
            slot: local(slot, screen),
        };
        Some(Self {
            hwnd,
            created_at: Instant::now(),
            foreground: tracker::foreground_window(),
            overlay: stage.overlay,
            stand: Some(stand),
            root: stage.root.clone(),
            screen,
            genie,
            aimed: true,
            phase: Phase::Standing {
                thumbnail,
                shot,
                started: Instant::now(),
            },
            restoring: true,
            restore_pending: true,
            captured: None,
            stage: 0,
            live_parked: false,
        })
    }

    /// Advances the animation; returns `false` once it has finished (or cannot go on).
    pub fn step(&mut self, gfx: &Gfx, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.created_at);
        if elapsed >= FLIGHT_TIMEOUT
            || (matches!(self.phase, Phase::Standing { .. }) && elapsed >= CAPTURE_TIMEOUT)
        {
            // A timed-out *restore* still owes the caller a real window: the
            // dock entry was already retired when the flight began. A
            // minimize owes nothing and must stay minimized.
            if !self.restoring {
                self.restore_pending = false;
            }
            return false;
        }
        match &mut self.phase {
            Phase::Standing {
                thumbnail,
                shot,
                started,
            } => {
                if now.saturating_duration_since(*started) >= CAPTURE_TIMEOUT {
                    return false;
                }
                // No slot to fly to yet. The dock rebuilds its scene in the
                // same pass that starts the flight, so the icon can appear a
                // frame or two later; giving up after two frames lost one
                // minimize in five. Wait for a slot for a real interval and
                // keep the flight alive meanwhile — `aim` lands it as soon as
                // the dock knows where the icon is.
                if !self.aimed {
                    return now.saturating_duration_since(*started) < AIM_WAIT;
                }
                let image = match shot.try_recv() {
                    Ok(Some(image)) => image,
                    Err(TryRecvError::Empty) => return true,
                    Ok(None) | Err(TryRecvError::Disconnected) => {
                        crate::app::trace_genie("  capture failed");
                        return false;
                    }
                };
                let thumbnail = *thumbnail;
                let animation = if self.restoring {
                    self.restore_off(gfx, image)
                } else {
                    self.take_off(gfx, image)
                };
                let animation = match animation {
                    Ok(animation) => animation,
                    Err(error) => {
                        crate::app::trace_genie(&format!("  take off failed: {error:#}"));
                        return false;
                    }
                };
                crate::app::trace_genie(&format!(
                    "  take off: window {:?}, slot {:?}, overlay visible={}",
                    self.genie.window,
                    self.genie.slot,
                    // SAFETY: Read-only query on our own live window.
                    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.overlay) }
                        .as_bool()
                ));
                // The clock starts now, so copying the screen does not eat
                // the animation.
                self.phase = Phase::Flying {
                    start: Instant::now(),
                    animation,
                    stand_in: Some((thumbnail, 0)),
                };
                true
            }
            // The compositor is flying the strips; only the end is ours.
            Phase::Flying {
                start,
                animation,
                stand_in,
            } => {
                if let Some((thumbnail, frames)) = stand_in {
                    *frames += 1;
                    if *frames > HANDOVER_FRAMES {
                        // The strips are on screen by now: the stand-in can go.
                        // SAFETY: `thumbnail` came from DwmRegisterThumbnail and is released once.
                        unsafe {
                            let _ = DwmUnregisterThumbnail(*thumbnail);
                        }
                        *stand_in = None;
                    }
                }
                let event_completed = animation.completed.load(Ordering::Acquire);
                let fallback_elapsed =
                    now.saturating_duration_since(*start) >= ANIMATION_EVENT_FALLBACK;
                if !event_completed && !fallback_elapsed {
                    return true;
                }
                if !self.restoring {
                    crate::app::trace_genie(&format!(
                        "  flying done after {}ms (event={event_completed})",
                        now.saturating_duration_since(*start).as_millis()
                    ));
                    return false;
                }
                self.phase = Phase::Settling {
                    until: now + SETTLE,
                };
                true
            }
            Phase::Settling { until } => now < *until,
        }
    }

    /// Gives a minimize its dock slot (a screen rectangle).
    pub fn aim(&mut self, gfx: &Gfx, slot: RECT) {
        self.genie.slot = local(slot, self.screen);
        self.aimed = true;
        // Without the clip the flight still works; strips would only show a
        // little below the slot.
        let _ = clip_at_slot(gfx, &self.root, &self.genie, self.screen);
    }

    /// Puts the flight right under `dock` in the z-order, so a window flying
    /// into (or out of) an app icon passes behind the dock's glass instead
    /// of over it. The stand-in window stays just under the strips.
    pub fn tuck_under(&self, dock: HWND) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: Reorders our own live windows; nothing else changes.
        unsafe {
            let _ = SetWindowPos(self.overlay, Some(dock), 0, 0, 0, 0, flags);
            if let Some(stand) = self.stand {
                let _ = SetWindowPos(stand, Some(self.overlay), 0, 0, 0, 0, flags);
            }
        }
    }

    #[must_use]
    pub fn needs_aim(&self) -> bool {
        !self.aimed
    }

    /// A delayed restore belongs to the original activation request. Once
    /// another app wins the foreground, the overlay and request are stale.
    pub fn is_current(&self, foreground: isize) -> bool {
        foreground == 0 || foreground == self.foreground || foreground == self.hwnd
    }

    /// Records the stage reserved for this flight, returned to the pool when
    /// the flight ends.
    pub fn bind_stage(&mut self, index: usize) {
        self.stage = index;
    }

    /// Index of the stage this flight will release.
    #[must_use]
    pub fn stage(&self) -> usize {
        self.stage
    }

    /// A minimize flight, whose landing is what releases the dock's layout.
    #[must_use]
    pub fn is_minimizing(&self) -> bool {
        !self.restoring
    }

    /// A restore flight: the window is already on its way out of the dock, so
    /// its dock entry must retire now, not when the window finishes opening.
    #[must_use]
    pub fn is_restoring(&self) -> bool {
        self.restoring
    }

    /// True exactly once per minimize, on the frame the strips start drawing
    /// from the copied screen instead of the live thumbnail.
    ///
    /// Without a shell Windows lays a minimized window out as a small title bar
    /// in the bottom-left corner, and it stays visible until it is parked. It
    /// cannot be parked earlier: DWM stops composing a window that is off
    /// screen, and until the copy lands the live window's picture is the only
    /// thing the stand-in can show. Parking on the frame the copy takes over
    /// cuts the corner from the whole flight down to the copy itself.
    pub fn take_picture_handover(&mut self) -> bool {
        if self.live_parked || self.restoring || !matches!(self.phase, Phase::Flying { .. }) {
            return false;
        }
        self.live_parked = true;
        true
    }

    /// Width of the flying window divided by its height.
    #[must_use]
    pub fn aspect(&self) -> f32 {
        let window = self.genie.window;
        (window.right - window.left) / (window.bottom - window.top).max(1.0)
    }

    /// `true`, once, when the real window has to be restored: the restore
    /// animation has reached full size and entered `Settling`, or ended early.
    pub fn take_restore(&mut self, finished: bool, _now: Instant) -> bool {
        // Restore the real window the instant `Flying` lands and `Settling`
        // begins (NOT when `Settling` ends!). That way the real window paints
        // cleanly behind the still-visible full-size overlay during the 120ms
        // settle hold, and when the overlay finally disappears there is zero
        // single-frame flash.
        let settling = matches!(self.phase, Phase::Settling { .. });
        let due = finished || settling;
        due && std::mem::take(&mut self.restore_pending)
    }

    /// The snapshot of a window that has just been minimized, to restore it
    /// with the genie later.
    pub fn take_snapshot_for_restore(&mut self) -> Option<Snapshot> {
        self.captured
            .take()
            .map(|(image, window)| Snapshot { image, window })
    }

    /// Reads the captured window image while the flight is still running so the
    /// dock tile can prepare its DComp surface before `LANDING_START`.
    pub fn snapshot_image(&self) -> Option<&IconImage> {
        self.captured.as_ref().map(|(image, _)| image)
    }

    /// Whether the genie has reached the point where the dock should start
    /// making room for the minimized window — the same moment its thumbnail
    /// fades in. A restore flight reports `true`: the window item goes at
    /// once and the remaining icons take up the space.
    pub fn landing_started(&self, now: Instant) -> bool {
        match &self.phase {
            Phase::Standing { .. } => false,
            Phase::Flying { start, .. } => {
                self.restoring
                    || now.saturating_duration_since(*start).as_secs_f32() / DURATION_SECONDS
                        >= LANDING_START
            }
            Phase::Settling { .. } => true,
        }
    }

    /// Opacity (0..=255) of the dock's own thumbnail for this window: it
    /// fades in as a minimize genie lands, and stays out of the way while a
    /// restore genie takes off — the real window is on its way, so showing
    /// its dock thumbnail on the route only makes a flash when the flight
    /// ends and the thumbnail is released.
    pub fn landing_opacity(&self, now: Instant) -> u8 {
        if self.restoring {
            return 0;
        }
        let Phase::Flying { start, .. } = &self.phase else {
            return 0;
        };
        let elapsed = now.saturating_duration_since(*start).as_secs_f32() / DURATION_SECONDS;
        (((elapsed - LANDING_START) / (1.0 - LANDING_START)).clamp(0.0, 1.0) * 255.0) as u8
    }

    /// Cuts the copy of the window (`image`) into strips, ties them to the
    /// genie and starts it.
    fn take_off(&mut self, gfx: &Gfx, captured: Captured) -> Result<FlightAnimation> {
        let Captured { image, restore } = captured;
        let edges = self.genie.window;
        let window = RECT {
            left: edges.left as i32 + self.screen.left,
            top: edges.top as i32 + self.screen.top,
            right: edges.right as i32 + self.screen.left,
            bottom: edges.bottom as i32 + self.screen.top,
        };
        let pieces = cut(gfx, &self.root, &image, image.height)?;
        let size = (image.width as f32, image.height as f32);
        let drive = bind(gfx, &self.genie, &pieces, size, false)?;
        let animation = launch(gfx, &self.genie, &drive, false)?;
        self.captured = Some((restore, window));
        Ok(animation)
    }

    /// Binds a freshly captured window to a restore flight's genie, in the
    /// opposite direction from `take_off`: the strips start in the dock slot
    /// and grow into the window.
    fn restore_off(&self, gfx: &Gfx, captured: Captured) -> Result<FlightAnimation> {
        let height = (self.genie.window.bottom - self.genie.window.top).max(1.0) as u32;
        let image = &captured.image;
        let size = (image.width as f32, image.height as f32);
        clip_at_slot(gfx, &self.root, &self.genie, self.screen)?;
        let pieces = cut(gfx, &self.root, image, height)?;
        let drive = bind(gfx, &self.genie, &pieces, size, true)?;
        launch(gfx, &self.genie, &drive, true)
    }
}

/// Best-effort off-UI-thread window bitmap capture when no genie snapshot exists
/// (e.g. windows already minimized at startup or minimized via `Win+D`).
pub fn capture_window_preview(hwnd: isize) -> Option<IconImage> {
    let window = HWND(hwnd as *mut _);
    let mut rect = RECT::default();
    // SAFETY: `rect` is a stack local; `window` is queried read-only.
    if unsafe { GetWindowRect(window, &raw mut rect) }.is_err() {
        return None;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    // Iconic windows without redirection report a tiny title-bar stub (~160x28).
    if width <= 200 && height <= 48 {
        return None;
    }
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = Vec::new();
    // SAFETY: GDI objects created here are all released before returning.
    let ok = unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap =
            CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let captured = match bitmap {
            Some(bitmap) if !bits.is_null() => {
                let previous = SelectObject(memory, bitmap.into());
                let printed = PrintWindow(window, memory, PRINT_WINDOW_FLAGS(2)).as_bool();
                if printed {
                    let len = width as usize * height as usize * 4;
                    bgra.extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), len));
                }
                SelectObject(memory, previous);
                let _ = DeleteObject(bitmap.into());
                printed
            }
            Some(bitmap) => {
                let _ = DeleteObject(bitmap.into());
                false
            }
            None => false,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        captured
    };
    if !ok || bgra.is_empty() {
        return None;
    }
    let mut any_visible = false;
    for chunk in bgra.chunks_exact_mut(4) {
        if chunk[0] != 0 || chunk[1] != 0 || chunk[2] != 0 {
            any_visible = true;
        }
        chunk[3] = 255;
    }
    if !any_visible {
        return None;
    }
    let image = IconImage {
        width: width as u32,
        height: height as u32,
        bgra,
    };
    Some(halved(&image))
}

impl Drop for Flight {
    fn drop(&mut self) {
        // SAFETY: The thumbnail was registered by `start` and is released once;
        // the windows belong to the stage and only go back into hiding, with
        // their strips, ready for the next flight.
        unsafe {
            if let Phase::Standing { thumbnail, .. }
            | Phase::Flying {
                stand_in: Some((thumbnail, _)),
                ..
            } = &self.phase
            {
                let thumbnail = *thumbnail;
                let _ = DwmUnregisterThumbnail(thumbnail);
            }
            if let Ok(children) = self.root.Children() {
                let _ = children.RemoveAll();
            }
            let _ = ShowWindow(self.overlay, SW_HIDE);
            if let Some(stand) = self.stand {
                let _ = ShowWindow(stand, SW_HIDE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_pixels_average_each_block_and_keep_alpha() {
        let image = IconImage {
            width: 2,
            height: 2,
            bgra: vec![
                0, 10, 20, 255, 20, 30, 40, 255, 40, 50, 60, 255, 60, 70, 80, 255,
            ],
        };
        let reduced = halved(&image);
        assert_eq!((reduced.width, reduced.height), (1, 1));
        assert_eq!(reduced.bgra, [30, 40, 50, 255]);
    }

    #[test]
    fn restore_pixels_accept_a_single_pixel_window() {
        let image = IconImage {
            width: 1,
            height: 1,
            bgra: vec![1, 2, 3, 255],
        };
        assert_eq!(halved(&image), image);
    }

    #[test]
    fn stalled_capture_keeps_its_slot_until_the_worker_finishes() {
        let first = CapturePermit::acquire();
        assert!(first.is_some());
        let mut rest = Vec::new();
        for _ in 1..MAX_CAPTURES {
            rest.push(CapturePermit::acquire());
        }
        assert!(rest.iter().all(Option::is_some));
        assert!(CapturePermit::acquire().is_none());
        drop(first);
        rest.clear();
        assert!(CapturePermit::acquire().is_some());
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use windows::Win32::{
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
        UI::WindowsAndMessaging::{IsWindow, IsWindowVisible, WS_OVERLAPPEDWINDOW},
    };

    #[test]
    #[ignore = "requires an interactive Windows desktop and DWM"]
    fn native_stalled_capture_should_release_overlays_without_late_restore() -> Result<()> {
        struct Source(HWND);
        impl Drop for Source {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let source = Source(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Winova animation test"),
                WS_OVERLAPPEDWINDOW,
                10,
                10,
                240,
                160,
                None,
                None,
                None,
                None,
            )?
        });
        unsafe {
            let _ = ShowWindow(source.0, SW_SHOWNOACTIVATE);
        }
        let gfx = Gfx::new()?;
        let screen = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        let from = RECT {
            left: 10,
            top: 10,
            right: 250,
            bottom: 170,
        };
        let mut stage = FlightStage::new(&gfx, screen)
            .ok_or_else(|| anyhow::anyhow!("could not create the animation stage"))?;
        let mut flight = Flight::start(
            &mut stage,
            source.0.0 as isize,
            from,
            from,
            screen,
            source.0,
        )
        .ok_or_else(|| anyhow::anyhow!("could not create the native animation"))?;
        let overlay = flight.overlay;
        let stand = flight.stand;
        let unrelated = if flight.foreground != 123 { 123 } else { 124 };
        assert!(
            !flight.is_current(unrelated),
            "switching apps invalidates the animation"
        );
        // Replace the graphics worker with one that never delivers a result.
        let (_sender, stalled) = channel();
        if let Phase::Standing { shot, .. } = &mut flight.phase {
            *shot = stalled;
        }
        flight.aim(
            &gfx,
            RECT {
                left: 300,
                top: 400,
                right: 340,
                bottom: 440,
            },
        );
        flight.created_at = Instant::now() - CAPTURE_TIMEOUT;
        flight.restore_pending = true;
        assert!(!flight.step(&gfx, Instant::now()));
        assert!(
            !flight.take_restore(true, Instant::now()),
            "timing out must not reactivate a stale target"
        );
        drop(flight);
        // The stage's windows survive a flight, hidden: building them again
        // would put a frame of desktop on screen.
        assert!(unsafe { IsWindow(Some(overlay)) }.as_bool());
        if let Some(stand) = stand {
            assert!(unsafe { IsWindow(Some(stand)) }.as_bool());
            assert!(!unsafe { IsWindowVisible(stand) }.as_bool());
        }
        assert!(!unsafe { IsWindowVisible(overlay) }.as_bool());
        Ok(())
    }
}
