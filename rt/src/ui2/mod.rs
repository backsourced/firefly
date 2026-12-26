//! Desktop host of the component UI (std/app.ffx, docs/ui.md).
//!
//! The Firefly reconciler sends batches of ops (`__app_commit`) that create and patch a
//! retained element tree (`dom.rs`); this module lays it out with flexbox (`layout.rs`, taffy),
//! paints it (`paint.rs`: a display list drawn by the GPU renderer `gpu.rs` or the software
//! rasteriser), and turns pointer/keyboard input into events (`__app_poll`) that it hands to
//! the program by calling its `deliver` closure. Text fields are edited here (caret,
//! selection, clipboard, IME commits) and report `input` events.
//!
//! Headless runs (`FIREFLY_UI_SNAPSHOT=out.png`, `FIREFLY_UI_SCRIPT=...`, `FIREFLY_UI_HEADLESS=1`)
//! use a virtual clock and no window: deterministic golden tests.

pub mod css;
pub mod dom;
pub mod gpu;
pub mod layout;
pub mod paint;
pub mod text;
mod window;

use crate::sys::rt_error;
use crate::text::{mk_string, text as rt_text};
use css::Rgba;
use dom::{Kind, Pseudo, Rect, Tree, EV_CLICK, EV_CTX, EV_DBLCLICK, EV_DOWN, EV_ENTER, EV_LEAVE, EV_MOVE, EV_RESIZE, EV_SCROLL, EV_UP};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const US: char = '\u{1f}';

fn ev(parts: &[String]) -> String {
    let mut s = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            s.push(US);
        }
        s.push_str(&p.replace(['\u{1e}', '\u{1f}'], " "));
    }
    s
}

fn f(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r == r.trunc() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

/// A key press as the host sees it (DOM-like names: "a", "Enter", "ArrowLeft", " ").
#[derive(Clone, Debug)]
pub struct KeyIn {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl KeyIn {
    fn mods(&self) -> String {
        let mut m = String::new();
        if self.ctrl {
            m.push('c');
        }
        if self.shift {
            m.push('s');
        }
        if self.alt {
            m.push('a');
        }
        if self.meta {
            m.push('m');
        }
        m
    }
    fn cmd(&self) -> bool {
        self.ctrl || self.meta
    }
    /// Parse "ctrl+shift+a", "Enter", "a".
    pub fn parse(s: &str) -> KeyIn {
        let mut k = KeyIn { key: String::new(), ctrl: false, shift: false, alt: false, meta: false };
        let parts: Vec<&str> = s.split('+').collect();
        for (i, p) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" if !last => k.ctrl = true,
                "shift" if !last => k.shift = true,
                "alt" if !last => k.alt = true,
                "meta" | "cmd" | "super" if !last => k.meta = true,
                other => {
                    k.key = match other {
                        "enter" | "return" => "Enter".into(),
                        "escape" | "esc" => "Escape".into(),
                        "tab" => "Tab".into(),
                        "backspace" => "Backspace".into(),
                        "delete" => "Delete".into(),
                        "left" | "arrowleft" => "ArrowLeft".into(),
                        "right" | "arrowright" => "ArrowRight".into(),
                        "up" | "arrowup" => "ArrowUp".into(),
                        "down" | "arrowdown" => "ArrowDown".into(),
                        "home" => "Home".into(),
                        "end" => "End".into(),
                        "pageup" => "PageUp".into(),
                        "pagedown" => "PageDown".into(),
                        "space" => " ".into(),
                        _ => p.to_string(),
                    }
                }
            }
        }
        k
    }
}

/// Per-window state of the host.
pub struct WinRt {
    pub id: u32,
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub hits: Vec<paint::Hit>,
    pub items: Vec<paint::DItem>,
    pub text_boxes: HashMap<u32, Rect>,
    pub needs_paint: bool,
    pub needs_layout: bool,
    pub cursor: u8,
    pub bg: Rgba,
}

pub struct Host {
    pub tree: Tree,
    pub events: VecDeque<String>,
    pub ps: Pseudo,
    pub wins: Vec<WinRt>,
    pub headless: bool,
    pub vclock: f64,
    start: Instant,
    pub pointer: (u32, f32, f32),
    pub pressed: u32,
    pub capture: u32,
    pub pointer_down: bool,
    last_click: (f64, u32, u32),
    selecting: u32,
    pub prevent: bool,
    pub files: HashMap<i64, String>,
    pub tick_until: f64,
    pub caret_on: bool,
    caret_t: f64,
    pub clipboard: String,
    pub title: String,
    pub dialog_answers: VecDeque<String>,
    pub location: String,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    /// ops committed before the host started (windows opened before run_app)
    static PENDING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn with<R>(f: impl FnOnce(&mut Host) -> R) -> R {
    HOST.with(|h| match h.borrow_mut().as_mut() {
        Some(host) => f(host),
        None => rt_error(0, "the component UI is not running (call run_app first)"),
    })
}

fn has_host() -> bool {
    HOST.with(|h| h.borrow().is_some())
}

impl Host {
    fn new(headless: bool) -> Host {
        Host {
            tree: Tree::default(),
            events: VecDeque::new(),
            ps: Pseudo::default(),
            wins: Vec::new(),
            headless,
            vclock: 0.0,
            start: Instant::now(),
            pointer: (1, -1.0, -1.0),
            pressed: 0,
            capture: 0,
            pointer_down: false,
            last_click: (-10.0, 0, 0),
            selecting: 0,
            prevent: false,
            files: HashMap::new(),
            tick_until: 0.0,
            caret_on: true,
            caret_t: 0.0,
            clipboard: String::new(),
            title: String::new(),
            dialog_answers: VecDeque::new(),
            location: "/".into(),
        }
    }

    pub fn now(&self) -> f64 {
        if self.headless {
            self.vclock
        } else {
            self.start.elapsed().as_secs_f64()
        }
    }

    pub fn win_rt(&mut self, id: u32) -> &mut WinRt {
        if let Some(i) = self.wins.iter().position(|w| w.id == id) {
            return &mut self.wins[i];
        }
        let (w, h) = self.tree.windows.iter().find(|x| x.id == id).map(|x| (x.w, x.h)).unwrap_or((800.0, 600.0));
        self.wins.push(WinRt {
            id,
            w,
            h,
            scale: 1.0,
            hits: Vec::new(),
            items: Vec::new(),
            text_boxes: HashMap::new(),
            needs_paint: true,
            needs_layout: true,
            cursor: 0,
            bg: Rgba::rgb(255, 255, 255),
        });
        self.wins.last_mut().unwrap()
    }

