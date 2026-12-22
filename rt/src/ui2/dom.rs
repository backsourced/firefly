//! The retained element tree of the desktop host: nodes created and patched by the ops the
//! Firefly reconciler sends (std/app.ffx), style classes, windows and computed styles.

use super::css::{self, CStyle, Decl, Rgba, WhiteSpace};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Box,
    Text,
    Button,
    Link,
    Input,
    TextArea,
    Img,
    Canvas,
}

impl Kind {
    fn parse(s: &str) -> Kind {
        match s {
            "text" => Kind::Text,
            "button" => Kind::Button,
            "link" => Kind::Link,
            "input" => Kind::Input,
            "textarea" => Kind::TextArea,
            "img" => Kind::Img,
            "canvas" => Kind::Canvas,
            _ => Kind::Box,
        }
    }
    pub fn editable(self) -> bool {
        matches!(self, Kind::Input | Kind::TextArea)
    }
}

// event kinds a node listens to (the `on` prop)
pub const EV_CLICK: u32 = 1;
pub const EV_DBLCLICK: u32 = 2;
pub const EV_INPUT: u32 = 4;
pub const EV_CHANGE: u32 = 8;
pub const EV_KEY: u32 = 16;
pub const EV_FOCUS: u32 = 32;
pub const EV_BLUR: u32 = 64;
pub const EV_DOWN: u32 = 128;
pub const EV_MOVE: u32 = 256;
pub const EV_UP: u32 = 512;
pub const EV_ENTER: u32 = 1024;
pub const EV_LEAVE: u32 = 2048;
pub const EV_SCROLL: u32 = 4096;
pub const EV_RESIZE: u32 = 8192;
pub const EV_CTX: u32 = 16384;
pub const EV_SUBMIT: u32 = 32768;

fn ev_bits(list: &str) -> u32 {
    let mut b = 0;
    for e in list.split(',') {
        b |= match e.trim() {
            "click" => EV_CLICK,
            "dblclick" => EV_DBLCLICK,
            "input" => EV_INPUT,
            "change" => EV_CHANGE,
            "key" => EV_KEY,
            "focus" => EV_FOCUS,
            "blur" => EV_BLUR,
            "down" => EV_DOWN,
            "move" => EV_MOVE,
            "up" => EV_UP,
            "enter" => EV_ENTER,
            "leave" => EV_LEAVE,
            "scroll" => EV_SCROLL,
            "resize" => EV_RESIZE,
            "ctx" => EV_CTX,
            "submit" => EV_SUBMIT,
            _ => 0,
        };
    }
    b
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
    pub fn lerp(&self, o: &Rect, t: f32) -> Rect {
        Rect::new(self.x + (o.x - self.x) * t, self.y + (o.y - self.y) * t, self.w + (o.w - self.w) * t, self.h + (o.h - self.h) * t)
    }
}

/// Text editing state of an input/textarea (character indices).
#[derive(Clone, Debug, Default)]
pub struct Edit {
    pub caret: usize,
    pub anchor: usize,
    pub scroll_x: f32,
    pub blink: f64,
}

/// A running transition (paint properties and the laid-out rectangle).
#[derive(Clone, Debug)]
pub struct Anim {
    pub start: f64,
    pub dur: f64,
    pub from_bg: Rgba,
    pub from_color: Rgba,
    pub from_border: Rgba,
    pub from_opacity: f32,
    pub from_rect: Option<Rect>,
}

pub struct Node {
    pub id: u32,
    pub kind: Kind,
    pub tag: String,
    pub props: HashMap<String, String>,
    pub class: String,
    pub on: u32,
    pub children: Vec<u32>,
    pub parent: u32,
    pub style: CStyle,
    /// border box in window coordinates (after scrolling)
    pub rect: Rect,
    /// laid-out box relative to the parent's border box (before scrolling)
    pub local: Rect,
    pub content_w: f32,
    pub content_h: f32,
    pub border: [f32; 4],
    pub padding: [f32; 4],
    pub scroll: (f32, f32),
    pub scroll_target: (f32, f32),
    pub edit: Edit,
    pub reported: (f32, f32),
    pub reported_scroll: (f32, f32, f32),
    pub anim: Option<Anim>,
    /// displayed paint values (animated)
    pub shown_bg: Rgba,
    pub shown_color: Rgba,
    pub shown_border: Rgba,
    pub shown_opacity: f32,
    pub prev_rect: Option<Rect>,
    pub visible: bool,
}

