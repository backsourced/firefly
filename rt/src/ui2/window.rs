//! Desktop windows of the component UI: winit windows (created and pumped on the process's main
//! thread, gui/platform.rs), drawn by the GPU renderer (gpu.rs, wgpu) or, without a usable GPU,
//! by the software rasteriser through softbuffer. Several windows; sizes are remembered per app.

use super::dom::OpEffect;
use super::{settle, with, KeyIn};
use crate::gui::platform::{run_on_main, with_event_loop, AssertSend};
use crate::sys::rt_error;
use std::cell::RefCell;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

#[derive(Debug)]
enum PEv {
    Move(f32, f32),
    Left,
    Button(i32, bool),
    Wheel(f32, f32),
    Key(KeyIn),
    Text(String),
    Resized,
    Close,
    Redraw,
}

struct Handler {
    pending: Vec<(u32, winit::window::WindowAttributes)>,
    created: Vec<(u32, Arc<Window>)>,
    ids: HashMap<WindowId, u32>,
    events: Vec<(u32, PEv)>,
    mods: ModifiersState,
    error: Option<String>,
}

fn named(k: &NamedKey) -> Option<&'static str> {
    Some(match k {
        NamedKey::Enter => "Enter",
        NamedKey::Escape => "Escape",
        NamedKey::Tab => "Tab",
        NamedKey::Backspace => "Backspace",
        NamedKey::Delete => "Delete",
        NamedKey::ArrowLeft => "ArrowLeft",
        NamedKey::ArrowRight => "ArrowRight",
        NamedKey::ArrowUp => "ArrowUp",
        NamedKey::ArrowDown => "ArrowDown",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        NamedKey::Space => " ",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        NamedKey::Insert => "Insert",
        _ => return None,
    })
}

