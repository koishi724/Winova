//! A list of a thousand entries, drawn with the shell's own canvas.
//!
//! This is the stop-loss for the file manager: if a thousand rows cannot scroll
//! at screen rate here, no amount of further work on the list will make it
//! smooth, and the drawing layer needs a different answer before anything is
//! built on top of it.
//!
//! It exercises what a folder viewer actually needs — the visible-row window,
//! the scroll glide, the selection, the detail columns — and prints a frame time
//! distribution rather than an opinion.
//!
//! `--bench` scrolls a thousand rows for six hundred frames and exits with the
//! numbers. Without it, poke at the list by hand: wheel, click, ctrl-click,
//! shift-click, arrows, home, end.

use std::time::Instant;

use anyhow::Result;
use windows_numerics::Vector2;
use muelle_canvas::{Canvas, Device, Paint, Radius, Rect};
use muelle_ui::{
    Appearance, Column, HEADER_HEIGHT, Modifiers, RowSpec, RowState, Scroll, Selection, Theme,
    paint_list_header, paint_list_rows,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::HBRUSH,
        System::LibraryLoader::GetModuleHandleW,
        System::WinRT::{
            Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
            DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
                GetClientRect, GetWindowLongPtrW, MSG, PM_REMOVE, PeekMessageW, PostQuitMessage,
                RegisterClassW, SW_SHOW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
                WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_KEYDOWN,
                WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_SIZE, WM_SYSKEYDOWN,
                WNDCLASSW, WS_EX_APPWINDOW, WS_POPUP, WS_VISIBLE, WaitMessage,
            },
        },
    },
    System::DispatcherQueueController,
    UI::Composition::{Desktop::DesktopWindowTarget, SpriteVisual},
    core::{Interface, w},
};

const WIDTH: i32 = 940;
const HEIGHT: i32 = 620;
/// Rows the folder is pretending to hold.
const ENTRIES: usize = 1000;
/// Row height for a list: slightly airier than a menu row, because these are
/// targets rather than commands.
const ROW_HEIGHT: f32 = 26.0;
const SCROLLBAR: f32 = 6.0;
const BENCH_FRAMES: usize = 600;

const COLUMNS: [Column; 3] = [
    Column::new("大小", 90.0),
    Column::new("类型", 110.0),
    Column::new("修改日期", 150.0),
];

/// One fake file. Strings rather than paths because the list only renders them,
/// and formatting a date per frame would show up in the measurement.
struct Entry {
    name: String,
    size: String,
    kind: String,
    modified: String,
    folder: bool,
    hidden: bool,
}

fn entries(count: usize) -> Vec<Entry> {
    let stems = [
        "季度报告", "会议纪要", "设计稿", "预算表", "客户合同", "产品路线", "截图", "备份",
    ];
    let kinds = ["文本文档", "文件夹", "图像", "表格", "演示文稿"];
    (0..count)
        .map(|index| {
            let stem = stems[index % stems.len()];
            let folder = index % 7 == 0;
            Entry {
                name: if folder {
                    format!("{stem} {}", index / 7 + 1)
                } else {
                    let extension = if index % 3 == 0 { "txt" } else { "png" };
                    format!("{stem} {}.{extension}", index / stems.len() + 1)
                },
                size: if folder {
                    String::new()
                } else {
                    format!("{}.{} MB", 1 + index % 40, index % 10)
                },
                kind: kinds[index % kinds.len()].to_string(),
                modified: format!(
                    "2026/11/{:02} {:02}:{:02}",
                    1 + index % 28,
                    index % 24,
                    index % 60
                ),
                folder,
                hidden: index % 13 == 0,
            }
        })
        .collect()
}

/// Everything the window owns.
struct Ui {
    device: Device,
    canvas: Canvas,
    theme: Theme,
    entries: Vec<Entry>,
    scroll: Scroll,
    selection: Selection,
    hover: Option<usize>,
    width: f32,
    height: f32,
    /// The visual whose content is this list surface. Set once the window
    /// exists; kept here so a resize can update it.
    visual: Option<SpriteVisual>,
    dirty: bool,
}

impl Ui {
    fn new(device: Device, hwnd: HWND) -> Result<Self> {
        let (width, height) = client_size(hwnd);
        let canvas = device.canvas(width as u32, height as u32)?;
        let mut scroll = Scroll::new();
        scroll.set_viewport((height - HEADER_HEIGHT).max(0.0));
        scroll.set_rows(ENTRIES, ROW_HEIGHT);
        Ok(Self {
            device,
            canvas,
            theme: Theme::fallback(Appearance::Dark),
            entries: entries(ENTRIES),
            scroll,
            selection: Selection::new(),
            hover: None,
            width,
            height,
            visual: None,
            dirty: true,
        })
    }