impl Node {
    fn new(id: u32, kind: Kind, tag: &str) -> Node {
        Node {
            id,
            kind,
            tag: tag.to_string(),
            props: HashMap::new(),
            class: String::new(),
            on: 0,
            children: Vec::new(),
            parent: 0,
            style: CStyle::default(),
            rect: Rect::default(),
            local: Rect::default(),
            content_w: 0.0,
            content_h: 0.0,
            border: [0.0; 4],
            padding: [0.0; 4],
            scroll: (0.0, 0.0),
            scroll_target: (0.0, 0.0),
            edit: Edit::default(),
            reported: (-1.0, -1.0),
            reported_scroll: (-1.0, -1.0, -1.0),
            anim: None,
            shown_bg: Rgba::TRANSPARENT,
            shown_color: Rgba::TRANSPARENT,
            shown_border: Rgba::TRANSPARENT,
            shown_opacity: 1.0,
            prev_rect: None,
            visible: true,
        }
    }
    pub fn prop(&self, k: &str) -> &str {
        self.props.get(k).map(|s| s.as_str()).unwrap_or("")
    }
    pub fn text(&self) -> &str {
        self.prop("text")
    }
    pub fn value(&self) -> &str {
        self.prop("value")
    }
    pub fn disabled(&self) -> bool {
        self.props.contains_key("disabled")
    }
    pub fn focusable(&self) -> bool {
        if self.disabled() {
            return false;
        }
        matches!(self.kind, Kind::Button | Kind::Input | Kind::TextArea | Kind::Link) || self.props.get("tabindex").is_some_and(|t| t != "-1")
    }
    /// The content box (inside border and padding) in window coordinates.
    pub fn content_rect(&self) -> Rect {
        let r = self.rect;
        Rect::new(
            r.x + self.border[3] + self.padding[3],
            r.y + self.border[0] + self.padding[0],
            (r.w - self.border[1] - self.border[3] - self.padding[1] - self.padding[3]).max(0.0),
            (r.h - self.border[0] - self.border[2] - self.padding[0] - self.padding[2]).max(0.0),
        )
    }
    /// The padding box (inside the border).
    pub fn padding_rect(&self) -> Rect {
        let r = self.rect;
        Rect::new(r.x + self.border[3], r.y + self.border[0], (r.w - self.border[1] - self.border[3]).max(0.0), (r.h - self.border[0] - self.border[2]).max(0.0))
    }
    pub fn max_scroll(&self) -> (f32, f32) {
        let pr = self.padding_rect();
        ((self.content_w - pr.w).max(0.0), (self.content_h - pr.h).max(0.0))
    }
}

#[derive(Default, Clone)]
pub struct Rule {
    pub base: Vec<Decl>,
    pub hover: Vec<Decl>,
    pub active: Vec<Decl>,
    pub focus: Vec<Decl>,
    pub disabled: Vec<Decl>,
}

pub struct Win {
    pub id: u32,
    pub root: u32,
    pub title: String,
    pub w: f32,
    pub h: f32,
    pub closed: bool,
}

/// Interaction state that affects styles.
#[derive(Default)]
pub struct Pseudo {
    pub hover: Vec<u32>,
    pub active: Vec<u32>,
    pub focus: u32,
    pub focus_visible: bool,
}

#[derive(Default)]
pub struct Tree {
    pub nodes: HashMap<u32, Node>,
    pub rules: HashMap<String, Rule>,
    pub windows: Vec<Win>,
    pub timers: Vec<(u32, f64, f64)>, // id, due (s), interval (s, 0 = once)
    pub history: Vec<String>,
    pub quit: bool,
    pub focus_request: Option<String>,
    pub dirty: bool,
}

pub enum OpEffect {
    None,
    OpenWindow(u32),
    CloseWindow(u32),
    Title(u32),
}