    fn root_of(&self, win: u32) -> u32 {
        self.tree.windows.iter().find(|w| w.id == win).map(|w| w.root).unwrap_or(0)
    }

    pub fn push(&mut self, parts: Vec<String>) {
        self.events.push_back(ev(&parts));
    }

    /// Topmost node at window position (x, y).
    pub fn hit(&self, win: u32, x: f32, y: f32) -> u32 {
        let Some(w) = self.wins.iter().find(|w| w.id == win) else { return 0 };
        for h in w.hits.iter().rev() {
            if h.r.contains(x, y) {
                return h.id;
            }
        }
        0
    }

    fn rect(&self, id: u32) -> Rect {
        self.tree.nodes.get(&id).map(|n| n.rect).unwrap_or_default()
    }

    fn listens(&self, id: u32, bit: u32) -> bool {
        self.tree.nodes.get(&id).is_some_and(|n| n.on & bit != 0)
    }

    fn chain_listens(&self, id: u32, bit: u32) -> bool {
        self.tree.chain(id).iter().any(|c| self.listens(*c, bit))
    }

    fn nearest(&self, id: u32, bit: u32) -> u32 {
        self.tree.chain(id).into_iter().find(|c| self.listens(*c, bit)).unwrap_or(0)
    }

    fn pointer_event(&mut self, kind: &str, target: u32, wx: f32, wy: f32, button: i32) {
        let r = self.rect(target);
        let mods = String::new();
        self.push(vec![kind.into(), target.to_string(), f(wx - r.x), f(wy - r.y), f(wx), f(wy), f(r.w), f(r.h), button.to_string(), mods]);
    }

    fn mark_style(&mut self) {
        for w in &mut self.wins {
            w.needs_layout = true;
            w.needs_paint = true;
        }
    }

    /// Recompute hover (and enter/leave events) for the pointer's current position.
    pub fn update_hover(&mut self) {
        let (win, x, y) = self.pointer;
        let hit = if x < 0.0 { 0 } else { self.hit(win, x, y) };
        let chain = if hit == 0 { Vec::new() } else { self.tree.chain(hit) };
        if chain != self.ps.hover {
            let old = std::mem::take(&mut self.ps.hover);
            for o in &old {
                if !chain.contains(o) && self.listens(*o, EV_LEAVE) {
                    self.push(vec!["leave".into(), o.to_string()]);
                }
            }
            for c in chain.iter().rev() {
                if !old.contains(c) && self.listens(*c, EV_ENTER) {
                    self.push(vec!["enter".into(), c.to_string()]);
                }
            }
            self.ps.hover = chain;
            self.mark_style();
        }
        let cur = self.ps.hover.first().and_then(|h| self.tree.nodes.get(h)).map(|n| n.style.cursor).unwrap_or(0);
        if let Some(w) = self.wins.iter_mut().find(|w| w.id == win) {
            w.cursor = cur;
        }
    }

    pub fn pointer_move(&mut self, win: u32, x: f32, y: f32) {
        self.pointer = (win, x, y);
        if self.pointer_down && self.capture != 0 {
            let t = self.capture;
            if self.listens(t, EV_MOVE) {
                self.pointer_event("move", t, x, y, 1);
            }
        } else {
            self.update_hover();
            if let Some(&h) = self.ps.hover.first() {
                let t = self.nearest(h, EV_MOVE);
                if t != 0 {
                    self.pointer_event("move", t, x, y, 0);
                }
            }
        }
        if self.selecting != 0 && self.pointer_down {
            let id = self.selecting;
            self.place_caret(id, x, y, true);
        }
    }

    fn set_focus(&mut self, id: u32, visible: bool) {
        if self.ps.focus == id {
            self.ps.focus_visible = visible;
            return;
        }
        let old = self.ps.focus;
        if old != 0 && self.listens(old, dom::EV_BLUR) {
            self.push(vec!["blur".into(), old.to_string()]);
        }
        if old != 0 && self.tree.nodes.get(&old).is_some_and(|n| n.kind.editable()) && self.listens(old, dom::EV_CHANGE) {
            let v = self.tree.nodes[&old].value().to_string();
            self.push(vec!["change".into(), old.to_string(), v]);
        }
        self.ps.focus = id;
        self.ps.focus_visible = visible;
        if id != 0 && self.listens(id, dom::EV_FOCUS) {
            self.push(vec!["focus".into(), id.to_string()]);
        }
        self.caret_on = true;
        self.caret_t = self.now();
        self.mark_style();
    }

    pub fn button(&mut self, win: u32, button: i32, down: bool) {
        let (_, x, y) = self.pointer;
        let hit = self.hit(win, x, y);
        if down {
            self.pointer_down = button == 0;
            if button == 0 {
                self.pressed = hit;
                self.ps.active = if hit == 0 { Vec::new() } else { self.tree.chain(hit) };
                self.mark_style();
                // focus the nearest focusable element (or nothing)
                let f = self.tree.chain(hit).into_iter().find(|c| self.tree.nodes.get(c).is_some_and(|n| n.focusable())).unwrap_or(0);
                self.set_focus(f, false);
                if f != 0 && self.tree.nodes.get(&f).is_some_and(|n| n.kind.editable()) {
                    let now = self.now();
                    let dbl = now - self.last_click.0 < 0.4 && self.last_click.1 == f;
                    if dbl {
                        self.select_word(f);
                    } else {
                        self.place_caret(f, x, y, false);
                        self.selecting = f;
                    }
                }
                self.capture = self.tree.chain(hit).into_iter().find(|c| self.listens(*c, EV_MOVE) || self.listens(*c, EV_UP)).unwrap_or(0);
            }
            if hit != 0 && self.chain_listens(hit, EV_DOWN) {
                self.pointer_event("down", hit, x, y, button);
            }
            if button == 2 && hit != 0 && self.chain_listens(hit, EV_CTX) {
                self.pointer_event("ctx", hit, x, y, button);
            }
        } else {
            if button != 0 {
                return;
            }
            self.pointer_down = false;
            self.selecting = 0;
            let cap = std::mem::take(&mut self.capture);
            let up_t = if cap != 0 { cap } else { self.nearest(hit, EV_UP) };
            if up_t != 0 && self.listens(up_t, EV_UP) {
                self.pointer_event("up", up_t, x, y, 0);
            }
            let pressed = std::mem::take(&mut self.pressed);
            self.ps.active.clear();
            self.mark_style();
            if pressed != 0 && hit != 0 && self.tree.chain(hit).contains(&pressed) {
                let now = self.now();
                if self.tree.chain(pressed).iter().any(|c| self.tree.nodes.get(c).is_some_and(|n| n.disabled())) {
                    return;
                }
                if self.chain_listens(pressed, EV_CLICK) {
                    self.pointer_event("click", pressed, x, y, 0);
                }
                let dbl = now - self.last_click.0 < 0.4 && self.last_click.1 == pressed;
                if dbl && self.chain_listens(pressed, EV_DBLCLICK) {
                    self.pointer_event("dblclick", pressed, x, y, 0);
                }
                self.last_click = (if dbl { -10.0 } else { now }, pressed, 0);
            }
            self.update_hover();
        }
    }

