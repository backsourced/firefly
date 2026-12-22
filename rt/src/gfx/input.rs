//! Input state for games: keyboard (by physical key, so WASD works on any layout), mouse,
//! gamepads and typed text, plus the test script language (FIREFLY_GFX_SCRIPT).
//!
//! "Edges" (just pressed / just released, wheel, mouse delta, typed text) accumulate from
//! the OS events until the game's next fixed update has run (`end_update`), so a fixed
//! update sees every press exactly once even when frames and updates do not line up.

use std::collections::VecDeque;

pub const NKEYS: usize = 128;

/// Key names accepted by `Keyboard.down(name)` etc. Index = key code.
pub const KEY_NAMES: &[&str] = &[
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", // 0..26
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", // 26..36
    "Space", "Enter", "Escape", "Tab", "Backspace", "Delete", "Insert", "Home", "End", "PageUp", "PageDown", // 36..47
    "Left", "Right", "Up", "Down", // 47..51
    "LShift", "RShift", "LCtrl", "RCtrl", "LAlt", "RAlt", "LSuper", "RSuper", // 51..59
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", // 59..71
    "Minus", "Equal", "LeftBracket", "RightBracket", "Backslash", "Semicolon", "Quote", "Backquote", "Comma", "Period", "Slash", // 71..82
    "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9", // 82..92
    "NumAdd", "NumSubtract", "NumMultiply", "NumDivide", "NumEnter", "NumDecimal", "CapsLock", // 92..99
];

/// Key code for a name (case-insensitive for letters; "Shift"/"Ctrl"/"Alt"/"Super" mean either side).
pub fn key_code(name: &str) -> Option<KeySel> {
    match name {
        "Shift" => return Some(KeySel::Either(51, 52)),
        "Ctrl" | "Control" => return Some(KeySel::Either(53, 54)),
        "Alt" => return Some(KeySel::Either(55, 56)),
        "Super" | "Meta" | "Cmd" => return Some(KeySel::Either(57, 58)),
        "Return" => return Some(KeySel::One(37)),
        "Esc" => return Some(KeySel::One(38)),
        " " => return Some(KeySel::One(36)),
        _ => {}
    }
    if name.len() == 1 {
        let c = name.as_bytes()[0].to_ascii_uppercase();
        if c.is_ascii_uppercase() {
            return Some(KeySel::One((c - b'A') as usize));
        }
    }
    KEY_NAMES.iter().position(|k| k.eq_ignore_ascii_case(name)).map(KeySel::One)
}

#[derive(Clone, Copy)]
pub enum KeySel {
    One(usize),
    Either(usize, usize),
}

pub const PAD_BUTTONS: &[&str] = &[
    "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "Back", "Start", "Guide", "LStick", "RStick", "DPadUp", "DPadDown", "DPadLeft", "DPadRight",
];
pub const PAD_AXES: &[&str] = &["LeftX", "LeftY", "RightX", "RightY", "LT", "RT"];

pub fn pad_button(name: &str) -> Option<usize> {
    let alias = match name {
        "South" | "Cross" => "A",
        "East" | "Circle" => "B",
        "West" | "Square" => "X",
        "North" | "Triangle" => "Y",
        "Select" => "Back",
        "L1" => "LB",
        "R1" => "RB",
        "L2" => "LT",
        "R2" => "RT",
        "Up" => "DPadUp",
        "Down" => "DPadDown",
        "Left" => "DPadLeft",
        "Right" => "DPadRight",
        n => n,
    };
    PAD_BUTTONS.iter().position(|b| b.eq_ignore_ascii_case(alias))
}
pub fn pad_axis(name: &str) -> Option<usize> {
    PAD_AXES.iter().position(|b| b.eq_ignore_ascii_case(name))
}

#[derive(Clone, Default)]
pub struct Pad {
    pub name: String,
    pub connected: bool,
    pub down: [bool; 17],
    pub pressed: [bool; 17],
    pub released: [bool; 17],
    pub axes: [f32; 6],
}

impl Pad {
    pub fn set_button(&mut self, b: usize, d: bool) {
        if b >= 17 {
            return;
        }
        if d && !self.down[b] {
            self.pressed[b] = true;
        }
        if !d && self.down[b] {
            self.released[b] = true;
        }
        self.down[b] = d;
    }
}