    /// Where the rows are drawn: below the column header.
    fn list_area(&self) -> Rect {
        Rect::new(
            0.0,
            HEADER_HEIGHT,
            self.width,
            (self.height - HEADER_HEIGHT).max(0.0),
        )
    }

    fn row_at(&self, y: f32) -> Option<usize> {
        let top = HEADER_HEIGHT;
        if y < top {
            return None;
        }
        let index = ((y - top + self.scroll.offset()) / ROW_HEIGHT).floor();
        if index < 0.0 {
            return None;
        }
        let index = index as usize;
        (index < self.entries.len()).then_some(index)
    }

    fn draw(&mut self) -> Result<()> {
        let theme = self.theme;
        let palette = theme.palette;
        let offset = self.scroll.offset();
        let area = self.list_area();
        let width = self.width;
        let visible = self.scroll.visible_rows_of(ROW_HEIGHT, self.entries.len());
        let hover = self.hover;

        // The specs borrow the entry strings, and the cell arrays have to outlive
        // the specs that point into them.
        let mut cells: Vec<[&str; 3]> = Vec::with_capacity(visible.len());
        for entry in &self.entries[visible.clone()] {
            cells.push([
                entry.size.as_str(),
                entry.kind.as_str(),
                entry.modified.as_str(),
            ]);
        }
        let specs: Vec<RowSpec> = self.entries[visible.clone()]
            .iter()
            .enumerate()
            .map(|(slot, entry)| {
                let index = visible.start + slot;
                let state = RowState {
                    hovered: hover == Some(index),
                    selected: self.selection.contains(index),
                    dimmed: entry.hidden,
                };
                let base = RowSpec::new(&entry.name).cells(&cells[slot]).state(state);
                if entry.folder {
                    base.glyph('\u{E8B7}')
                } else {
                    base.glyph('\u{E8A5}')
                }
            })
            .collect();

        let scrollbar = self.scrollbar();
        self.canvas.draw(&self.device, |canvas| {
            canvas.clear(palette.surface);
            paint_list_header(canvas, &theme, "名称", &COLUMNS, (0.0, 0.0), width)?;

            canvas.push_clip(area);
            paint_list_rows(
                canvas,
                &theme,
                &specs,
                &COLUMNS,
                (0.0, area.y - offset),
                width,
                ROW_HEIGHT,
            )?;
            canvas.pop_clip();

            if let Some((x, y, w, h)) = scrollbar {
                canvas.fill_rounded(
                    Rect::new(x, y, w, h),
                    Radius::circular(w / 2.0),
                    &Paint::solid(palette.text_disabled),
                )?;
            }
            Ok(())
        })
    }

    /// Where the scroll indicator goes, if the list is longer than the window.
    fn scrollbar(&self) -> Option<(f32, f32, f32, f32)> {
        let area = self.list_area();
        let content = self.scroll.content_height();
        if content <= area.height + 0.5 {
            return None;
        }
        let travel = area.height - 2.0;
        let thumb = (area.height / content * travel).max(24.0);
        let progress = self.scroll.offset() / (content - area.height);
        let top = area.y + 1.0 + progress * (travel - thumb);
        Some((self.width - SCROLLBAR - 3.0, top, SCROLLBAR, thumb))
    }

    fn resize(&mut self, hwnd: HWND) -> Result<()> {
        let (width, height) = client_size(hwnd);
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        self.width = width;
        self.height = height;
        // A new size means a new surface, so the visual needs both a fresh brush
        // and a fresh size: a sprite keeps its old bounds otherwise, cropping or
        // stretching whatever it is given.
        if self
            .canvas
            .resize(&self.device, width as u32, height as u32)?
        {
            if let Some(visual) = &self.visual {
                let brush = self
                    .device
                    .compositor
                    .CreateSurfaceBrushWithSurface(self.canvas.surface())?;
                visual.SetBrush(&brush)?;
            }
        }
        if let Some(visual) = &self.visual {
            visual.SetSize(Vector2 { X: width, Y: height })?;
        }
        self.scroll
            .set_viewport((height - HEADER_HEIGHT).max(0.0));
        self.dirty = true;
        Ok(())
    }

    fn click(&mut self, y: f32) {
        let Some(index) = self.row_at(y) else {
            self.selection.clear();
            self.dirty = true;
            return;
        };
        self.selection.click(index, modifiers());
        self.dirty = true;
    }