    pub fn wheel(&mut self, win: u32, dx: f32, dy: f32) {
        let (_, x, y) = self.pointer;
        let hit = self.hit(win, x, y);
        for c in self.tree.chain(hit) {
            let Some(n) = self.tree.nodes.get_mut(&c) else { continue };
            let (mx, my) = n.max_scroll();
            let vert = dy != 0.0 && n.style.scrolls_y() && my > 0.0;
            let horiz = dx != 0.0 && n.style.scrolls_x() && mx > 0.0;
            if vert || horiz {
                let ty = (n.scroll_target.1 - dy).clamp(0.0, my);
                let tx = (n.scroll_target.0 - dx).clamp(0.0, mx);
                let moved = (ty - n.scroll_target.1).abs() > 0.01 || (tx - n.scroll_target.0).abs() > 0.01;
                if moved || !vert {
                    n.scroll_target = (tx, ty);
                    if self.headless {
                        n.scroll = n.scroll_target;
                    }
                    self.mark_style();
                    return;
                }
            }
        }
    }

    /// Scrolls running towards their targets; true while moving.
    fn step_scroll(&mut self) -> bool {
        let mut moving = false;
        for n in self.tree.nodes.values_mut() {
            let (tx, ty) = n.scroll_target;
            let (sx, sy) = n.scroll;
            if (tx - sx).abs() > 0.5 || (ty - sy).abs() > 0.5 {
                n.scroll = (sx + (tx - sx) * 0.35, sy + (ty - sy) * 0.35);
                moving = true;
            } else if (tx, ty) != (sx, sy) {
                n.scroll = (tx, ty);
                moving = true;
            }
        }
        if moving {
            self.mark_style();
        }
        moving
    }

    // ------------------------------------------------------------ text editing

    fn field_layout(&self, id: u32) -> Option<(text::TextLayout, Rect)> {
        let n = self.tree.nodes.get(&id)?;
        let cr = n.content_rect();
        let l = layout::text_layout(n, if n.kind == Kind::TextArea { Some(cr.w) } else { None });
        Some((l, cr))
    }

    fn place_caret(&mut self, id: u32, x: f32, y: f32, extend: bool) {
        let Some((l, cr)) = self.field_layout(id) else { return };
        let n = self.tree.nodes.get_mut(&id).unwrap();
        let multi = n.kind == Kind::TextArea;
        let lh = l.line_h;
        let ty = if multi { y - cr.y + n.scroll.1 } else { lh / 2.0 };
        let tx = x - cr.x + if multi { 0.0 } else { n.edit.scroll_x };
        let i = l.index_at(tx, ty);
        n.edit.caret = i;
        if !extend {
            n.edit.anchor = i;
        }
        self.caret_on = true;
        self.mark_style();
    }

    fn select_word(&mut self, id: u32) {
        let Some(n) = self.tree.nodes.get_mut(&id) else { return };
        let chars: Vec<char> = n.value().chars().collect();
        let mut a = n.edit.caret.min(chars.len());
        let mut b = a;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        while a > 0 && word(chars[a - 1]) {
            a -= 1;
        }
        while b < chars.len() && word(chars[b]) {
            b += 1;
        }
        n.edit.anchor = a;
        n.edit.caret = b;
        self.mark_style();
    }

    /// Replace the selection with `s`; reports `input`.
    pub fn insert(&mut self, id: u32, s: &str) {
        let Some(n) = self.tree.nodes.get_mut(&id) else { return };
        if n.disabled() {
            return;
        }
        let s: String = if n.kind == Kind::Input { s.replace(['\n', '\r'], " ") } else { s.replace('\r', "") };
        let chars: Vec<char> = n.value().chars().collect();
        let (a, b) = (n.edit.caret.min(n.edit.anchor).min(chars.len()), n.edit.caret.max(n.edit.anchor).min(chars.len()));
        let mut out: String = chars[..a].iter().collect();
        out.push_str(&s);
        out.extend(chars[b..].iter());
        let caret = a + s.chars().count();
        n.props.insert("value".into(), out.clone());
        n.edit.caret = caret;
        n.edit.anchor = caret;
        self.caret_on = true;
        self.push(vec!["input".into(), id.to_string(), out]);
        self.mark_style();
    }

    fn selection_text(&self, id: u32) -> String {
        let Some(n) = self.tree.nodes.get(&id) else { return String::new() };
        let chars: Vec<char> = n.value().chars().collect();
        let (a, b) = (n.edit.caret.min(n.edit.anchor).min(chars.len()), n.edit.caret.max(n.edit.anchor).min(chars.len()));
        chars[a..b].iter().collect()
    }

