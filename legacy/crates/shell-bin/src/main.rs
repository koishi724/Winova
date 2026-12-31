//! 外壳入口。

mod bar;

use shell_anim::{SpringSet, DOCK_DAMPING, DOCK_RESPONSE};
use shell_app::{hit_test, layout, DockStyle};
use shell_core::{DockFrame, ShellState};
use shell_platform::{
    discover_items, enable_dpi_awareness, shell_icon, system_scale, Backdrop, DockWindow, Renderer,
};
use windows::core::{w, HSTRING, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use std::cell::RefCell;
use std::rc::Rc;

const MAX_ITEMS: usize = 12;
const FRAME_TIMER: usize = 1;
const FRAME_MS: u32 = 16;

struct DockApp {
    hwnd: HWND,
    style: DockStyle,
    state: ShellState,
    springs: SpringSet,
    renderer: Rc<RefCell<Renderer>>,
    dock_surface: usize,
    backdrop: Backdrop,
    timer_on: bool,
    tracking: bool,
    last: i64,
    freq: i64,
}

unsafe fn qpc() -> i64 {
    let mut v = 0;
    let _ = QueryPerformanceCounter(&mut v);
    v
}

fn lparam_xy(l: LPARAM) -> (f32, f32) {
    let v = l.0;
    ((v as i16) as f32, ((v >> 16) as i16) as f32)
}

impl DockApp {
    fn scales(&self) -> Vec<f32> {
        self.springs.values().collect()
    }

    fn frame_now(&self) -> DockFrame {
        layout(&self.style, &self.scales())
    }

    fn retarget(&mut self) {
        for i in 0..self.state.len() {
            if let Some(s) = self.springs.get_mut(i) {
                s.to(self.style.scale_at(i, self.state.hover));
            }
        }
        self.start_timer();
    }

    /// 动画期间才存在的最小定时器；弹簧静止后立刻杀掉，回到零空闲。
    fn start_timer(&mut self) {
        if !self.timer_on {
            unsafe {
                self.last = qpc();
                SetTimer(Some(self.hwnd), FRAME_TIMER, FRAME_MS, None);
            }
            self.timer_on = true;
        }
    }

    fn tick(&mut self) {
        unsafe {
            let now = qpc();
            let dt = (now - self.last) as f32 / self.freq as f32;
            self.last = now;
            self.springs.step(dt);
            for (i, slot) in self.state.slots.iter_mut().enumerate() {
                if let Some(s) = self.springs.get(i) {
                    slot.scale = s.value();
                }
            }
            let frame = self.frame_now();
            let _ = self
                .renderer
                .borrow_mut()
                .draw_scene(self.dock_surface, &self.backdrop, &frame);
            if !self.springs.any_moving() {
                let _ = KillTimer(Some(self.hwnd), FRAME_TIMER);
                self.timer_on = false;
            }
        }
    }

    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lparam);
                let hover = hit_test(&self.frame_now(), x, y);
                if hover != self.state.hover {
                    self.state.hover = hover;
                    self.retarget();
                }
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    self.tracking = true;
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.state.hover = None;
                self.retarget();
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == FRAME_TIMER => {
                self.tick();
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lparam);
                if let Some(i) = hit_test(&self.frame_now(), x, y) {
                    if let Some(item) = self.state.items.get(i) {
                        unsafe {
                            let _ = ShellExecuteW(
                                None,
                                w!("open"),
                                &HSTRING::from(item.path.as_os_str()),
                                None,
                                None,
                                SW_SHOWNORMAL,
                            );
                        }
                    }
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

fn main() -> Result<()> {
    // 必须在任何窗口创建之前调用，否则尺寸和位置会被系统虚拟化。
    enable_dpi_awareness();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let scale = system_scale();
    // 配置文件与默认值都在 96dpi 逻辑坐标里，这里换算成物理像素。
    let style = DockStyle::load_default().scaled(scale);

    // 启动期 IO：扫条目、取图标、解码成纹理。消息循环跑起来后不再碰这些。
    let px = (style.icon * style.hover_scale).ceil() as i32;
    let mut items = Vec::new();
    let mut hbmps = Vec::new();
    for candidate in discover_items(MAX_ITEMS) {
        match shell_icon(&candidate.path, px) {
            Ok(h) => {
                items.push(candidate);
                hbmps.push(h);
            }
            Err(e) => eprintln!(
                "[main] icon skip {:?}: 0x{:08X}",
                candidate.path,
                e.code().0 as u32
            ),
        }
    }
    let mut state = ShellState::default();
    state.set_items(items);
    eprintln!(
        "[main] scale={scale:.2} items={} dock={}x{}",
        state.len(),
        style.width(state.len()),
        style.height()
    );

    let win_w = style.window_width(state.len()).round() as i32;
    let win_h = style.window_height().round() as i32;
    let window = DockWindow::create(win_w, win_h, style.bottom_margin.round() as i32)?;
    let renderer = Rc::new(RefCell::new(Renderer::new()?));
    let dock_surface = renderer.borrow_mut().add_window(window.hwnd(), win_w, win_h)?;
    renderer.borrow_mut().add_icons(&hbmps)?;

    // 顶部菜单栏：全宽、点击穿透，数据由前台切换和整分钟事件驱动。
    let bar_h = style.bar_height.round() as i32;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let bar_window = DockWindow::create_top_bar(screen_w, bar_h)?;
    let bar_surface = renderer
        .borrow_mut()
        .add_window(bar_window.hwnd(), screen_w, bar_h)?;
    let mut bar_state = bar::BarState::new();
    renderer.borrow_mut().draw_bar(
        bar_surface,
        style.bar_alpha,
        style.bar_font_size,
        style.bar_padding_x,
        &bar_state.app,
        &bar_state.clock,
    )?;

    let mut springs = SpringSet::default();
    springs.resize(state.len(), 1.0);
    for i in 0..state.len() {
        if let Some(s) = springs.get_mut(i) {
            s.set_params(DOCK_RESPONSE, DOCK_DAMPING);
        }
    }

    let mut freq = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    let mut app = DockApp {
        hwnd: window.hwnd(),
        style,
        state,
        springs,
        renderer: Rc::clone(&renderer),
        dock_surface,
        backdrop: Backdrop::new(style.backdrop_alpha, style.corner_radius),
        timer_on: false,
        tracking: false,
        last: 0,
        freq,
    };
    let frame = app.frame_now();
    app.renderer
        .borrow_mut()
        .draw_scene(dock_surface, &app.backdrop, &frame)?;

    window.show();
    bar_window.show();
    bar::install_foreground_hook(bar_window.hwnd());
    bar::schedule_minute_tick(bar_window.hwnd());

    let bar_hwnd = bar_window.hwnd();
    let bar_renderer = Rc::clone(&renderer);
    let mut bar_handler = move |msg: u32, w: WPARAM, l: LPARAM| -> Option<LRESULT> {
        let redraw = |state: &bar::BarState| {
            let _ = bar_renderer.borrow_mut().draw_bar(
                bar_surface,
                style.bar_alpha,
                style.bar_font_size,
                style.bar_padding_x,
                &state.app,
                &state.clock,
            );
        };
        match msg {
            WM_TIMER if w.0 == bar::CLOCK_TIMER => {
                let now = bar::clock_text();
                if now != bar_state.clock {
                    bar_state.clock = now;
                    redraw(&bar_state);
                }
                bar::schedule_minute_tick(bar_hwnd);
                Some(LRESULT(0))
            }
            bar::WM_FOREGROUND_CHANGED => {
                let name = bar::foreground_app();
                if name != bar_state.app {
                    bar_state.app = name;
                    redraw(&bar_state);
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    };
    let mut dock_handler = |msg, w, l| app.handle(msg, w, l);
    window.attach(&mut dock_handler);
    bar_window.attach(&mut bar_handler);
    DockWindow::run_message_loop();
    window.detach();
    bar_window.detach();
    Ok(())
}