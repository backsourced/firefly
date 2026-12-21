//! Desktop window backend: winit for the window and events, softbuffer to put the
//! software-rendered pixels on screen. X11/Wayland libraries are loaded at run time
//! (dlopen), so executables need no extra link flags and programs that never call
//! `ui_app` never touch them.
//!
//! The event loop is pumped (`pump_app_events`) inside `thread::blocking` so other
//! Firefly threads and the GC keep running while we wait for the OS; the Firefly view
//! closure is called outside of it.
//!
//! macOS only allows windows on the process's main thread, but Firefly programs run on
//! a spawned big-stack thread, so on macOS opening a window fails (see docs/ui-protocol.md).

use super::{paint, run_frame, settle, with, Key};
use crate::sys::rt_error;
use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::window::{Window, WindowId};

#[derive(Debug)]
enum Ev {
    Move(f64, f64),
    Button(bool),
    Key(Key),
    Wheel(f32),
    Resized,
    Close,
    Redraw,
}

struct App {
    title: String,
    size: (f64, f64),
    window: Option<Rc<Window>>,
    context: Option<softbuffer::Context<Rc<Window>>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    events: Vec<Ev>,
    error: Option<String>,
}

impl App {
    fn ensure_window(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() || self.error.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(self.size.0, self.size.1));
        let w = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        let ctx = match softbuffer::Context::new(w.clone()) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        match softbuffer::Surface::new(&ctx, w.clone()) {
            Ok(s) => {
                self.surface = Some(s);
                self.context = Some(ctx);
                self.window = Some(w);
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, el: &ActiveEventLoop, _cause: StartCause) {
        self.ensure_window(el);
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.ensure_window(el);
    }
    fn window_event(&mut self, _el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // ignore late events of a window from an earlier ui_app() call
        if self.window.as_ref().map(|w| w.id()) != Some(id) {
            return;
        }
        let ev = match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => Ev::Close,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => Ev::Resized,
            WindowEvent::RedrawRequested => Ev::Redraw,
            WindowEvent::CursorMoved { position, .. } => Ev::Move(position.x, position.y),
            WindowEvent::CursorLeft { .. } => Ev::Move(-1e9, -1e9),
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => Ev::Button(state == ElementState::Pressed),
            WindowEvent::MouseWheel { delta, .. } => Ev::Wheel(match delta {
                MouseScrollDelta::LineDelta(_, y) => y * 40.0,
                MouseScrollDelta::PixelDelta(p) => p.y as f32,
            }),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let named = match &event.logical_key {
                    WKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
                    WKey::Named(NamedKey::Delete) => Some(Key::Delete),
                    WKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
                    WKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
                    WKey::Named(NamedKey::Home) => Some(Key::Home),
                    WKey::Named(NamedKey::End) => Some(Key::End),
                    WKey::Named(NamedKey::Enter) => Some(Key::Enter),
                    WKey::Named(NamedKey::Tab) => Some(Key::Tab),
                    WKey::Named(NamedKey::Escape) => Some(Key::Escape),
                    _ => None,
                };
                if let Some(k) = named {
                    Ev::Key(k)
                } else if let Some(t) = &event.text {
                    for c in t.chars().filter(|c| !c.is_control()) {
                        self.events.push(Ev::Key(Key::Char(c)));
                    }
                    return;
                } else {
                    return;
                }
            }
            _ => return,
        };
        self.events.push(ev);
    }
}

thread_local! {
    /// winit allows one event loop per process; it is kept for later `ui_app` calls.
    static EVENT_LOOP: RefCell<Option<EventLoop<()>>> = const { RefCell::new(None) };
}

fn make_event_loop() -> Result<EventLoop<()>, String> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn pthread_main_np() -> i32;
        }
        // winit would abort the process; report it as a normal runtime error instead
        if unsafe { pthread_main_np() } == 0 {
            return Err("macOS only allows windows on the main thread, and Firefly programs run on a worker thread (not supported yet)".into());
        }
    }
    #[allow(unused_mut)]
    let mut b = EventLoop::builder();
    // Firefly programs run on a spawned thread, not the process's main thread.
    #[cfg(any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd"))]
    {
        winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(&mut b, true);
        winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(&mut b, true);
    }
    #[cfg(windows)]
    {
        winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut b, true);
    }
    b.build().map_err(|e| e.to_string())
}