    /// Default editing for a key in a text field; true when handled.
    fn edit_key(&mut self, id: u32, k: &KeyIn) -> bool {
        let Some(n) = self.tree.nodes.get(&id) else { return false };
        let multi = n.kind == Kind::TextArea;
        let len = n.value().chars().count();
        let (caret, anchor) = (n.edit.caret.min(len), n.edit.anchor.min(len));
        let has_sel = caret != anchor;
        let chars: Vec<char> = n.value().chars().collect();
        let word_left = |mut i: usize| {
            while i > 0 && !chars[i - 1].is_alphanumeric() {
                i -= 1;
            }
            while i > 0 && chars[i - 1].is_alphanumeric() {
                i -= 1;
            }
            i
        };
        let word_right = |mut i: usize| {
            while i < chars.len() && !chars[i].is_alphanumeric() {
                i += 1;
            }
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            i
        };
        let mv = |h: &mut Host, to: usize| {
            let n = h.tree.nodes.get_mut(&id).unwrap();
            n.edit.caret = to;
            if !k.shift {
                n.edit.anchor = to;
            }
            h.caret_on = true;
            h.mark_style();
        };
        if k.cmd() {
            match k.key.to_ascii_lowercase().as_str() {
                "a" => {
                    let n = self.tree.nodes.get_mut(&id).unwrap();
                    n.edit.anchor = 0;
                    n.edit.caret = len;
                    self.mark_style();
                }
                "c" | "x" => {
                    if has_sel {
                        let s = self.selection_text(id);
                        clipboard_set(self, &s);
                        if k.key.eq_ignore_ascii_case("x") {
                            self.insert(id, "");
                        }
                    }
                }
                "v" => {
                    let s = clipboard_get(self);
                    if !s.is_empty() {
                        self.insert(id, &s);
                    }
                }
                "arrowleft" => mv(self, word_left(caret)),
                "arrowright" => mv(self, word_right(caret)),
                "backspace" => {
                    if !has_sel {
                        let n = self.tree.nodes.get_mut(&id).unwrap();
                        n.edit.anchor = word_left(caret);
                    }
                    self.insert(id, "");
                }
                "home" => mv(self, 0),
                "end" => mv(self, len),
                _ => return false,
            }
            return true;
        }
        match k.key.as_str() {
            "Backspace" => {
                if !has_sel && caret > 0 {
                    self.tree.nodes.get_mut(&id).unwrap().edit.anchor = caret - 1;
                }
                self.insert(id, "");
            }
            "Delete" => {
                if !has_sel && caret < len {
                    self.tree.nodes.get_mut(&id).unwrap().edit.anchor = caret + 1;
                }
                self.insert(id, "");
            }
            "ArrowLeft" => mv(self, if has_sel && !k.shift { caret.min(anchor) } else { caret.saturating_sub(1) }),
            "ArrowRight" => mv(self, if has_sel && !k.shift { caret.max(anchor) } else { (caret + 1).min(len) }),
            "ArrowUp" | "ArrowDown" | "Home" | "End" => {
                if !multi {
                    let to = if k.key == "ArrowUp" || k.key == "Home" { 0 } else { len };
                    mv(self, to);
                } else {
                    let Some((l, _)) = self.field_layout(id) else { return true };
                    let line = l.line_of(caret);
                    let x = l.caret_x(caret);
                    let to = match k.key.as_str() {
                        "Home" => l.lines[line].start,
                        "End" => l.lines[line].end,
                        "ArrowUp" => {
                            if line == 0 {
                                0
                            } else {
                                l.index_in_line(line - 1, x)
                            }
                        }
                        _ => {
                            if line + 1 >= l.lines.len() {
                                len
                            } else {
                                l.index_in_line(line + 1, x)
                            }
                        }
                    };
                    mv(self, to);
                }
            }
            "Enter" => {
                if multi {
                    self.insert(id, "\n");
                } else {
                    return false;
                }
            }
            "Tab" | "Escape" => return false,
            _ => {
                let mut cs = k.key.chars();
                if let (Some(c), None) = (cs.next(), cs.next()) {
                    if !c.is_control() && !k.alt {
                        self.insert(id, &c.to_string());
                        return true;
                    }
                }
                return false;
            }
        }
        true
    }

    /// Keep the caret of a single-line field in view.
    fn scroll_fields(&mut self) {
        let f = self.ps.focus;
        let Some((l, cr)) = self.field_layout(f) else { return };
        let n = self.tree.nodes.get_mut(&f).unwrap();
        if n.kind == Kind::Input {
            let x = l.caret_x(n.edit.caret);
            if x - n.edit.scroll_x > cr.w - 2.0 {
                n.edit.scroll_x = x - cr.w + 2.0;
            }
            if x < n.edit.scroll_x {
                n.edit.scroll_x = x;
            }
            n.edit.scroll_x = n.edit.scroll_x.clamp(0.0, (l.width - cr.w + 2.0).max(0.0));
        } else if n.kind == Kind::TextArea {
            let k = l.line_of(n.edit.caret) as f32;
            let y = k * l.line_h;
            let pr_h = cr.h;
            if y < n.scroll.1 {
                n.scroll.1 = y;
                n.scroll_target.1 = y;
            } else if y + l.line_h > n.scroll.1 + pr_h {
                n.scroll.1 = y + l.line_h - pr_h;
                n.scroll_target.1 = n.scroll.1;
            }
            n.content_h = n.content_h.max(l.height + n.padding[0] + n.padding[2]);
        }
    }

    /// Focusable nodes of a window in document order.
    fn focusables(&self, win: u32) -> Vec<u32> {
        let root = self.root_of(win);
        self.tree.preorder(root).into_iter().filter(|i| self.tree.nodes.get(i).is_some_and(|n| n.visible && n.focusable() && n.rect.w > 0.0)).collect()
    }

    /// Key press phase 1: the event for the program.
    pub fn key_event(&mut self, win: u32, k: &KeyIn) {
        let target = if self.ps.focus != 0 { self.ps.focus } else { self.root_of(win) };
        self.prevent = false;
        self.push(vec!["key".into(), target.to_string(), k.key.clone(), k.mods()]);
    }

    /// Key press phase 2: the default action unless the program prevented it.
    pub fn key_default(&mut self, win: u32, k: &KeyIn) {
        if std::mem::take(&mut self.prevent) {
            return;
        }
        let f = self.ps.focus;
        if k.key == "Tab" {
            let list = self.focusables(win);
            if !list.is_empty() {
                let pos = list.iter().position(|x| *x == f);
                let next = match pos {
                    None => {
                        if k.shift {
                            list.len() - 1
                        } else {
                            0
                        }
                    }
                    Some(p) => {
                        if k.shift {
                            (p + list.len() - 1) % list.len()
                        } else {
                            (p + 1) % list.len()
                        }
                    }
                };
                let id = list[next];
                self.set_focus(id, true);
                if let Some(n) = self.tree.nodes.get_mut(&id) {
                    if n.kind.editable() {
                        let len = n.value().chars().count();
                        n.edit.anchor = 0;
                        n.edit.caret = len;
                    }
                }
            }
            return;
        }
        if f != 0 {
            let kind = self.tree.nodes.get(&f).map(|n| n.kind);
            match kind {
                Some(Kind::Input) | Some(Kind::TextArea) => {
                    self.edit_key(f, k);
                }
                Some(Kind::Button) | Some(Kind::Link) => {
                    if (k.key == "Enter" || k.key == " ") && !k.cmd() && self.chain_listens(f, EV_CLICK) {
                        let r = self.rect(f);
                        self.pointer_event("click", f, r.x + r.w / 2.0, r.y + r.h / 2.0, 0);
                    }
                }
                _ => {
                    // role=checkbox etc. handle their own keys; Enter activates other clickables
                    if k.key == "Enter" && self.listens(f, EV_CLICK) {
                        let r = self.rect(f);
                        self.pointer_event("click", f, r.x + r.w / 2.0, r.y + r.h / 2.0, 0);
                    }
                }
            }
            if k.key == "Escape" {
                self.set_focus(0, false);
            }
        }
        // scrolling keys for the hovered scroll container
        if f == 0 || !self.tree.nodes.get(&f).is_some_and(|n| n.kind.editable()) {
            let page = self.wins.iter().find(|w| w.id == win).map(|w| w.h * 0.8).unwrap_or(400.0);
            let dy = match k.key.as_str() {
                "PageDown" => -page,
                "PageUp" => page,
                "ArrowDown" if f == 0 => -40.0,
                "ArrowUp" if f == 0 => 40.0,
                _ => 0.0,
            };
            if dy != 0.0 {
                self.wheel(win, 0.0, dy);
            }
        }
    }

