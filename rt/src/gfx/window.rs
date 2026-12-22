//! The game window: winit, pumped once per frame (`pump_app_events` with a zero timeout).
//! The winit event loop is per process and lives on the process's main thread
//! (`gui::platform`): pumping and window creation run there while the game thread waits in a
//! GC-safe region, so the GC and other Firefly threads are never held up by the OS, and the
//! same structure works on macOS (windows on the main thread). UI windows and game windows
//! share the loop, so a program may open them one after another.
#![cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]

use super::input::KeySel;
use std::sync::Arc;
use std::time::Duration;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::pump_events::EventLoopExtPumpEvents;
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowId};

#[derive(Debug)]
pub enum Ev {
    Close,
    Key(usize, bool),
    Text(String),
    Move(f64, f64),
    Raw(f64, f64),
    Button(usize, bool),
    Wheel(f32, f32),
    Focus(bool),
}

struct App {
    attrs: Option<winit::window::WindowAttributes>,
    window: Option<Arc<Window>>,
    events: Vec<Ev>,
    error: Option<String>,
}

impl App {
    fn ensure(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() || self.error.is_some() {
            return;
        }
        if let Some(a) = self.attrs.take() {
            match el.create_window(a) {
                Ok(w) => self.window = Some(Arc::new(w)),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
}

fn key_index(k: KeyCode) -> Option<usize> {
    use KeyCode::*;
    let name = match k {
        KeyA => "A", KeyB => "B", KeyC => "C", KeyD => "D", KeyE => "E", KeyF => "F", KeyG => "G", KeyH => "H", KeyI => "I",
        KeyJ => "J", KeyK => "K", KeyL => "L", KeyM => "M", KeyN => "N", KeyO => "O", KeyP => "P", KeyQ => "Q", KeyR => "R",
        KeyS => "S", KeyT => "T", KeyU => "U", KeyV => "V", KeyW => "W", KeyX => "X", KeyY => "Y", KeyZ => "Z",
        Digit0 => "0", Digit1 => "1", Digit2 => "2", Digit3 => "3", Digit4 => "4", Digit5 => "5", Digit6 => "6", Digit7 => "7", Digit8 => "8", Digit9 => "9",
        Space => "Space", Enter => "Enter", Escape => "Escape", Tab => "Tab", Backspace => "Backspace", Delete => "Delete", Insert => "Insert",
        Home => "Home", End => "End", PageUp => "PageUp", PageDown => "PageDown",
        ArrowLeft => "Left", ArrowRight => "Right", ArrowUp => "Up", ArrowDown => "Down",
        ShiftLeft => "LShift", ShiftRight => "RShift", ControlLeft => "LCtrl", ControlRight => "RCtrl", AltLeft => "LAlt", AltRight => "RAlt",
        SuperLeft => "LSuper", SuperRight => "RSuper",
        F1 => "F1", F2 => "F2", F3 => "F3", F4 => "F4", F5 => "F5", F6 => "F6", F7 => "F7", F8 => "F8", F9 => "F9", F10 => "F10", F11 => "F11", F12 => "F12",
        Minus => "Minus", Equal => "Equal", BracketLeft => "LeftBracket", BracketRight => "RightBracket", Backslash => "Backslash",
        Semicolon => "Semicolon", Quote => "Quote", Backquote => "Backquote", Comma => "Comma", Period => "Period", Slash => "Slash",
        Numpad0 => "Num0", Numpad1 => "Num1", Numpad2 => "Num2", Numpad3 => "Num3", Numpad4 => "Num4", Numpad5 => "Num5", Numpad6 => "Num6",
        Numpad7 => "Num7", Numpad8 => "Num8", Numpad9 => "Num9", NumpadAdd => "NumAdd", NumpadSubtract => "NumSubtract",
        NumpadMultiply => "NumMultiply", NumpadDivide => "NumDivide", NumpadEnter => "NumEnter", NumpadDecimal => "NumDecimal", CapsLock => "CapsLock",
        _ => return None,
    };
    match super::input::key_code(name) {
        Some(KeySel::One(i)) => Some(i),
        _ => None,
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, el: &ActiveEventLoop, _c: StartCause) {
        self.ensure(el);
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.ensure(el);
    }
    fn window_event(&mut self, _el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().map(|w| w.id()) != Some(id) {
            return;
        }
        let ev = match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => Ev::Close,
            WindowEvent::Focused(f) => Ev::Focus(f),
            WindowEvent::CursorMoved { position, .. } => Ev::Move(position.x, position.y),
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(_) => return,
                };
                Ev::Button(b, state == ElementState::Pressed)
            }
            WindowEvent::MouseWheel { delta, .. } => match delta {
                MouseScrollDelta::LineDelta(x, y) => Ev::Wheel(x, y),
                MouseScrollDelta::PixelDelta(p) => Ev::Wheel(p.x as f32 / 40.0, p.y as f32 / 40.0),
            },
            WindowEvent::KeyboardInput { event, .. } => {
                let down = event.state == ElementState::Pressed;
                if down {
                    if let Some(t) = &event.text {
                        let t: String = t.chars().filter(|c| !c.is_control()).collect();
                        if !t.is_empty() {
                            self.events.push(Ev::Text(t));
                        }
                    }
                }
                if event.repeat {
                    return;
                }
                match event.physical_key {
                    PhysicalKey::Code(k) => match key_index(k) {
                        Some(i) => Ev::Key(i, down),
                        None => return,
                    },
                    _ => return,
                }
            }
            _ => return,
        };
        self.events.push(ev);
    }
    fn device_event(&mut self, _el: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event {
            self.events.push(Ev::Raw(delta.0, delta.1));
        }
    }
}