impl Tree {
    pub fn win(&mut self, id: u32) -> &mut Win {
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            return &mut self.windows[i];
        }
        self.windows.push(Win { id, root: 0, title: String::new(), w: 800.0, h: 600.0, closed: false });
        self.windows.last_mut().unwrap()
    }

    fn remove_subtree(&mut self, id: u32) {
        if let Some(n) = self.nodes.remove(&id) {
            for c in n.children {
                self.remove_subtree(c);
            }
        }
    }

    /// Apply one batch of ops (std/app.ffx `__commit`); returns window effects.
    pub fn apply(&mut self, ops: &str, now: f64) -> Vec<OpEffect> {
        let mut fx = Vec::new();
        self.dirty = true;
        for op in ops.split('\u{1e}') {
            let f: Vec<&str> = op.split('\u{1f}').collect();
            let id = |i: usize| f.get(i).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let arg = |i: usize| f.get(i).copied().unwrap_or("");
            match f[0] {
                "c" => {
                    let n = Node::new(id(1), Kind::parse(arg(2)), arg(3));
                    self.nodes.insert(n.id, n);
                }
                "p" => {
                    let (k, v) = (arg(2), arg(3));
                    if let Some(n) = self.nodes.get_mut(&id(1)) {
                        match k {
                            "class" => n.class = v.to_string(),
                            "on" => n.on = ev_bits(v),
                            _ => {
                                if k == "value" {
                                    let len = v.chars().count();
                                    n.edit.caret = n.edit.caret.min(len);
                                    n.edit.anchor = n.edit.anchor.min(len);
                                }
                                n.props.insert(k.to_string(), v.to_string());
                            }
                        }
                    }
                }
                "r" => {
                    if let Some(n) = self.nodes.get_mut(&id(1)) {
                        n.props.remove(arg(2));
                    }
                }
                "k" => {
                    let pid = id(1);
                    let kids: Vec<u32> = arg(2).split(',').filter_map(|s| s.parse().ok()).collect();
                    for k in &kids {
                        if let Some(c) = self.nodes.get_mut(k) {
                            c.parent = pid;
                        }
                    }
                    if let Some(n) = self.nodes.get_mut(&pid) {
                        n.children = kids;
                    }
                }
                "d" => {
                    let i = id(1);
                    let parent = self.nodes.get(&i).map(|n| n.parent).unwrap_or(0);
                    if let Some(p) = self.nodes.get_mut(&parent) {
                        p.children.retain(|c| *c != i);
                    }
                    self.remove_subtree(i);
                }
                "s" => {
                    let sel = arg(1);
                    let decls = css::parse_decls(arg(2));
                    let Some(name) = sel.strip_prefix('.') else { continue };
                    let (cls, state) = match name.find([':', '[']) {
                        Some(p) => (&name[..p], &name[p..]),
                        None => (name, ""),
                    };
                    let r = self.rules.entry(cls.to_string()).or_default();
                    if state.is_empty() {
                        r.base = decls;
                    } else if state.starts_with(":hover") {
                        r.hover = decls;
                    } else if state.starts_with(":active") {
                        r.active = decls;
                    } else if state.starts_with(":focus") {
                        r.focus = decls;
                    } else if state.starts_with("[disabled]") {
                        r.disabled = decls;
                    }
                }
                "B" => {}
                "R" => {
                    let w = id(1);
                    let root = id(2);
                    self.win(w).root = root;
                    if let Some(n) = self.nodes.get_mut(&root) {
                        n.parent = 0;
                    }
                }
                "W" => {
                    let w = id(1);
                    let win = self.win(w);
                    win.title = arg(2).to_string();
                    win.w = arg(3).parse().unwrap_or(600.0);
                    win.h = arg(4).parse().unwrap_or(400.0);
                    fx.push(OpEffect::OpenWindow(w));
                }
                "X" => {
                    let w = id(1);
                    if let Some(win) = self.windows.iter_mut().find(|x| x.id == w) {
                        win.closed = true;
                        let root = win.root;
                        self.remove_subtree(root);
                    }
                    fx.push(OpEffect::CloseWindow(w));
                }
                "T" => {
                    let w = id(1);
                    self.win(w).title = arg(2).to_string();
                    fx.push(OpEffect::Title(w));
                }
                "t" | "i" => {
                    let ms: f64 = arg(2).parse().unwrap_or(0.0);
                    let interval = if f[0] == "i" { ms / 1000.0 } else { 0.0 };
                    self.timers.push((id(1), now + ms / 1000.0, interval));
                }
                "x" => {
                    let t = id(1);
                    self.timers.retain(|x| x.0 != t);
                }
                "h" => self.history.push(arg(2).to_string()),
                "F" => self.focus_request = Some(arg(1).to_string()),
                "Q" => self.quit = true,
                _ => {}
            }
        }
        fx
    }

    /// Children in paint order (stable by z-index).
    pub fn ordered_children(&self, id: u32) -> Vec<u32> {
        let Some(n) = self.nodes.get(&id) else { return Vec::new() };
        let mut v = n.children.clone();
        if v.iter().any(|c| self.nodes.get(c).is_some_and(|x| x.style.z != 0)) {
            v.sort_by_key(|c| self.nodes.get(c).map(|x| x.style.z).unwrap_or(0));
        }
        v
    }

    /// Compute every node's style for the window rooted at `root` (inheritance + classes +
    /// hover/active/focus/disabled variants). Returns true when anything changed.
    pub fn compute_styles(&mut self, root: u32, ps: &Pseudo, now: f64) -> bool {
        let mut changed = false;
        let base = CStyle::default();
        self.style_node(root, &base, ps, now, &mut changed);
        changed
    }

    fn style_node(&mut self, id: u32, parent: &CStyle, ps: &Pseudo, now: f64, changed: &mut bool) {
        let Some(n) = self.nodes.get(&id) else { return };
        let mut s = parent.inherit();
        // tag defaults (the browser's base CSS in std/app.ffx)
        match n.tag.as_str() {
            "span" | "a" | "p" | "h1" | "h2" | "h3" | "h4" => {
                if n.tag != "p" {
                    s.block = true;
                    s.white_space = WhiteSpace::PreWrap;
                } else {
                    s.white_space = WhiteSpace::Normal;
                }
                if n.tag.starts_with('h') {
                    s.bold = true;
                }
            }
            "button" => {
                s.justify = css::Align::Center;
                s.align_items = css::Align::Center;
                s.cursor = css::CURSOR_POINTER;
                s.white_space = WhiteSpace::Normal;
            }
            "textarea" => {
                s.white_space = WhiteSpace::PreWrap;
                s.cursor = css::CURSOR_TEXT;
            }
            "input" => {
                s.white_space = WhiteSpace::NoWrap;
                s.cursor = css::CURSOR_TEXT;
            }
            _ => {}
        }
        if let Some(r) = self.rules.get(&n.class) {
            for d in &r.base {
                css::apply(&mut s, d);
            }
            let hovered = ps.hover.contains(&id);
            let disabled = n.disabled();
            if hovered && !disabled {
                for d in &r.hover {
                    css::apply(&mut s, d);
                }
            }
            if ps.active.contains(&id) && !disabled {
                for d in &r.active {
                    css::apply(&mut s, d);
                }
            }
            if ps.focus == id && (ps.focus_visible || n.kind.editable()) {
                for d in &r.focus {
                    css::apply(&mut s, d);
                }
            }
            if disabled {
                for d in &r.disabled {
                    css::apply(&mut s, d);
                }
            }
        }
        let n = self.nodes.get_mut(&id).unwrap();
        if s != n.style {
            *changed = true;
            let border_c = s.border_c[0];
            if s.transition_ms > 0.0 && n.reported.0 >= 0.0 {
                // start from what is shown now
                n.anim = Some(Anim {
                    start: now,
                    dur: s.transition_ms as f64 / 1000.0,
                    from_bg: n.shown_bg,
                    from_color: n.shown_color,
                    from_border: n.shown_border,
                    from_opacity: n.shown_opacity,
                    from_rect: n.anim.as_ref().and_then(|a| a.from_rect).or(Some(n.local)),
                });
            } else {
                n.anim = None;
                n.shown_bg = s.background;
                n.shown_color = s.color;
                n.shown_border = border_c;
                n.shown_opacity = s.opacity;
            }
            n.style = s;
        }
        let st = n.style.clone();
        let kids = n.children.clone();
        for c in kids {
            self.style_node(c, &st, ps, now, changed);
        }
    }

    /// Advance transitions; returns true while any runs.
    pub fn animate(&mut self, now: f64) -> bool {
        let mut running = false;
        for n in self.nodes.values_mut() {
            let Some(a) = n.anim.clone() else {
                continue;
            };
            let t = if a.dur > 0.0 { ((now - a.start) / a.dur).clamp(0.0, 1.0) as f32 } else { 1.0 };
            let e = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t); // ease-out
            n.shown_bg = a.from_bg.lerp(n.style.background, e);
            n.shown_color = a.from_color.lerp(n.style.color, e);
            n.shown_border = a.from_border.lerp(n.style.border_c[0], e);
            n.shown_opacity = a.from_opacity + (n.style.opacity - a.from_opacity) * e;
            if t >= 1.0 {
                n.anim = None;
            } else {
                running = true;
            }
        }
        running
    }

    /// Animation progress for a node's rectangle (eased), if it is moving.
    pub fn rect_progress(&self, n: &Node, now: f64) -> Option<(Rect, f32)> {
        let a = n.anim.as_ref()?;
        let from = a.from_rect?;
        let t = if a.dur > 0.0 { ((now - a.start) / a.dur).clamp(0.0, 1.0) as f32 } else { 1.0 };
        Some((from, 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)))
    }

    /// Depth-first ids of a window's tree (document order).
    pub fn preorder(&self, root: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(n) = self.nodes.get(&id) else { continue };
            out.push(id);
            for c in n.children.iter().rev() {
                stack.push(*c);
            }
        }
        out
    }

    /// Ancestors of `id` from the node itself up to the root.
    pub fn chain(&self, id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = id;
        while cur != 0 {
            out.push(cur);
            cur = self.nodes.get(&cur).map(|n| n.parent).unwrap_or(0);
            if out.len() > 10_000 {
                break;
            }
        }
        out
    }
}