    /// Typed text (IME commit / characters without a key event of their own).
    pub fn text_input(&mut self, s: &str) {
        let f = self.ps.focus;
        if self.tree.nodes.get(&f).is_some_and(|n| n.kind.editable()) {
            self.insert(f, s);
        }
    }

    // ------------------------------------------------------------ frame

    /// Fire due timers (as events).
    fn timers(&mut self) {
        let now = self.now();
        let mut fired = Vec::new();
        for t in &mut self.tree.timers {
            if t.1 <= now + 1e-9 {
                fired.push((t.0, t.1));
                if t.2 > 0.0 {
                    t.1 += t.2.max(0.001);
                    if t.1 < now {
                        t.1 = now + t.2;
                    }
                }
            }
        }
        self.tree.timers.retain(|t| t.1 > now + 1e-9 || t.2 > 0.0);
        fired.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        for (id, _) in fired {
            self.push(vec!["timer".into(), "0".into(), id.to_string()]);
        }
    }

    /// Next time something must happen without input (timers, animation, caret blink).
    pub fn next_deadline(&self) -> Option<f64> {
        let mut d: Option<f64> = None;
        let mut upd = |t: f64| d = Some(d.map_or(t, |x: f64| x.min(t)));
        for t in &self.tree.timers {
            upd(t.1);
        }
        let now = self.now();
        if self.tick_until > now {
            upd(now + 0.016);
        }
        if self.tree.nodes.values().any(|n| n.anim.is_some() || n.scroll != n.scroll_target) {
            upd(now + 0.016);
        }
        if self.tree.nodes.get(&self.ps.focus).is_some_and(|n| n.kind.editable()) {
            upd(self.caret_t + 0.53);
        }
        d
    }

    /// Styles, layout, resize/scroll reports and painting of every window that needs it.
    pub fn update(&mut self) {
        let now = self.now();
        self.timers();
        let moving = self.step_scroll();
        let animating = self.tree.animate(now);
        if animating || moving {
            self.mark_style();
        }
        if self.tree.nodes.get(&self.ps.focus).is_some_and(|n| n.kind.editable()) && now - self.caret_t >= 0.53 {
            self.caret_on = !self.caret_on;
            self.caret_t = now;
            if let Some(w) = self.wins.iter_mut().find(|w| w.id == 1) {
                w.needs_paint = true;
            }
            for w in &mut self.wins {
                w.needs_paint = true;
            }
        }
        if self.tree.dirty {
            self.tree.dirty = false;
            self.mark_style();
            // focus requests and lost focus
            if let Some(dom_id) = self.tree.focus_request.take() {
                if let Some(id) = self.tree.nodes.values().find(|n| n.prop("id") == dom_id).map(|n| n.id) {
                    self.set_focus(id, true);
                    if let Some(n) = self.tree.nodes.get_mut(&id) {
                        let len = n.value().chars().count();
                        n.edit.caret = len;
                        n.edit.anchor = len;
                    }
                }
            }
            if self.ps.focus != 0 && !self.tree.nodes.contains_key(&self.ps.focus) {
                self.ps.focus = 0;
            }
            self.ps.hover.retain(|h| self.tree.nodes.contains_key(h));
            self.ps.active.retain(|h| self.tree.nodes.contains_key(h));
        }
        let ids: Vec<u32> = self.tree.windows.iter().filter(|w| !w.closed).map(|w| w.id).collect();
        for wid in ids {
            let root = self.root_of(wid);
            if root == 0 {
                continue;
            }
            let (w, h, needs) = {
                let wr = self.win_rt(wid);
                (wr.w, wr.h, wr.needs_layout)
            };
            if !needs {
                continue;
            }
            for _ in 0..3 {
                self.tree.compute_styles(root, &self.ps, now);
                let out = layout::layout(&mut self.tree, root, w, h, now, &paint::image_size);
                self.scroll_fields();
                let wr = self.win_rt(wid);
                wr.text_boxes = out.text_boxes;
                wr.needs_layout = false;
                wr.needs_paint = true;
                // the root's background fills the window
                let bg = self.tree.nodes.get(&root).map(|n| n.style.background).unwrap_or(Rgba::rgb(255, 255, 255));
                self.win_rt(wid).bg = if bg.visible() { bg } else { Rgba::rgb(255, 255, 255) };
                break;
            }
            self.report_sizes(root);
            self.build_display(wid);
            self.update_hover_silent();
        }
    }

    fn update_hover_silent(&mut self) {
        if self.pointer.1 >= 0.0 && !self.pointer_down {
            self.update_hover();
        }
    }

    fn report_sizes(&mut self, root: u32) {
        let ids = self.tree.preorder(root);
        let mut evs = Vec::new();
        for id in ids {
            let n = self.tree.nodes.get_mut(&id).unwrap();
            if n.on & EV_RESIZE != 0 || n.kind == Kind::Canvas {
                let cr = n.content_rect();
                let sz = if n.kind == Kind::Canvas { (cr.w, cr.h) } else { (n.rect.w, n.rect.h) };
                if (sz.0 - n.reported.0).abs() > 0.5 || (sz.1 - n.reported.1).abs() > 0.5 {
                    n.reported = sz;
                    if n.on & EV_RESIZE != 0 && n.visible {
                        evs.push(vec!["resize".into(), id.to_string(), f(sz.0), f(sz.1)]);
                    }
                }
            } else if n.reported.0 < 0.0 {
                n.reported = (n.rect.w, n.rect.h);
            }
            if n.on & EV_SCROLL != 0 {
                let pr = n.padding_rect();
                let key = (n.scroll.1.round(), pr.h.round(), n.content_h.round());
                if key != n.reported_scroll {
                    n.reported_scroll = key;
                    evs.push(vec!["scroll".into(), id.to_string(), f(n.scroll.1), f(n.scroll.0), f(pr.h), f(pr.w), f(n.content_h)]);
                }
            }
        }
        for e in evs {
            self.push(e);
        }
    }