    /// Handles the messages the list cares about; `None` means the default
    /// window procedure should have the rest.
    fn on_message(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEWHEEL => {
                // One notch is three rows, which is what Explorer does.
                let notch = wheel_delta(w) as f32 / 120.0;
                self.scroll.wheel(-notch * ROW_HEIGHT * 3.0);
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                self.click(high(l) as f32);
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let row = self.row_at(high(l) as f32);
                if row != self.hover {
                    self.hover = row;
                    self.dirty = true;
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let count = self.entries.len();
                let page = self.visible_rows() as isize;
                let extend = shift();
                let delta = match w.0 as u32 {
                    0x26 => -1,               // Up
                    0x28 => 1,                // Down
                    0x21 => -page,            // Page up
                    0x22 => page,             // Page down
                    0x24 => -(count as isize), // Home
                    0x23 => count as isize,   // End
                    _ => return None,
                };
                // Home and End have to read as "first row" and "last row", not
                // as an offset from the current one.
                let index = match w.0 as u32 {
                    0x24 => self.selection.move_by(0, count, extend).map(|_| 0),
                    0x23 => self.selection.move_by(0, count, extend).map(|_| count - 1),
                    _ => self.selection.move_by(delta, count, extend),
                };
                if let Some(index) = index {
                    self.scroll.reveal(index, ROW_HEIGHT);
                }
                self.dirty = true;
                Some(LRESULT(0))
            }
            WM_SIZE => {
                let _ = self.resize(hwnd);
                None
            }
            WM_ACTIVATE => {
                if w.0 as u32 == WA_INACTIVE {
                    self.hover = None;
                    self.dirty = true;
                }
                None
            }
            WM_CLOSE => {
                // SAFETY: destroying this window is what ends the loop.
                unsafe { let _ = DestroyWindow(hwnd); };
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                // SAFETY: posts the WM_QUIT the loop below reads.
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn visible_rows(&self) -> usize {
        (self.list_area().height / ROW_HEIGHT).floor().max(1.0) as usize
    }
}

/// Vertical component of a packed mouse position.
fn high(l: LPARAM) -> i16 {
    ((l.0 as i32 >> 16) & 0xffff) as i16
}

/// Wheel distance in a `WM_MOUSEWHEEL` parameter, in multiples of 120.
fn wheel_delta(w: WPARAM) -> i16 {
    ((w.0 >> 16) & 0xffff) as u16 as i16
}

fn client_size(hwnd: HWND) -> (f32, f32) {
    let mut rect = RECT::default();
    // SAFETY: the window is live and `rect` is a valid out-pointer.
    unsafe { let _ = GetClientRect(hwnd, &mut rect); };
    (
        (rect.right - rect.left) as f32,
        (rect.bottom - rect.top) as f32,
    )
}

fn modifiers() -> Modifiers {
    // SAFETY: both calls read this thread's key state and touch nothing else.
    let down = |key: i32| unsafe { (GetKeyState(key) as u16 & 0x8000) != 0 };
    Modifiers {
        ctrl: down(VK_CONTROL.0 as i32),
        shift: down(VK_SHIFT.0 as i32),
    }
}

fn shift() -> bool {
    // SAFETY: reads this thread's key state.
    unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the pointer is installed before the window can receive input and
    // cleared after the loop exits; it points at a live `Box<Ui>`.
    let ui = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ui;
    if !ui.is_null() {
        // SAFETY: as above.
        if let Some(result) = unsafe { (*ui).on_message(hwnd, msg, w, l) } {
            return result;
        }
    }
    // SAFETY: unhandled messages belong to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// Frame times, reported as percentiles rather than a mean: a stutter is one
/// long frame, and a mean is exactly what hides it.
struct Frames {
    micros: Vec<f64>,
}

impl Frames {
    fn new(capacity: usize) -> Self {
        Self {
            micros: Vec::with_capacity(capacity),
        }
    }

    fn push(&mut self, micros: f64) {
        self.micros.push(micros);
    }

    fn percentile(&self, at: f64) -> f64 {
        if self.micros.is_empty() {
            return 0.0;
        }
        let mut sorted = self.micros.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let index = ((sorted.len() - 1) as f64 * at).round() as usize;
        sorted[index]
    }

    fn max(&self) -> f64 {
        self.micros.iter().copied().fold(0.0, f64::max)
    }

    fn report(&self, label: &str) {
        println!(
            "{label}: {:.2} ms median, {:.2} ms p95, {:.2} ms worst over {} frames",
            self.percentile(0.5) / 1000.0,
            self.percentile(0.95) / 1000.0,
            self.max() / 1000.0,
            self.micros.len()
        );
        // 60 Hz leaves 16.7 ms per frame; anything under a third of that keeps
        // the shell's own drawing a minority of the budget.
        println!(
            "  frames over 5 ms: {}",
            self.micros.iter().filter(|micros| **micros > 5000.0).count()
        );
    }
}

fn main() -> Result<()> {
    let bench = std::env::args().any(|arg| arg == "--bench");
    // SAFETY: set before any window exists; the context stays for the process.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };

    // DirectComposition's window target refuses to be created without a
    // dispatcher queue on the calling thread, so this goes first.
    // SAFETY: the thread has no dispatcher yet, and the controller is kept alive
    // for the whole of `main`.
    let _queue: DispatcherQueueController =
        unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })
        }?;

    let device = Device::new()?;
    println!(
        "backend: {}",
        if device.hardware() { "GPU" } else { "WARP" }
    );

    // SAFETY: `hwnd` is created here and used only while it is alive; every
    // out-parameter points at a local that outlives the call.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleListSpike");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: class,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        });

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            w!("列表性能验证 — 1000 项"),
            WS_POPUP | WS_VISIBLE,
            200,
            120,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let mut ui = Box::new(Ui::new(device, hwnd)?);

        // A sprite visual is the one WinRT shape whose content is a brush, which
        // is how a drawn surface reaches the screen.
        let brush = ui
            .device
            .compositor
            .CreateSurfaceBrushWithSurface(ui.canvas.surface())?;
        let visual = ui.device.compositor.CreateSpriteVisual()?;
        visual.SetBrush(&brush)?;
        // A sprite visual starts at no size at all and stays invisible until it
        // is given one.
        visual.SetSize(Vector2 {
            X: ui.width,
            Y: ui.height,
        })?;
        ui.visual = Some(visual.clone());
        let target: DesktopWindowTarget = ui
            .device
            .compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, true)?;
        target.SetRoot(&visual)?;

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *ui as *mut Ui as isize);
        // Something selected on open, so the accent row is visible without
        // having to click first.
        ui.selection.single(2);
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut frames = Frames::new(1024);
        let mut cold: Vec<f64> = Vec::new();
        let mut redrew = 0usize;

        if bench {
            // Scroll the whole list at a constant speed. This drives the same
            // path the wheel drives — offset, visible range, paint — without
            // touching the cursor.
            let total = ui.scroll.content_height() - ui.scroll.viewport_height();
            let step = total / BENCH_FRAMES as f32;
            let mut position = 0.0f32;
            // The first frames pay for font loading and for filling the layout
            // cache from empty. Those are one-time costs, not a scroll's, so
            // they are measured and then excluded from the distribution.
            let warmup = 60;
            for frame in 0..BENCH_FRAMES {
                position += step;
                ui.scroll.jump_to(position);
                let row = (position / ROW_HEIGHT) as usize % ui.entries.len();
                ui.selection.single(row);
                let started = Instant::now();
                ui.draw()?;
                let micros = started.elapsed().as_secs_f64() * 1e6;
                if frame < warmup {
                    cold.push(micros);
                } else {
                    frames.push(micros);
                }
            }
            println!(
                "  cold start: {:.2} ms median, {:.2} ms worst over {warmup} frames",
                cold.iter().sum::<f64>() / cold.len() as f64 / 1000.0,
                cold.iter().copied().fold(0.0, f64::max) / 1000.0
            );
            println!("  layouts cached: {}", ui.device.text_layouts());
            println!(
                "content: {} rows, {} px at {ROW_HEIGHT} px each",
                ui.entries.len(),
                ui.scroll.content_height()
            );
            println!("visible rows per frame: {}", ui.visible_rows());
        } else {
            let mut last = Instant::now();
            let mut running = true;
            while running {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    if message.message == WM_QUIT {
                        running = false;
                        break;
                    }
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                if !running {
                    break;
                }

                let now = Instant::now();
                let dt = (now - last).as_secs_f32().min(0.05);
                last = now;
                let gliding = ui.scroll.animate(dt);
                if ui.dirty || gliding {
                    ui.dirty = false;
                    let started = Instant::now();
                    ui.draw()?;
                    frames.push(started.elapsed().as_secs_f64() * 1e6);
                    redrew += 1;
                } else {
                    let _ = WaitMessage();
                }
            }
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        frames.report(if bench { "bench" } else { "interactive" });
        if !bench {
            println!("redrew {redrew} times");
        }
        drop(ui);
        let _ = target;
    }
    Ok(())
}