pub struct Win {
    pub window: Arc<Window>,
    app: App,
}

fn pump_main(app: &mut App, timeout: Duration) {
    let a = crate::gui::platform::AssertSend(app);
    let _ = crate::gui::platform::with_event_loop(move |el| {
        let a = a;
        let _ = el.pump_app_events(Some(timeout), a.0);
    });
}

impl Win {
    pub fn open(title: &str, size: (f32, f32), fullscreen: bool, resizable: bool) -> Result<Win, String> {
        crate::gui::platform::with_event_loop(|_| ())?;
        let mut attrs = Window::default_attributes()
            .with_title(title.to_string())
            .with_inner_size(winit::dpi::LogicalSize::new(size.0 as f64, size.1 as f64))
            .with_resizable(resizable);
        if fullscreen {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let mut app = App { attrs: Some(attrs), window: None, events: Vec::new(), error: None };
        for _ in 0..200 {
            pump_main(&mut app, Duration::from_millis(5));
            if app.window.is_some() || app.error.is_some() {
                break;
            }
        }
        if let Some(e) = app.error.take() {
            return Err(e);
        }
        let Some(window) = app.window.clone() else {
            return Err("the window system did not create the window".into());
        };
        app.events.clear();
        Ok(Win { window, app })
    }

    pub fn pump(&mut self) -> Vec<Ev> {
        pump_main(&mut self.app, Duration::ZERO);
        std::mem::take(&mut self.app.events)
    }

    // window methods run on the main thread (required on macOS, harmless elsewhere)
    pub fn scale(&self) -> f32 {
        let w = &self.window;
        crate::gui::platform::run_on_main(move || w.scale_factor() as f32)
    }

    pub fn phys_size(&self) -> (u32, u32) {
        let w = &self.window;
        let s = crate::gui::platform::run_on_main(move || w.inner_size());
        (s.width.max(1), s.height.max(1))
    }

    pub fn set_fullscreen(&self, on: bool) {
        let w = &self.window;
        crate::gui::platform::run_on_main(move || w.set_fullscreen(if on { Some(Fullscreen::Borderless(None)) } else { None }));
    }

    /// 0 normal, 1 hidden, 2 locked (hidden, relative motion only: mouse look)
    pub fn set_cursor(&self, mode: i64) {
        let w = &self.window;
        crate::gui::platform::run_on_main(move || Self::cursor_on_main(w, mode));
    }

    fn cursor_on_main(window: &Arc<Window>, mode: i64) {
        let w = window;
        w.set_cursor_visible(mode == 0);
        if mode == 2 {
            if w.set_cursor_grab(CursorGrabMode::Locked).is_err() {
                let _ = w.set_cursor_grab(CursorGrabMode::Confined);
            }
        } else {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
        }
    }

    pub fn close(mut self) {
        self.app.window = None;
        let w = crate::gui::platform::AssertSend(self.window);
        crate::gui::platform::run_on_main(move || drop(w));
        pump_main(&mut self.app, Duration::ZERO);
    }
}