    fn build_display(&mut self, wid: u32) {
        let root = self.root_of(wid);
        let i = self.wins.iter().position(|w| w.id == wid).unwrap();
        let (w, h, bg) = (self.wins[i].w, self.wins[i].h, self.wins[i].bg);
        let tb = std::mem::take(&mut self.wins[i].text_boxes);
        let mut p = paint::Paint::new(&self.tree, &tb, self.ps.focus, self.caret_on, w, h);
        p.window(root, bg);
        let (items, hits) = (p.items, p.hits);
        let wr = &mut self.wins[i];
        wr.text_boxes = tb;
        wr.items = items;
        wr.hits = hits;
        wr.needs_paint = true;
    }

    /// Pixels of a window (software), physical size = logical * scale.
    pub fn render_soft(&self, wid: u32, scale: f32) -> (Vec<u32>, usize, usize) {
        let w = self.wins.iter().find(|w| w.id == wid).unwrap();
        let (pw, ph) = ((w.w * scale).round().max(1.0) as usize, (w.h * scale).round().max(1.0) as usize);
        (paint::rasterize(&w.items, pw, ph, scale), pw, ph)
    }

    /// The node a script names: `#id`, a text/label/placeholder (exact, then contained).
    pub fn find(&self, win: u32, name: &str) -> u32 {
        let root = self.root_of(win);
        let order = self.tree.preorder(root);
        let vis = |id: &u32| self.tree.nodes.get(id).is_some_and(|n| n.visible && n.rect.w > 0.0 && n.rect.h > 0.0);
        if let Some(dom_id) = name.strip_prefix('#') {
            return order.iter().copied().find(|i| vis(i) && self.tree.nodes[i].prop("id") == dom_id).unwrap_or(0);
        }
        let attrs = ["text", "aria-label", "placeholder", "title", "value"];
        for a in attrs {
            if let Some(i) = order.iter().copied().filter(|i| vis(i) && self.tree.nodes[i].prop(a) == name).last() {
                return i;
            }
        }
        order.iter().copied().filter(|i| vis(i) && self.tree.nodes[i].text().contains(name)).last().unwrap_or(0)
    }

    /// A text dump of a window's tree (tests).
    pub fn dump(&self, win: u32) -> String {
        let mut out = String::new();
        let root = self.root_of(win);
        self.dump_node(root, 0, &mut out);
        out
    }

    fn dump_node(&self, id: u32, depth: usize, out: &mut String) {
        let Some(n) = self.tree.nodes.get(&id) else { return };
        if !n.visible {
            return;
        }
        let r = n.rect;
        let label = if n.kind.editable() { format!(" value={:?}", n.value()) } else if !n.text().is_empty() { format!(" {:?}", n.text()) } else { String::new() };
        out.push_str(&format!("{}{} {},{} {}x{}{}\n", "  ".repeat(depth), n.tag, r.x.round(), r.y.round(), r.w.round(), r.h.round(), label));
        for c in &n.children {
            self.dump_node(*c, depth + 1, out);
        }
    }
}

// ---------------------------------------------------------------- clipboard

fn clipboard_set(h: &mut Host, s: &str) {
    h.clipboard = s.to_string();
    if !h.headless {
        let s = s.to_string();
        let _ = std::thread::spawn(move || {
            if let Ok(mut c) = arboard::Clipboard::new() {
                let _ = c.set_text(s);
                // X11: keep serving the selection for a while
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        });
    }
}

fn clipboard_get(h: &mut Host) -> String {
    if !h.headless {
        if let Ok(mut c) = arboard::Clipboard::new() {
            if let Ok(t) = c.get_text() {
                return t;
            }
        }
    }
    h.clipboard.clone()
}

// ---------------------------------------------------------------- driver

/// Call the program's deliver closure (it polls events, re-renders and commits).
fn deliver(closure: i64) {
    // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument.
    let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(closure as *const usize)) };
    f(closure);
}