impl Handler {
    fn create(&mut self, el: &ActiveEventLoop) {
        for (id, attrs) in std::mem::take(&mut self.pending) {
            match el.create_window(attrs) {
                Ok(w) => {
                    w.set_ime_allowed(true);
                    self.ids.insert(w.id(), id);
                    self.created.push((id, Arc::new(w)));
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
}

impl ApplicationHandler for Handler {
    fn new_events(&mut self, el: &ActiveEventLoop, _c: StartCause) {
        self.create(el);
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.create(el);
    }
    fn user_event(&mut self, el: &ActiveEventLoop, _e: ()) {
        self.create(el);
    }
    fn window_event(&mut self, _el: &ActiveEventLoop, wid: WindowId, event: WindowEvent) {
        let Some(&id) = self.ids.get(&wid) else { return };
        let e = match event {
            WindowEvent::CloseRequested => PEv::Close,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => PEv::Resized,
            WindowEvent::RedrawRequested => PEv::Redraw,
            WindowEvent::CursorMoved { position, .. } => PEv::Move(position.x as f32, position.y as f32),
            WindowEvent::CursorLeft { .. } => PEv::Left,
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                PEv::Button(b, state == ElementState::Pressed)
            }
            WindowEvent::MouseWheel { delta, .. } => match delta {
                MouseScrollDelta::LineDelta(x, y) => PEv::Wheel(x * 48.0, y * 48.0),
                MouseScrollDelta::PixelDelta(p) => PEv::Wheel(p.x as f32, p.y as f32),
            },
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                return;
            }
            WindowEvent::Ime(Ime::Commit(s)) => PEv::Text(s),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let m = self.mods;
                let key = match &event.logical_key {
                    WKey::Named(n) => match named(n) {
                        Some(s) => s.to_string(),
                        None => return,
                    },
                    WKey::Character(c) => c.to_string(),
                    _ => return,
                };
                PEv::Key(KeyIn { key, ctrl: m.control_key(), shift: m.shift_key(), alt: m.alt_key(), meta: m.super_key() })
            }
            _ => return,
        };
        self.events.push((id, e));
    }
}

/// How a window's pixels get on screen.
enum Surface {
    Gpu(super::gpu::WinGpu),
    #[allow(dead_code)]
    Soft(softbuffer::Context<Arc<Window>>, softbuffer::Surface<Arc<Window>, Arc<Window>>),
}

struct DWin {
    window: Arc<Window>,
    surface: Option<Surface>,
    cursor: u8,
    title: String,
}

thread_local! {
    static EFFECTS: RefCell<Vec<OpEffect>> = const { RefCell::new(Vec::new()) };
}

/// Window changes requested by ops (applied by the run loop).
pub fn effects(fx: Vec<OpEffect>) {
    EFFECTS.with(|e| e.borrow_mut().extend(fx));
}

fn pump(h: &mut Handler, timeout: Option<Duration>) {
    let a = AssertSend(h);
    let r = with_event_loop(move |el| {
        let a = a;
        let _ = crate::gui::platform::pump(el, timeout, a.0);
    });
    if let Err(e) = r {
        rt_error(0, &format!("cannot open a window: {e}\n(no display? set FIREFLY_UI_SNAPSHOT=out.png to render offscreen)"));
    }
}

fn open(h: &mut Handler, id: u32) -> Arc<Window> {
    let (title, w, hh) = with(|host| {
        let win = host.tree.win(id);
        (win.title.clone(), win.w, win.h)
    });
    let saved = super::store_get(&title, &format!("__window{id}"));
    let (mut w, mut hh) = (w, hh);
    if let Some((a, b)) = saved.split_once('x') {
        if let (Ok(a), Ok(b)) = (a.parse::<f32>(), b.parse::<f32>()) {
            if a >= 100.0 && b >= 80.0 {
                w = a;
                hh = b;
            }
        }
    }
    let attrs = Window::default_attributes().with_title(title).with_inner_size(winit::dpi::LogicalSize::new(w as f64, hh as f64));
    h.pending.push((id, attrs));
    super::platform_wake();
    for _ in 0..400 {
        pump(h, Some(Duration::from_millis(5)));
        if let Some(e) = h.error.take() {
            rt_error(0, &format!("cannot open a window: {e}"));
        }
        if let Some(p) = h.created.iter().position(|(i, _)| *i == id) {
            return h.created.remove(p).1;
        }
    }
    rt_error(0, "the window system did not create the window")
}

fn make_surface(window: &Arc<Window>) -> Surface {
    if std::env::var("FIREFLY_UI_SOFTWARE").map(|v| v != "0").unwrap_or(false) {
        return soft_surface(window);
    }
    match super::gpu::WinGpu::new(window.clone()) {
        Ok(g) => Surface::Gpu(g),
        Err(e) => {
            if std::env::var_os("FIREFLY_UI_TRACE").is_some() {
                eprintln!("[ui] GPU unavailable ({e}); using the software renderer");
            }
            soft_surface(window)
        }
    }
}

fn soft_surface(window: &Arc<Window>) -> Surface {
    let w = AssertSend(window.clone());
    let r = run_on_main(move || {
        let w = w;
        let ctx = softbuffer::Context::new(w.0.clone()).map_err(|e| e.to_string())?;
        let s = softbuffer::Surface::new(&ctx, w.0.clone()).map_err(|e| e.to_string())?;
        Ok::<_, String>(AssertSend((ctx, s)))
    });
    match r {
        Ok(AssertSend((c, s))) => Surface::Soft(c, s),
        Err(e) => rt_error(0, &format!("cannot draw the window: {e}")),
    }
}

fn win_metrics(w: &Arc<Window>) -> (f32, u32, u32) {
    let w2 = w.clone();
    run_on_main(move || {
        let s = w2.inner_size();
        (w2.scale_factor() as f32, s.width.max(1), s.height.max(1))
    })
}

fn present(id: u32, dw: &mut DWin) {
    let (scale, pw, ph) = win_metrics(&dw.window);
    let Some(surface) = dw.surface.as_mut() else { return };
    match surface {
        Surface::Gpu(g) => {
            let r = with(|h| {
                let w = h.wins.iter().find(|w| w.id == id).unwrap();
                g.render(&w.items, (pw, ph), scale)
            });
            if let Err(e) = r {
                rt_error(0, &format!("cannot draw the window: {e}"));
            }
        }
        Surface::Soft(_, sf) => {
            let (px, _, _) = with(|h| {
                let w = h.wins.iter().find(|w| w.id == id).unwrap();
                (super::paint::rasterize(&w.items, pw as usize, ph as usize, scale), 0, 0)
            });
            let sf = AssertSend(sf);
            let px = &px;
            let r = run_on_main(move || -> Result<(), String> {
                let sf = sf;
                sf.0.resize(NonZeroU32::new(pw).unwrap(), NonZeroU32::new(ph).unwrap()).map_err(|e| e.to_string())?;
                let mut buf = sf.0.buffer_mut().map_err(|e| e.to_string())?;
                let n = buf.len().min(px.len());
                buf[..n].copy_from_slice(&px[..n]);
                buf.present().map_err(|e| e.to_string())
            });
            if let Err(e) = r {
                rt_error(0, &format!("cannot draw the window: {e}"));
            }
        }
    }
}

fn set_cursor(dw: &mut DWin, c: u8) {
    if dw.cursor == c {
        return;
    }
    dw.cursor = c;
    let icon = match c {
        1 => CursorIcon::Pointer,
        2 => CursorIcon::Text,
        3 => CursorIcon::ColResize,
        4 => CursorIcon::RowResize,
        5 => CursorIcon::Move,
        6 => CursorIcon::NotAllowed,
        _ => CursorIcon::Default,
    };
    let w = dw.window.clone();
    run_on_main(move || w.set_cursor(icon));
}

fn close(dw: DWin, title: &str, id: u32) {
    let (scale, pw, ph) = win_metrics(&dw.window);
    super::store_set(title, &format!("__window{id}"), &format!("{}x{}", (pw as f32 / scale).round(), (ph as f32 / scale).round()));
    let a = AssertSend((dw.surface, dw.window));
    run_on_main(move || drop(a));
}

/// The desktop event loop of a running app.
pub fn run(closure: i64) {
    let mut h = Handler { pending: Vec::new(), created: Vec::new(), ids: HashMap::new(), events: Vec::new(), mods: ModifiersState::empty(), error: None };
    let mut wins: HashMap<u32, DWin> = HashMap::new();
    let app_title = with(|host| host.title.clone());
    let main = open(&mut h, 1);
    let surface = make_surface(&main);
    wins.insert(1, DWin { window: main, surface: Some(surface), cursor: 255, title: app_title.clone() });
    with(|host| host.events.push_back("flush".into()));
    let trace = std::env::var_os("FIREFLY_UI_TRACE").is_some();
    loop {
        // window ops from the program
        for fx in EFFECTS.with(|e| std::mem::take(&mut *e.borrow_mut())) {
            match fx {
                OpEffect::OpenWindow(id) => {
                    if !wins.contains_key(&id) {
                        let w = open(&mut h, id);
                        let s = make_surface(&w);
                        let title = with(|host| host.tree.win(id).title.clone());
                        wins.insert(id, DWin { window: w, surface: Some(s), cursor: 255, title });
                    }
                }
                OpEffect::CloseWindow(id) => {
                    if let Some(dw) = wins.remove(&id) {
                        let t = dw.title.clone();
                        close(dw, &t, id);
                    }
                    with(|host| host.wins.retain(|w| w.id != id));
                }
                OpEffect::None => {}
                OpEffect::Title(id) => {
                    if let Some(dw) = wins.get_mut(&id) {
                        let t = with(|host| host.tree.win(id).title.clone());
                        dw.title = t.clone();
                        let w = dw.window.clone();
                        run_on_main(move || w.set_title(&t));
                    }
                }
            }
        }
        if wins.is_empty() || !wins.contains_key(&1) || with(|host| host.tree.quit) {
            break;
        }
        // sizes
        for (id, dw) in wins.iter() {
            let (scale, pw, ph) = win_metrics(&dw.window);
            with(|host| {
                let w = host.win_rt(*id);
                let (lw, lh) = (pw as f32 / scale, ph as f32 / scale);
                if (w.w - lw).abs() > 0.1 || (w.h - lh).abs() > 0.1 || w.scale != scale {
                    w.w = lw;
                    w.h = lh;
                    w.scale = scale;
                    w.needs_layout = true;
                }
            });
        }
        if with(|host| !host.events.is_empty()) {
            settle(closure, 8);
        } else {
            with(|host| host.update());
            if with(|host| !host.events.is_empty()) {
                settle(closure, 8);
            }
        }
        // paint
        for (id, dw) in wins.iter_mut() {
            let (needs, cursor) = with(|host| {
                let w = host.win_rt(*id);
                let n = w.needs_paint;
                w.needs_paint = false;
                (n, w.cursor)
            });
            if needs {
                present(*id, dw);
            }
            set_cursor(dw, cursor);
        }
        // wait for input or the next deadline
        let timeout = with(|host| host.next_deadline().map(|d| Duration::from_secs_f64((d - host.now()).clamp(0.0, 1.0))));
        if !EFFECTS.with(|e| e.borrow().is_empty()) || with(|host| host.tree.quit || !host.events.is_empty()) {
            continue;
        }
        pump(&mut h, timeout);
        for (id, e) in std::mem::take(&mut h.events) {
            if trace {
                eprintln!("[ui] window {id}: {e:?}");
            }
            let scale = with(|host| host.win_rt(id).scale);
            match e {
                PEv::Move(x, y) => with(|host| host.pointer_move(id, x / scale, y / scale)),
                PEv::Left => with(|host| {
                    host.pointer = (id, -1.0, -1.0);
                    host.update_hover();
                }),
                PEv::Button(b, d) => {
                    with(|host| host.button(id, b, d));
                    settle(closure, 8);
                }
                PEv::Wheel(dx, dy) => with(|host| host.wheel(id, dx, dy)),
                PEv::Key(k) => {
                    with(|host| host.key_event(id, &k));
                    super::deliver(closure);
                    with(|host| host.key_default(id, &k));
                    settle(closure, 8);
                }
                PEv::Text(s) => with(|host| host.text_input(&s)),
                PEv::Resized => with(|host| host.win_rt(id).needs_layout = true),
                PEv::Redraw => with(|host| host.win_rt(id).needs_paint = true),
                PEv::Close => with(|host| host.push(vec!["close".into(), id.to_string()])),
            }
        }
    }
    for (id, dw) in wins.drain() {
        let t = dw.title.clone();
        close(dw, &t, id);
    }
    pump(&mut h, Some(Duration::ZERO));
}