fn frame(view: i64, start: Instant) {
    with(|c| c.time = start.elapsed().as_secs_f64());
    run_frame(view);
    settle(view);
}

pub fn run(title: &str, view: i64) {
    let mut el = match EVENT_LOOP.with(|c| c.borrow_mut().take()) {
        Some(el) => el,
        None => make_event_loop().unwrap_or_else(|e| {
            rt_error(0, &format!("cannot open a window: {e}\n(no display? set FIREFLY_UI_SNAPSHOT=out.png to render offscreen)"))
        }),
    };
    let size = with(|c| (c.width as f64, c.height as f64));
    let mut app = App { title: title.to_string(), size, window: None, context: None, surface: None, events: Vec::new(), error: None };
    let start = Instant::now();
    let tick = Duration::from_micros(16_667);
    let mut next_tick = Instant::now();
    let mut first = true;
    let mut need_paint = false;
    let trace = std::env::var_os("FIREFLY_UI_TRACE").is_some();
    loop {
        let animating = with(|c| c.redraw);
        let timeout = if first || need_paint || app.window.is_none() {
            Some(Duration::ZERO)
        } else if animating {
            Some(next_tick.saturating_duration_since(Instant::now()))
        } else {
            None
        };
        let status = crate::thread::blocking(|| el.pump_app_events(timeout, &mut app));
        if let Some(e) = app.error.take() {
            rt_error(0, &format!("cannot open a window: {e}"));
        }
        let mut closing = matches!(status, PumpStatus::Exit(_));
        let Some(win) = app.window.clone() else {
            if closing {
                break;
            }
            continue;
        };
        let scale = win.scale_factor() as f32;
        let ps = win.inner_size();
        with(|c| {
            c.width = ps.width.max(1) as f32 / scale;
            c.height = ps.height.max(1) as f32 / scale;
        });
        let mut dirty = first;
        if animating && Instant::now() >= next_tick {
            dirty = true;
            next_tick = Instant::now() + tick;
        }
        for ev in std::mem::take(&mut app.events) {
            if trace {
                eprintln!("[ui] {ev:?}");
            }
            match ev {
                Ev::Move(x, y) => {
                    with(|c| c.input.mouse = (x as f32 / scale, y as f32 / scale));
                    dirty = true;
                }
                Ev::Button(d) => {
                    with(|c| {
                        c.input.down = d;
                        if d {
                            c.input.pressed = true;
                        } else {
                            c.input.released = true;
                        }
                    });
                    // one frame per button transition so a fast click is still press + release
                    frame(view, start);
                    dirty = false;
                    need_paint = true;
                }
                Ev::Key(k) => {
                    with(|c| c.input.keys.push(k));
                    dirty = true;
                }
                Ev::Wheel(dy) => {
                    with(|c| c.scroll_by(dy));
                    dirty = true;
                }
                Ev::Resized => dirty = true,
                Ev::Redraw => need_paint = true,
                Ev::Close => closing = true,
            }
            if closing || with(|c| c.close) {
                break;
            }
        }
        if closing || with(|c| c.close) {
            break;
        }
        if dirty {
            frame(view, start);
            need_paint = true;
        }
        if with(|c| c.close) {
            break;
        }
        if need_paint {
            let (pw, ph) = (ps.width.max(1), ps.height.max(1));
            if let Some(surface) = app.surface.as_mut() {
                let r = crate::thread::blocking(|| -> Result<(), String> {
                    let (nw, nh) = (NonZeroU32::new(pw).unwrap(), NonZeroU32::new(ph).unwrap());
                    surface.resize(nw, nh).map_err(|e| e.to_string())?;
                    let mut buf = surface.buffer_mut().map_err(|e| e.to_string())?;
                    with(|c| c.paint(&mut paint::Target { px: &mut buf[..], w: pw as usize, h: ph as usize, scale }));
                    buf.present().map_err(|e| e.to_string())
                });
                if let Err(e) = r {
                    rt_error(0, &format!("cannot draw the window: {e}"));
                }
            }
            need_paint = false;
        }
        first = false;
    }
    // close the window and let the event loop process its destruction
    app.surface = None;
    app.context = None;
    app.window = None;
    crate::thread::blocking(|| {
        let _ = el.pump_app_events(Some(Duration::ZERO), &mut app);
    });
    EVENT_LOOP.with(|c| *c.borrow_mut() = Some(el));
}