/// Deliver until no events are left (at most `max` rounds), updating layout in between.
fn settle(closure: i64, max: usize) {
    for _ in 0..max {
        deliver(closure);
        with(|h| h.update());
        if with(|h| h.events.is_empty()) {
            break;
        }
    }
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn run(title: String, w: i64, h: i64, closure: i64) {
    if has_host() {
        rt_error(0, "run_app() cannot be called while an app is running");
    }
    let script = env_nonempty("FIREFLY_UI_SCRIPT");
    let snapshot = env_nonempty("FIREFLY_UI_SNAPSHOT");
    let headless = script.is_some() || snapshot.is_some() || env_nonempty("FIREFLY_UI_HEADLESS").is_some_and(|v| v != "0");
    let mut host = Host::new(headless);
    host.title = title.clone();
    {
        let win = host.tree.win(1);
        win.title = title.clone();
        win.w = w.clamp(1, 16384) as f32;
        win.h = h.clamp(1, 16384) as f32;
    }
    host.win_rt(1);
    if let Some(a) = env_nonempty("FIREFLY_UI_DIALOG") {
        host.dialog_answers = a.split(';').map(|s| s.to_string()).collect();
    }
    HOST.with(|c| *c.borrow_mut() = Some(host));
    let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for ops in pending {
        commit(&ops);
    }
    if headless {
        run_headless(closure, script.unwrap_or_default(), snapshot);
    } else {
        window::run(closure);
    }
    HOST.with(|c| *c.borrow_mut() = None);
}

fn run_headless(closure: i64, script: String, snapshot: Option<String>) {
    let frame = |closure: i64| {
        settle(closure, 20);
    };
    with(|h| h.events.push_back("flush".into()));
    frame(closure);
    let frames: usize = env_nonempty("FIREFLY_UI_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(1);
    for step in script.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        run_step(closure, step);
        if with(|h| h.tree.quit || h.tree.windows.iter().all(|w| w.closed)) {
            break;
        }
    }
    for _ in 1..frames {
        advance(closure, 1.0 / 60.0);
    }
    if let Some(path) = snapshot {
        let win: u32 = env_nonempty("FIREFLY_UI_WINDOW").and_then(|v| v.parse().ok()).unwrap_or(1);
        let scale: f32 = env_nonempty("FIREFLY_UI_SCALE").and_then(|v| v.parse().ok()).unwrap_or(1.0);
        with(|h| h.update());
        let gpu = env_nonempty("FIREFLY_UI_GPU").is_some_and(|v| v != "0");
        let (px, pw, ph) = if gpu {
            let r = with(|h| {
                let w = h.wins.iter().find(|w| w.id == win).unwrap();
                gpu::render_offscreen(&w.items, w.w, w.h, scale)
            });
            match r {
                Ok(v) => v,
                Err(e) => rt_error(0, &format!("FIREFLY_UI_GPU: {e}")),
            }
        } else {
            with(|h| h.render_soft(win, scale))
        };
        save_png(&path, &px, pw, ph);
    }
}

pub fn save_png(path: &str, px: &[u32], w: usize, h: usize) {
    let mut raw = Vec::with_capacity(w * h * 3);
    for p in px {
        raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    match image::RgbImage::from_raw(w as u32, h as u32, raw) {
        Some(img) => {
            if let Err(e) = img.save_with_format(path, image::ImageFormat::Png) {
                rt_error(0, &format!("cannot write {path}: {e}"));
            }
        }
        None => rt_error(0, "snapshot: bad image size"),
    }
}

/// Advance the virtual clock by `dt` seconds (firing timers, animations).
fn advance(closure: i64, dt: f64) {
    with(|h| {
        h.vclock += dt;
    });
    with(|h| h.update());
    if with(|h| !h.events.is_empty()) {
        settle(closure, 20);
    }
}

fn wait_ms(closure: i64, ms: f64) {
    let steps = (ms / 16.0).ceil().max(1.0) as usize;
    for _ in 0..steps {
        advance(closure, ms / 1000.0 / steps as f64);
    }
    // finish animations
    for _ in 0..40 {
        if with(|h| h.next_deadline().is_some_and(|d| d <= h.vclock + 0.02) && h.tree.nodes.values().any(|n| n.anim.is_some() || n.scroll != n.scroll_target)) {
            advance(closure, 0.016);
        } else {
            break;
        }
    }
}

fn centre(closure: i64, win: u32, name: &str) -> (f32, f32) {
    let _ = closure;
    let id = with(|h| h.find(win, name));
    if id == 0 {
        let dump = with(|h| h.dump(win));
        rt_error(0, &format!("ui script: no element matches '{name}'\n{dump}"));
    }
    let r = with(|h| h.tree.nodes[&id].rect);
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn click_at(closure: i64, win: u32, x: f32, y: f32, button: i32) {
    with(|h| h.pointer_move(win, x, y));
    settle(closure, 20);
    with(|h| h.button(win, button, true));
    settle(closure, 20);
    with(|h| {
        h.vclock += 0.05;
        h.button(win, button, false)
    });
    settle(closure, 20);
    wait_ms(closure, 0.0);
}

fn key(closure: i64, win: u32, k: &KeyIn) {
    with(|h| h.key_event(win, k));
    deliver(closure);
    with(|h| h.key_default(win, k));
    settle(closure, 20);
}

fn run_step(closure: i64, step: &str) {
    let win = with(|h| h.pointer.0).max(1);
    let (cmd, arg) = step.split_once(':').unwrap_or((step, ""));
    match cmd.trim() {
        "click" | "rclick" | "dblclick" => {
            let (x, y) = centre(closure, win, arg);
            let b = if cmd == "rclick" { 2 } else { 0 };
            click_at(closure, win, x, y, b);
            if cmd == "dblclick" {
                click_at(closure, win, x, y, 0);
            }
        }
        "clickat" => {
            let v: Vec<f32> = arg.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            if v.len() == 2 {
                click_at(closure, win, v[0], v[1], 0);
            }
        }
        "move" => {
            let (x, y) = centre(closure, win, arg);
            with(|h| h.pointer_move(win, x, y));
            settle(closure, 20);
        }
        "drag" => {
            // drag:<name>=dx,dy
            let (name, d) = arg.split_once('=').unwrap_or((arg, "0,0"));
            let v: Vec<f32> = d.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            let (dx, dy) = (v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0));
            let (x, y) = centre(closure, win, name);
            with(|h| h.pointer_move(win, x, y));
            with(|h| h.button(win, 0, true));
            settle(closure, 20);
            for i in 1..=5 {
                let t = i as f32 / 5.0;
                with(|h| h.pointer_move(win, x + dx * t, y + dy * t));
                settle(closure, 20);
            }
            with(|h| h.button(win, 0, false));
            settle(closure, 20);
        }
        "type" => {
            // type:<field>=<text>  (or type:=<text> for the focused field)
            let (name, text) = arg.split_once('=').unwrap_or(("", arg));
            if !name.is_empty() {
                let (x, y) = centre(closure, win, name);
                click_at(closure, win, x, y, 0);
                key(closure, win, &KeyIn::parse("ctrl+End"));
            }
            for c in text.chars() {
                key(closure, win, &KeyIn { key: c.to_string(), ctrl: false, shift: c.is_uppercase(), alt: false, meta: false });
            }
        }
        "key" => {
            for k in arg.split(',').filter(|s| !s.is_empty()) {
                key(closure, win, &KeyIn::parse(k.trim()));
            }
        }
        "scroll" => {
            // scroll:<name>=dy (positive scrolls down)
            let (name, d) = arg.split_once('=').unwrap_or((arg, "100"));
            let (x, y) = centre(closure, win, name);
            let dy: f32 = d.trim().parse().unwrap_or(100.0);
            with(|h| {
                h.pointer_move(win, x, y);
                h.wheel(win, 0.0, -dy)
            });
            settle(closure, 20);
            wait_ms(closure, 50.0);
        }
        "wait" | "frames" => {
            let ms: f64 = arg.trim().parse().unwrap_or(16.0);
            wait_ms(closure, if cmd == "frames" { ms * 16.0 } else { ms });
        }
        "resize" => {
            let v: Vec<f32> = arg.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            if v.len() == 2 {
                with(|h| {
                    let w = h.win_rt(win);
                    w.w = v[0];
                    w.h = v[1];
                    w.needs_layout = true;
                });
                settle(closure, 20);
            }
        }
        "window" => {
            let id: u32 = arg.trim().parse().unwrap_or(1);
            with(|h| h.pointer.0 = id);
        }
        "close" => {
            let id: u32 = arg.trim().parse().unwrap_or(win);
            with(|h| h.push(vec!["close".into(), id.to_string()]));
            settle(closure, 20);
        }
        "dump" => {
            let d = with(|h| h.dump(win));
            crate::sys::flush();
            print!("{d}");
        }
        "print" => {
            let id = with(|h| h.find(win, arg));
            let s = with(|h| h.tree.nodes.get(&id).map(|n| if n.kind.editable() { n.value().to_string() } else { n.text().to_string() }).unwrap_or_default());
            crate::sys::flush();
            println!("{s}");
        }
        "dialog" => with(|h| h.dialog_answers.push_back(arg.to_string())),
        other => rt_error(0, &format!("ui script: unknown step '{other}'")),
    }
}

// ---------------------------------------------------------------- host calls

fn commit(ops: &str) {
    if !has_host() {
        PENDING.with(|p| p.borrow_mut().push(ops.to_string()));
        return;
    }
    let fx = with(|h| {
        let now = h.now();
        h.tree.apply(ops, now)
    });
    window::effects(fx);
}

/// May the program read (or write) `path`? What a person chooses in a dialog is always allowed.
fn allowed(path: &str, write: bool) -> bool {
    if write { crate::allow::write(path).is_ok() } else { crate::allow::read(path).is_ok() }
}

fn dialog(h: &mut Host, save: bool, suggested: &str, filter: &str) -> Option<String> {
    if h.headless {
        // (a test gives the answers, not a person)
        return h.dialog_answers.pop_front().filter(|a| !a.is_empty() && allowed(a, save));
    }
    let _ = filter;
    let tries: Vec<Vec<String>> = if save {
        vec![
            vec!["zenity".into(), "--file-selection".into(), "--save".into(), "--confirm-overwrite".into(), format!("--filename={suggested}")],
            vec!["kdialog".into(), "--getsavefilename".into(), suggested.to_string()],
        ]
    } else {
        vec![vec!["zenity".into(), "--file-selection".into()], vec!["kdialog".into(), "--getopenfilename".into(), ".".into()]]
    };
    #[cfg(target_os = "macos")]
    let tries: Vec<Vec<String>> = {
        let _ = tries;
        let script = if save {
            format!("POSIX path of (choose file name default name \"{}\")", suggested.replace('"', ""))
        } else {
            "POSIX path of (choose file)".to_string()
        };
        vec![vec!["osascript".into(), "-e".into(), script]]
    };
    for t in tries {
        let out = crate::thread::blocking(|| std::process::Command::new(&t[0]).args(&t[1..]).output());
        match out {
            Ok(o) => {
                let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                return if o.status.success() && !p.is_empty() { Some(p) } else { None };
            }
            Err(_) => continue,
        }
    }
    // no dialog program: a path from the environment, else the suggested name in the working directory
    if save {
        Some(suggested.to_string()).filter(|s| allowed(s, true))
    } else {
        None
    }
}

fn config_dir() -> std::path::PathBuf {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        return std::path::PathBuf::from(x).join("firefly-apps");
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        return std::path::PathBuf::from(a).join("firefly-apps");
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| ".".into());
    #[cfg(target_os = "macos")]
    return home.join("Library/Application Support/firefly-apps");
    #[cfg(not(target_os = "macos"))]
    home.join(".config/firefly-apps")
}

fn store_path(title: &str) -> std::path::PathBuf {
    let name: String = title.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    config_dir().join(format!("{}.store", if name.is_empty() { "app".into() } else { name }))
}

fn store_load(title: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let at = store_path(title);
    let at = crate::allow::read(&at).unwrap_or_else(|e| crate::sys::rt_error(0, &format!("cannot read the settings of the app: {e}")));
    if let Ok(s) = std::fs::read_to_string(at) {
        for line in s.lines() {
            if let Some((k, v)) = line.split_once('=') {
                m.insert(k.to_string(), v.replace("\\n", "\n").replace("\\\\", "\\"));
            }
        }
    }
    m
}

pub fn store_get(title: &str, key: &str) -> String {
    store_load(title).get(key).cloned().unwrap_or_default()
}

pub fn store_set(title: &str, key: &str, value: &str) {
    if let Err(e) = crate::allow::write(store_path(title)) {
        crate::sys::rt_error(0, &format!("cannot keep the settings of the app: {e}"));
    }
    let mut m = store_load(title);
    m.insert(key.to_string(), value.to_string());
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    let mut out = String::new();
    for k in keys {
        out.push_str(&format!("{}={}\n", k.replace(['=', '\n'], "_"), m[k].replace('\\', "\\\\").replace('\n', "\\n")));
    }
    let p = store_path(title);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, out);
}