pub struct Input {
    pub down: [bool; NKEYS],
    pub pressed: [bool; NKEYS],
    pub released: [bool; NKEYS],
    pub text: String,
    /// mouse position in game coordinates (logical pixels, or virtual pixels)
    pub mouse: (f32, f32),
    pub mouse_delta: (f32, f32),
    pub wheel: (f32, f32),
    pub buttons: [bool; 5],
    pub bpressed: [bool; 5],
    pub breleased: [bool; 5],
    pub pads: Vec<Pad>,
    pub focused: bool,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            down: [false; NKEYS],
            pressed: [false; NKEYS],
            released: [false; NKEYS],
            text: String::new(),
            mouse: (0.0, 0.0),
            mouse_delta: (0.0, 0.0),
            wheel: (0.0, 0.0),
            buttons: [false; 5],
            bpressed: [false; 5],
            breleased: [false; 5],
            pads: Vec::new(),
            focused: true,
        }
    }
}

impl Input {
    pub fn set_key(&mut self, k: usize, d: bool) {
        if k >= NKEYS {
            return;
        }
        if d && !self.down[k] {
            self.pressed[k] = true;
        }
        if !d && self.down[k] {
            self.released[k] = true;
        }
        self.down[k] = d;
    }
    pub fn set_button(&mut self, b: usize, d: bool) {
        if b >= 5 {
            return;
        }
        if d && !self.buttons[b] {
            self.bpressed[b] = true;
        }
        if !d && self.buttons[b] {
            self.breleased[b] = true;
        }
        self.buttons[b] = d;
    }
    /// Called after each fixed update: per-update events have been seen.
    pub fn end_update(&mut self) {
        self.pressed = [false; NKEYS];
        self.released = [false; NKEYS];
        self.bpressed = [false; 5];
        self.breleased = [false; 5];
        self.text.clear();
        self.mouse_delta = (0.0, 0.0);
        self.wheel = (0.0, 0.0);
        for p in self.pads.iter_mut() {
            p.pressed = [false; 17];
            p.released = [false; 17];
        }
    }
    /// Window lost focus: release everything so keys do not stick.
    pub fn release_all(&mut self) {
        for k in 0..NKEYS {
            self.set_key(k, false);
        }
        for b in 0..5 {
            self.set_button(b, false);
        }
    }
    pub fn sel(&self, s: KeySel, arr: &[bool; NKEYS]) -> bool {
        match s {
            KeySel::One(k) => arr[k],
            KeySel::Either(a, b) => arr[a] || arr[b],
        }
    }
}

// ---------------------------------------------------------------- scripts

/// One step of a test script. See docs/gfx.md "Headless runs and test scripts".
#[derive(Debug, Clone)]
pub enum Step {
    Wait(u32),
    KeyDown(usize),
    KeyUp(usize),
    MouseMove(f32, f32),
    MouseDown(usize),
    MouseUp(usize),
    Wheel(f32),
    Text(String),
    PadDown(usize),
    PadUp(usize),
    PadAxis(usize, f32),
    Resize(f32, f32),
    Quit,
}

pub struct Script {
    pub steps: VecDeque<Step>,
    pub wait: u32,
    pub extra: u32,
}

fn mouse_button(s: &str) -> Result<usize, String> {
    match s.trim() {
        "" | "left" | "0" => Ok(0),
        "right" | "1" => Ok(1),
        "middle" | "2" => Ok(2),
        o => Err(format!("unknown mouse button '{o}' (left, right, middle)")),
    }
}

fn key_one(name: &str) -> Result<usize, String> {
    match key_code(name.trim()) {
        Some(KeySel::One(k)) | Some(KeySel::Either(k, _)) => Ok(k),
        None => Err(format!("unknown key '{}'", name.trim())),
    }
}

fn num<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("expected a number, got '{}'", s.trim()))
}

fn pair(s: &str) -> Result<(f32, f32), String> {
    let (a, b) = s.split_once(',').ok_or_else(|| format!("expected 'x,y', got '{s}'"))?;
    Ok((num(a)?, num(b)?))
}