fn call(cmd: &str, arg: &str) -> String {
    if !has_host() {
        return match cmd {
            "location" => "/".into(),
            "store_get" => std::env::var("FIREFLY_UI_HEADLESS").ok().map(|_| String::new()).unwrap_or_else(|| store_get("app", arg)),
            _ => String::new(),
        };
    }
    match cmd {
        "location" => with(|h| h.location.clone()),
        "tick" => {
            let ms: f64 = arg.parse().unwrap_or(16.0);
            with(|h| h.tick_until = h.now() + ms / 1000.0 + 0.05);
            String::new()
        }
        "prevent" => {
            with(|h| h.prevent = true);
            String::new()
        }
        "clip_set" => {
            with(|h| clipboard_set(h, arg));
            String::new()
        }
        "clip_get" => with(clipboard_get),
        "open_file" | "save_file" => {
            let parts: Vec<&str> = arg.splitn(3, US).collect();
            let id: i64 = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            let save = cmd == "save_file";
            let (name_or_filter, content) = (parts.get(1).copied().unwrap_or(""), parts.get(2).copied().unwrap_or(""));
            let chosen = with(|h| dialog(h, save, name_or_filter, name_or_filter));
            if let Some(path) = chosen {
                if save {
                    if std::fs::write(&path, content).is_err() {
                        return String::new();
                    }
                    with(|h| h.push(vec!["file".into(), id.to_string(), path]));
                } else {
                    let data = std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                    with(|h| {
                        h.files.insert(id, data);
                        h.push(vec!["file".into(), id.to_string(), format!("{path}{US}1")]);
                    });
                }
            }
            String::new()
        }
        "file_content" => {
            let id: i64 = arg.parse().unwrap_or(0);
            with(|h| h.files.remove(&id).unwrap_or_default())
        }
        "store_get" => {
            let (headless, title) = with(|h| (h.headless, h.title.clone()));
            if headless {
                return String::new();
            }
            store_get(&title, arg)
        }
        "store_set" => {
            let (headless, title) = with(|h| (h.headless, h.title.clone()));
            if !headless {
                let (k, v) = arg.split_once(US).unwrap_or((arg, ""));
                store_set(&title, k, v);
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn s(x: i64) -> String {
    rt_text(x).to_string()
}

crate::rt_functions! { table_ui2;
    fn firefly_app_run(title: i64, w: i64, h: i64, closure: i64) {
        run(s(title), w, h, closure);
    }
    fn firefly_app_commit(ops: i64) {
        commit(&s(ops));
    }
    fn firefly_app_poll() -> i64 {
        let e = if has_host() { with(|h| h.events.pop_front()).unwrap_or_default() } else { String::new() };
        mk_string(&e)
    }
    fn firefly_app_call(cmd: i64, arg: i64) -> i64 {
        let r = call(&s(cmd), &s(arg));
        mk_string(&r)
    }
}

fn platform_wake() {
    crate::gui::platform::wake_event_loop();
}