/// Parse a script such as `frames:10; key:Space; hold:Right=30; mouse:100,200; click`.
pub fn parse_script(src: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for raw in src.split(';') {
        let step = raw.trim();
        if step.is_empty() {
            continue;
        }
        let (cmd, arg) = step.split_once(':').map(|(c, a)| (c.trim(), a.trim())).unwrap_or((step, ""));
        let err = |e: String| format!("gfx script step '{step}': {e}");
        match cmd {
            "frames" | "wait" => out.push(Step::Wait(if arg.is_empty() { 1 } else { num(arg).map_err(err)? })),
            "key" | "tap" => {
                for k in arg.split(',') {
                    let k = key_one(k).map_err(err)?;
                    out.extend([Step::KeyDown(k), Step::Wait(1), Step::KeyUp(k)]);
                }
            }
            "down" => out.push(Step::KeyDown(key_one(arg).map_err(err)?)),
            "up" => out.push(Step::KeyUp(key_one(arg).map_err(err)?)),
            "hold" => {
                let (k, n) = arg.split_once('=').unwrap_or((arg, "1"));
                let k = key_one(k).map_err(err)?;
                out.extend([Step::KeyDown(k), Step::Wait(num(n).map_err(err)?), Step::KeyUp(k)]);
            }
            "mouse" | "move" => {
                let (x, y) = pair(arg).map_err(err)?;
                out.push(Step::MouseMove(x, y));
            }
            "click" => {
                // "click", "click:right", "click:100,200", "click:100,200,right"
                let parts: Vec<&str> = arg.split(',').map(str::trim).collect();
                let mut b = 0;
                if parts.len() >= 2 {
                    out.push(Step::MouseMove(num(parts[0]).map_err(err)?, num(parts[1]).map_err(err)?));
                    if parts.len() > 2 {
                        b = mouse_button(parts[2]).map_err(err)?;
                    }
                } else if !arg.is_empty() {
                    b = mouse_button(arg).map_err(err)?;
                }
                out.extend([Step::MouseDown(b), Step::Wait(1), Step::MouseUp(b)]);
            }
            "mousedown" => out.push(Step::MouseDown(mouse_button(arg).map_err(err)?)),
            "mouseup" => out.push(Step::MouseUp(mouse_button(arg).map_err(err)?)),
            "wheel" => out.push(Step::Wheel(num(arg).map_err(err)?)),
            "type" => out.extend([Step::Text(arg.to_string()), Step::Wait(1)]),
            "pad" => {
                for b in arg.split(',') {
                    let b = pad_button(b.trim()).ok_or_else(|| err(format!("unknown gamepad button '{}'", b.trim())))?;
                    out.extend([Step::PadDown(b), Step::Wait(1), Step::PadUp(b)]);
                }
            }
            "padhold" => {
                let (b, n) = arg.split_once('=').unwrap_or((arg, "1"));
                let b = pad_button(b.trim()).ok_or_else(|| err(format!("unknown gamepad button '{}'", b.trim())))?;
                out.extend([Step::PadDown(b), Step::Wait(num(n).map_err(err)?), Step::PadUp(b)]);
            }
            "paddown" => out.push(Step::PadDown(pad_button(arg).ok_or_else(|| err(format!("unknown gamepad button '{arg}'")))?)),
            "padup" => out.push(Step::PadUp(pad_button(arg).ok_or_else(|| err(format!("unknown gamepad button '{arg}'")))?)),
            "axis" | "padaxis" => {
                let (a, v) = arg.split_once('=').ok_or_else(|| err("expected axis=value".into()))?;
                let a = pad_axis(a.trim()).ok_or_else(|| err(format!("unknown gamepad axis '{}'", a.trim())))?;
                out.push(Step::PadAxis(a, num(v).map_err(err)?));
            }
            "resize" => {
                let (w, h) = pair(arg).map_err(err)?;
                out.push(Step::Resize(w, h));
            }
            "quit" => out.push(Step::Quit),
            _ => return Err(err("unknown step (frames, key, down, up, hold, mouse, click, mousedown, mouseup, wheel, type, pad, padhold, axis, resize, quit)".into())),
        }
    }
    Ok(out)
}
