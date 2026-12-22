//! GUI toolkit runtime: an immediate-mode UI core shared by every backend.
//!
//! The Firefly library (`src/std/ui.ffx`) calls the `__ui_*` builtins listed in
//! `docs/ui-protocol.md`. This module keeps the per-app state (focus, pressed widget,
//! open dropdown, theme), lays widgets out as nested rows/columns while the view runs,
//! resolves mouse/keyboard input against the widgets, and records a display list.
//! Backends only feed input and pixels:
//!   * `desktop.rs` — a real window (winit + softbuffer),
//!   * the headless runner below — offscreen frames driven by a script, optional PNG.

pub mod paint;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod platform;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(crate) mod desktop;

use crate::sys::rt_error;
use crate::text::{mk_string, text};
use paint::{Cmd, Rect, Shape};
use std::cell::RefCell;
use std::collections::HashMap;

// ---------------------------------------------------------------- metrics & theme

const MARGIN: f32 = 14.0;
const SPACING: f32 = 8.0;
const FONT: f32 = 15.0;
const HEADING: f32 = 22.0;
const WIDGET_H: f32 = 30.0;
const PAD_X: f32 = 12.0;
const RADIUS: f32 = 6.0;
const FIELD_W: f32 = 240.0;
const SLIDER_W: f32 = 200.0;

#[derive(Clone, Copy)]
struct Theme {
    bg: u32,
    widget: u32,
    hover: u32,
    border: u32,
    accent: u32,
    accent_dark: u32,
    on_accent: u32,
    text: u32,
    weak: u32,
    separator: u32,
    field: u32,
}

const LIGHT: Theme = Theme {
    bg: 0xF4F5F7,
    widget: 0xFFFFFF,
    hover: 0xE9EFFA,
    border: 0xC5CAD3,
    accent: 0x3B82F6,
    accent_dark: 0x2563EB,
    on_accent: 0xFFFFFF,
    text: 0x1F2328,
    weak: 0x6B7280,
    separator: 0xD5D9E0,
    field: 0xFFFFFF,
};

const DARK: Theme = Theme {
    bg: 0x1E1F22,
    widget: 0x2B2D31,
    hover: 0x35393F,
    border: 0x4A4E55,
    accent: 0x4C8DF6,
    accent_dark: 0x3A73D6,
    on_accent: 0xFFFFFF,
    text: 0xE6E7E9,
    weak: 0x9AA0A6,
    separator: 0x3A3D42,
    field: 0x232428,
};

// ---------------------------------------------------------------- input

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Enter,
    Tab,
    Escape,
}

impl Key {
    fn parse(name: &str) -> Option<Key> {
        let mut cs = name.chars();
        if let (Some(c), None) = (cs.next(), cs.next()) {
            return Some(Key::Char(c));
        }
        Some(match name.to_ascii_lowercase().as_str() {
            "backspace" => Key::Backspace,
            "delete" => Key::Delete,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "enter" | "return" => Key::Enter,
            "tab" => Key::Tab,
            "escape" | "esc" => Key::Escape,
            "space" => Key::Char(' '),
            _ => return None,
        })
    }
}

/// Input for one frame. A frame sees at most one button press and one release
/// (backends run an extra frame between button events).
#[derive(Default)]
pub struct Input {
    pub mouse: (f32, f32),
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub keys: Vec<Key>,
}

// ---------------------------------------------------------------- frame state

struct Group {
    row: bool,
    x: f32,
    y: f32,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
}

/// A widget seen in the last frame (used by scripts and to resolve focus/tab order).
#[derive(Clone, Debug)]
pub struct WRec {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
    pub rect: Rect,
}

pub struct Core {
    // persistent
    dark: bool,
    pub width: f32,
    pub height: f32,
    focus: Option<String>,
    cursor: usize,
    active: Option<String>,
    open_popup: Option<String>,
    prev_popup: Option<Rect>,
    scroll: f32,
    content_h: f32,
    pub time: f64,
    pub frame_no: u64,
    pub redraw: bool,
    pub close: bool,
    pub input: Input,
    pub prev_widgets: Vec<WRec>,
    /// keys after a Tab wait for the next frame, so they reach the newly focused field
    deferred_keys: Vec<Key>,
    // per frame
    released_active: Option<String>,
    claimed_focus: bool,
    claimed_popup: bool,
    popup: Option<Rect>,
    pub interacted: bool,
    groups: Vec<Group>,
    ids: HashMap<String, u32>,
    pub widgets: Vec<WRec>,
    pub cmds: Vec<Cmd>,
    overlay: Vec<Cmd>,
    canvases: Vec<Rect>,
}

impl Core {
    pub fn new(w: f32, h: f32) -> Core {
        Core {
            dark: false,
            width: w,
            height: h,
            focus: None,
            cursor: 0,
            active: None,
            open_popup: None,
            prev_popup: None,
            scroll: 0.0,
            content_h: 0.0,
            time: 0.0,
            frame_no: 0,
            redraw: false,
            close: false,
            input: Input::default(),
            prev_widgets: Vec::new(),
            deferred_keys: Vec::new(),
            released_active: None,
            claimed_focus: false,
            claimed_popup: false,
            popup: None,
            interacted: false,
            groups: Vec::new(),
            ids: HashMap::new(),
            widgets: Vec::new(),
            cmds: Vec::new(),
            overlay: Vec::new(),
            canvases: Vec::new(),
        }
    }

    fn th(&self) -> Theme {
        if self.dark {
            DARK
        } else {
            LIGHT
        }
    }

    fn screen(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width, self.height)
    }

    pub fn begin_frame(&mut self) {
        self.released_active = if self.input.released { self.active.take() } else { None };
        if !self.input.down && !self.input.released {
            self.active = None;
        }
        self.claimed_focus = false;
        self.claimed_popup = false;
        self.popup = None;
        self.interacted = false;
        self.redraw = false;
        if let Some(i) = self.input.keys.iter().position(|k| *k == Key::Tab) {
            let rest = self.input.keys.split_off(i + 1);
            self.deferred_keys.splice(0..0, rest);
        }
        self.ids.clear();
        self.widgets.clear();
        self.cmds.clear();
        self.overlay.clear();
        self.canvases.clear();
        self.groups.clear();
        let y = MARGIN - self.scroll;
        self.groups.push(Group { row: false, x: MARGIN, y, cx: MARGIN, cy: y, w: 0.0, h: 0.0 });
    }

    pub fn end_frame(&mut self) {
        let root = self.groups.first().map(|g| g.h).unwrap_or(0.0);
        self.content_h = root + 2.0 * MARGIN;
        self.clamp_scroll();
        if self.input.pressed && !self.claimed_focus {
            self.focus = None;
        }
        if self.input.pressed && !self.claimed_popup {
            self.open_popup = None;
        }
        if self.focus.is_some() && self.input.keys.contains(&Key::Tab) {
            let fields: Vec<&WRec> = self.widgets.iter().filter(|w| w.kind == "text_input").collect();
            if let Some(i) = fields.iter().position(|w| Some(&w.id) == self.focus.as_ref()) {
                let next = fields[(i + 1) % fields.len()].id.clone();
                self.focus = Some(next);
                self.cursor = usize::MAX;
                self.interacted = true;
            }
        }
        if self.input.keys.contains(&Key::Escape) {
            self.focus = None;
            self.open_popup = None;
        }
        self.prev_popup = self.popup;
        self.prev_widgets = std::mem::take(&mut self.widgets);
        self.input.pressed = false;
        self.input.released = false;
        self.input.keys = std::mem::take(&mut self.deferred_keys);
        self.frame_no += 1;
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.height).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    pub fn scroll_by(&mut self, dy: f32) {
        self.scroll -= dy;
        self.clamp_scroll();
    }

    /// Paint the last recorded frame.
    pub fn paint(&self, t: &mut paint::Target) {
        t.clear(self.th().bg);
        for c in self.cmds.iter().chain(self.overlay.iter()) {
            t.draw(c);
        }
    }

    // ------------------------------------------------------------ layout

    fn alloc(&mut self, w: f32, h: f32) -> Rect {
        let g = self.groups.last_mut().unwrap();
        if g.row {
            let r = Rect::new(g.cx, g.y, w, h);
            g.cx += w + SPACING;
            g.w = g.cx - SPACING - g.x;
            g.h = g.h.max(h);
            r
        } else {
            let r = Rect::new(g.x, g.cy, w, h);
            g.cy += h + SPACING;
            g.h = g.cy - SPACING - g.y;
            g.w = g.w.max(w);
            r
        }
    }

    fn in_row(&self) -> bool {
        self.groups.last().is_some_and(|g| g.row)
    }

    /// Height for a text-like item: rows align everything to the widget height.
    fn line_h(&self, h: f32) -> f32 {
        if self.in_row() {
            h.max(WIDGET_H)
        } else {
            h
        }
    }

    fn begin_group(&mut self, row: bool) {
        let p = self.groups.last().unwrap();
        let (x, y) = if p.row { (p.cx, p.y) } else { (p.x, p.cy) };
        self.groups.push(Group { row, x, y, cx: x, cy: y, w: 0.0, h: 0.0 });
    }

    fn end_group(&mut self) {
        if self.groups.len() <= 1 {
            return;
        }
        let g = self.groups.pop().unwrap();
        self.alloc(g.w, g.h);
    }

    // ------------------------------------------------------------ drawing helpers

    fn push(&mut self, shape: Shape) {
        let clip = self.screen();
        self.cmds.push(Cmd { clip, shape });
    }

    fn text_at(&mut self, x: f32, y: f32, s: &str, px: f32, color: u32) {
        self.push(Shape::Text { x, y, s: s.to_string(), px, color });
    }

    /// Draw `s` vertically centred in `r`, starting at r.x + dx.
    fn text_in(&mut self, r: Rect, dx: f32, s: &str, px: f32, color: u32) {
        let y = r.y + (r.h - px * 1.2) / 2.0;
        self.text_at(r.x + dx, y, s, px, color);
    }

    // ------------------------------------------------------------ identity & interaction

    fn make_id(&mut self, label: &str) -> String {
        let n = self.ids.entry(label.to_string()).or_insert(0);
        *n += 1;
        if *n == 1 {
            label.to_string()
        } else {
            format!("{label}#{n}")
        }
    }

    fn record(&mut self, id: &str, label: &str, kind: &'static str, rect: Rect) {
        self.widgets.push(WRec { id: id.to_string(), label: label.to_string(), kind, rect });
    }

    fn blocked(&self) -> bool {
        let (mx, my) = self.input.mouse;
        self.popup.or(self.prev_popup).is_some_and(|p| p.contains(mx, my))
    }

    /// (hovered, held, clicked)
    fn interact(&mut self, id: &str, r: Rect, popup_item: bool) -> (bool, bool, bool) {
        let (mx, my) = self.input.mouse;
        let hovered = r.contains(mx, my) && (popup_item || !self.blocked());
        if self.input.pressed && hovered {
            self.active = Some(id.to_string());
        }
        let held = self.input.down && self.active.as_deref() == Some(id);
        let clicked = self.input.released && hovered && self.released_active.as_deref() == Some(id);
        if clicked {
            self.interacted = true;
        }
        (hovered, held, clicked)
    }

    // ------------------------------------------------------------ widgets

    fn heading(&mut self, s: &str) {
        self.label_lines(s, HEADING, self.th().text);
    }

    fn label(&mut self, s: &str) {
        self.label_lines(s, FONT, self.th().text);
    }

    fn label_lines(&mut self, s: &str, px: f32, color: u32) {
        let lines: Vec<&str> = s.split('\n').collect();
        let lh = px * 1.35;
        let w = lines.iter().map(|l| paint::text_width(l, px)).fold(0.0, f32::max);
        let h = self.line_h(lh * lines.len() as f32);
        let r = self.alloc(w, h);
        let top = r.y + (r.h - lh * lines.len() as f32) / 2.0;
        for (i, l) in lines.iter().enumerate() {
            self.text_at(r.x, top + i as f32 * lh + (lh - px * 1.2) / 2.0, l, px, color);
        }
    }

    fn button(&mut self, label: &str) -> bool {
        let id = self.make_id(label);
        let w = paint::text_width(label, FONT) + 2.0 * PAD_X;
        let r = self.alloc(w.max(WIDGET_H), WIDGET_H);
        let (hov, held, clicked) = self.interact(&id, r, false);
        let t = self.th();
        let (fill, fg) = if held { (t.accent_dark, t.on_accent) } else if hov { (t.hover, t.text) } else { (t.widget, t.text) };
        self.push(Shape::Rect { r, radius: RADIUS, color: fill });
        if !held {
            self.push(Shape::Frame { r, radius: RADIUS, width: 1.0, color: if hov { t.accent } else { t.border } });
        }
        let tw = paint::text_width(label, FONT);
        self.text_in(r, (r.w - tw) / 2.0, label, FONT, fg);
        self.record(&id, label, "button", r);
        clicked
    }

    fn checkbox(&mut self, label: &str, value: bool) -> bool {
        let id = self.make_id(label);
        let box_s = 18.0;
        let w = box_s + 8.0 + paint::text_width(label, FONT);
        let r = self.alloc(w, self.line_h(24.0));
        let (hov, _, clicked) = self.interact(&id, r, false);
        let v = if clicked { !value } else { value };
        let t = self.th();
        let b = Rect::new(r.x, r.y + (r.h - box_s) / 2.0, box_s, box_s);
        if v {
            self.push(Shape::Rect { r: b, radius: 4.0, color: if hov { t.accent_dark } else { t.accent } });
            let (x, y) = (b.x, b.y);
            self.push(Shape::Line { x1: x + 4.0, y1: y + 9.5, x2: x + 7.5, y2: y + 13.0, width: 2.0, color: t.on_accent });
            self.push(Shape::Line { x1: x + 7.5, y1: y + 13.0, x2: x + 14.0, y2: y + 5.0, width: 2.0, color: t.on_accent });
        } else {
            self.push(Shape::Rect { r: b, radius: 4.0, color: if hov { t.hover } else { t.field } });
            self.push(Shape::Frame { r: b, radius: 4.0, width: 1.0, color: if hov { t.accent } else { t.border } });
        }
        self.text_in(r, box_s + 8.0, label, FONT, t.text);
        self.record(&id, label, "checkbox", r);
        v
    }

    fn slider(&mut self, label: &str, value: f64, lo: f64, hi: f64) -> f64 {
        let id = self.make_id(label);
        let lw = if label.is_empty() { 0.0 } else { paint::text_width(label, FONT) + 10.0 };
        let vtxt = fmt_num(value);
        let vw = paint::text_width(&vtxt, FONT).max(48.0);
        let r = self.alloc(lw + SLIDER_W + 10.0 + vw, WIDGET_H);
        let track = Rect::new(r.x + lw, r.y, SLIDER_W, r.h);
        let knob_r = 8.0;
        let (x0, x1) = (track.x + knob_r, track.x + track.w - knob_r);
        let (hov, held, _) = self.interact(&id, track, false);
        let mut v = value;
        if held && hi > lo {
            let f = ((self.input.mouse.0 - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64;
            v = lo + f * (hi - lo);
            if v != value {
                self.interacted = true;
            }
        }
        let t = self.th();
        let f = if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let cy = r.y + r.h / 2.0;
        let kx = x0 + f * (x1 - x0);
        if !label.is_empty() {
            self.text_in(r, 0.0, label, FONT, t.text);
        }
        self.push(Shape::Rect { r: Rect::new(x0, cy - 2.5, x1 - x0, 5.0), radius: 2.5, color: t.border });
        self.push(Shape::Rect { r: Rect::new(x0, cy - 2.5, kx - x0, 5.0), radius: 2.5, color: t.accent });
        self.push(Shape::Circle { cx: kx, cy, r: knob_r + if hov || held { 1.0 } else { 0.0 }, fill: true, width: 0.0, color: if held { t.accent_dark } else { t.accent } });
        self.push(Shape::Circle { cx: kx, cy, r: 3.0, fill: true, width: 0.0, color: t.on_accent });
        let vtxt = fmt_num(v);
        self.text_in(r, lw + SLIDER_W + 10.0, &vtxt, FONT, t.weak);
        self.record(&id, label, "slider", track);
        v
    }

    fn text_input(&mut self, id_label: &str, value: &str) -> Option<String> {
        let id = self.make_id(id_label);
        let r = self.alloc(FIELD_W, WIDGET_H);
        let (hov, _, _) = self.interact(&id, r, false);
        let mut chars: Vec<char> = value.chars().collect();
        let mut changed = false;
        if self.input.pressed && hov {
            self.claimed_focus = true;
            if self.focus.as_deref() != Some(&id) {
                self.interacted = true;
            }
            self.focus = Some(id.clone());
            // caret to the character nearest the click
            let mut x = r.x + PAD_X - self.field_offset(&chars, r);
            let mut pos = chars.len();
            for (i, c) in chars.iter().enumerate() {
                let cw = paint::text_width(&c.to_string(), FONT);
                if self.input.mouse.0 < x + cw / 2.0 {
                    pos = i;
                    break;
                }
                x += cw;
            }
            self.cursor = pos;
        }
        let focused = self.focus.as_deref() == Some(&id);
        if focused {
            self.cursor = self.cursor.min(chars.len());
            let keys = self.input.keys.clone();
            for k in keys {
                let c = self.cursor;
                match k {
                    Key::Char(ch) => {
                        chars.insert(c, ch);
                        self.cursor += 1;
                        changed = true;
                    }
                    Key::Backspace if c > 0 => {
                        chars.remove(c - 1);
                        self.cursor -= 1;
                        changed = true;
                    }
                    Key::Delete if c < chars.len() => {
                        chars.remove(c);
                        changed = true;
                    }
                    Key::Left => self.cursor = c.saturating_sub(1),
                    Key::Right => self.cursor = (c + 1).min(chars.len()),
                    Key::Home => self.cursor = 0,
                    Key::End => self.cursor = chars.len(),
                    _ => {}
                }
            }
            if changed {
                self.interacted = true;
            }
        }
        let t = self.th();
        self.push(Shape::Rect { r, radius: RADIUS, color: t.field });
        let (bc, bw) = if focused { (t.accent, 2.0) } else if hov { (t.accent, 1.0) } else { (t.border, 1.0) };
        self.push(Shape::Frame { r, radius: RADIUS, width: bw, color: bc });
        let inner = Rect::new(r.x + 4.0, r.y, r.w - 8.0, r.h);
        let off = self.field_offset(&chars, r);
        let s: String = chars.iter().collect();
        let y = r.y + (r.h - FONT * 1.2) / 2.0;
        if s.is_empty() && !focused {
            self.cmds.push(Cmd { clip: inner, shape: Shape::Text { x: r.x + PAD_X, y, s: id_label.to_string(), px: FONT, color: t.weak } });
        } else {
            self.cmds.push(Cmd { clip: inner, shape: Shape::Text { x: r.x + PAD_X - off, y, s, px: FONT, color: t.text } });
        }
        if focused {
            let before: String = chars[..self.cursor.min(chars.len())].iter().collect();
            let cx = r.x + PAD_X - off + paint::text_width(&before, FONT);
            self.cmds.push(Cmd { clip: inner, shape: Shape::Rect { r: Rect::new(cx.round(), r.y + 6.0, 1.5, r.h - 12.0), radius: 0.0, color: t.text } });
        }
        self.record(&id, id_label, "text_input", r);
        if changed {
            Some(chars.into_iter().collect())
        } else {
            None
        }
    }

    /// Horizontal scroll of a text field so the caret stays visible.
    fn field_offset(&self, chars: &[char], r: Rect) -> f32 {
        let before: String = chars[..self.cursor.min(chars.len())].iter().collect();
        let cx = paint::text_width(&before, FONT);
        (cx - (r.w - 2.0 * PAD_X)).max(0.0)
    }

    fn select(&mut self, id_label: &str, options: &[String], selected: i64) -> i64 {
        let id = self.make_id(id_label);
        let ow = options.iter().map(|o| paint::text_width(o, FONT)).fold(0.0, f32::max);
        let w = (ow + 2.0 * PAD_X + 20.0).max(160.0);
        let r = self.alloc(w, WIDGET_H);
        let (hov, _, clicked) = self.interact(&id, r, false);
        if self.input.pressed && hov {
            self.claimed_popup = true;
        }
        let mut sel = selected;
        let open_before = self.open_popup.as_deref() == Some(&id);
        if clicked {
            self.open_popup = if open_before { None } else { Some(id.clone()) };
        }
        let t = self.th();
        self.push(Shape::Rect { r, radius: RADIUS, color: if hov { t.hover } else { t.widget } });
        self.push(Shape::Frame { r, radius: RADIUS, width: 1.0, color: if hov || open_before { t.accent } else { t.border } });
        let cur = if sel >= 0 && (sel as usize) < options.len() { options[sel as usize].clone() } else { id_label.to_string() };
        self.text_in(r, PAD_X, &cur, FONT, if sel >= 0 { t.text } else { t.weak });
        let (ax, ay) = (r.x + r.w - 18.0, r.y + r.h / 2.0 - 2.0);
        self.push(Shape::Line { x1: ax - 4.0, y1: ay, x2: ax, y2: ay + 4.0, width: 1.6, color: t.weak });
        self.push(Shape::Line { x1: ax, y1: ay + 4.0, x2: ax + 4.0, y2: ay, width: 1.6, color: t.weak });
        self.record(&id, id_label, "select", r);
        if open_before && self.open_popup.as_deref() == Some(&id) {
            let ih = 28.0;
            let pr = Rect::new(r.x, r.y + r.h + 2.0, r.w, ih * options.len() as f32 + 8.0);
            self.popup = Some(pr);
            let clip = self.screen();
            self.overlay.push(Cmd { clip, shape: Shape::Rect { r: Rect::new(pr.x + 1.0, pr.y + 2.0, pr.w, pr.h), radius: RADIUS, color: t.separator } });
            self.overlay.push(Cmd { clip, shape: Shape::Rect { r: pr, radius: RADIUS, color: t.widget } });
            self.overlay.push(Cmd { clip, shape: Shape::Frame { r: pr, radius: RADIUS, width: 1.0, color: t.border } });
            for (i, o) in options.iter().enumerate() {
                let oid = format!("{id}/{o}");
                let or = Rect::new(pr.x + 4.0, pr.y + 4.0 + i as f32 * ih, pr.w - 8.0, ih);
                let (ohov, _, oclick) = self.interact(&oid, or, true);
                if self.input.pressed && ohov {
                    self.claimed_popup = true;
                }
                if oclick {
                    sel = i as i64;
                    self.open_popup = None;
                }
                let chosen = i as i64 == selected;
                if ohov || chosen {
                    self.overlay.push(Cmd { clip, shape: Shape::Rect { r: or, radius: 4.0, color: if ohov { t.accent } else { t.hover } } });
                }
                let fg = if ohov { t.on_accent } else { t.text };
                let y = or.y + (or.h - FONT * 1.2) / 2.0;
                self.overlay.push(Cmd { clip, shape: Shape::Text { x: or.x + PAD_X - 4.0, y, s: o.clone(), px: FONT, color: fg } });
                self.record(&oid, o, "option", or);
            }
        }
        sel
    }

    fn radio(&mut self, id_label: &str, options: &[String], selected: i64) -> i64 {
        let gid = self.make_id(id_label);
        let mut sel = selected;
        self.begin_group(false);
        for (i, o) in options.iter().enumerate() {
            let oid = format!("{gid}/{o}");
            let w = 26.0 + paint::text_width(o, FONT);
            let r = self.alloc(w, 22.0);
            let (hov, _, clicked) = self.interact(&oid, r, false);
            if clicked {
                sel = i as i64;
            }
            let t = self.th();
            let (cx, cy) = (r.x + 9.0, r.y + r.h / 2.0);
            self.push(Shape::Circle { cx, cy, r: 8.0, fill: true, width: 0.0, color: t.field });
            self.push(Shape::Circle { cx, cy, r: 8.0, fill: false, width: 1.2, color: if hov || sel == i as i64 { t.accent } else { t.border } });
            if sel == i as i64 {
                self.push(Shape::Circle { cx, cy, r: 4.5, fill: true, width: 0.0, color: t.accent });
            }
            self.text_in(r, 26.0, o, FONT, t.text);
            self.record(&oid, o, "radio", r);
        }
        self.end_group();
        sel
    }

    fn separator(&mut self) {
        let t = self.th();
        if self.in_row() {
            let r = self.alloc(1.0, WIDGET_H);
            self.push(Shape::Rect { r: Rect::new(r.x, r.y + 4.0, 1.0, r.h - 8.0), radius: 0.0, color: t.separator });
        } else {
            let x = self.groups.last().unwrap().x;
            let w = (self.width - x - MARGIN).max(10.0);
            let r = self.alloc(w, 9.0);
            self.push(Shape::Rect { r: Rect::new(r.x, r.y + 4.0, w, 1.0), radius: 0.0, color: t.separator });
        }
    }

    fn spacer(&mut self, n: f32) {
        if self.in_row() {
            self.alloc(n.max(0.0), 0.0);
        } else {
            self.alloc(0.0, n.max(0.0));
        }
    }

    fn progress(&mut self, f: f64) {
        let f = if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) } as f32;
        let r = self.alloc(FIELD_W, self.line_h(12.0));
        let bar = Rect::new(r.x, r.y + (r.h - 10.0) / 2.0, r.w, 10.0);
        let t = self.th();
        self.push(Shape::Rect { r: bar, radius: 5.0, color: t.separator });
        if f > 0.0 {
            self.push(Shape::Rect { r: Rect::new(bar.x, bar.y, (bar.w * f).max(10.0), bar.h), radius: 5.0, color: t.accent });
        }
    }

    fn canvas(&mut self, w: f32, h: f32) -> i64 {
        let id = self.make_id("canvas");
        let r = self.alloc(w.max(1.0), h.max(1.0));
        self.interact(&id, r, false);
        self.record(&id, "canvas", "canvas", r);
        self.canvases.push(r);
        self.canvases.len() as i64 - 1
    }

    fn cv(&self, h: i64) -> Rect {
        match self.canvases.get(h as usize) {
            Some(r) if h >= 0 => *r,
            _ => rt_error(0, "this canvas belongs to an earlier frame; call ui.canvas() in every frame"),
        }
    }

    fn cv_push(&mut self, h: i64, shape: Shape) {
        let clip = self.cv(h).intersect(&self.screen());
        self.cmds.push(Cmd { clip, shape });
    }

    fn cv_mouse(&self, h: i64) -> Option<(f32, f32)> {
        let r = self.cv(h);
        let (mx, my) = self.input.mouse;
        if r.contains(mx, my) && !self.blocked() {
            Some((mx - r.x, my - r.y))
        } else {
            None
        }
    }
}

fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{v:.0}")
    } else if v.abs() >= 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

// ---------------------------------------------------------------- app driver

thread_local! {
    static CORE: RefCell<Option<Core>> = const { RefCell::new(None) };
    static SCRIPT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Access the running app's state (runtime error outside `ui_app`).
pub fn with<R>(f: impl FnOnce(&mut Core) -> R) -> R {
    CORE.with(|c| match c.borrow_mut().as_mut() {
        Some(core) => f(core),
        None => rt_error(0, "UI functions can only be used inside the view of ui_app()"),
    })
}

/// Run the Firefly view closure for one frame (begin, view, end).
pub fn run_frame(view: i64) {
    with(|c| c.begin_frame());
    // SAFETY: a closure is [fnptr, captures...]; fnptr takes the closure as first argument.
    let f: extern "C" fn(i64) = unsafe { std::mem::transmute(*(view as *const usize)) };
    f(view);
    with(|c| c.end_frame());
}

/// Run frames until nothing changes any more (a widget reported an interaction, so
/// the view's state changed and parts drawn before the change are stale).
/// Keys deferred past a Tab always get their frames.
pub fn settle(view: i64) {
    let mut reruns = 0;
    loop {
        let (more, keys) = with(|c| (c.interacted && !c.close, !c.input.keys.is_empty() && !c.close));
        if keys || (more && reruns < 4) {
            reruns += !keys as u32;
            run_frame(view);
        } else {
            break;
        }
    }
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn run_app(title: String, w: i64, h: i64, view: i64) {
    if CORE.with(|c| c.borrow().is_some()) {
        rt_error(0, "ui_app() cannot be called while another ui_app() is running");
    }
    let (w, h) = (w.clamp(1, 16384) as f32, h.clamp(1, 16384) as f32);
    CORE.with(|c| *c.borrow_mut() = Some(Core::new(w, h)));
    let script = SCRIPT.with(|s| s.borrow_mut().take()).or_else(|| env_nonempty("FIREFLY_UI_SCRIPT"));
    let snapshot = env_nonempty("FIREFLY_UI_SNAPSHOT");
    let headless = script.is_some() || snapshot.is_some() || env_nonempty("FIREFLY_UI_HEADLESS").is_some_and(|v| v != "0");
    if headless {
        run_headless(view, script.unwrap_or_default(), snapshot);
    } else {
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
        desktop::run(&title, view);
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        {
            let _ = &title;
            rt_error(0, "no desktop window backend on this platform");
        }
    }
    CORE.with(|c| *c.borrow_mut() = None);
    std::hint::black_box(view);
}

// ---------------------------------------------------------------- headless runner & scripts

fn frame_at(view: i64) {
    with(|c| c.time = c.frame_no as f64 / 60.0);
    run_frame(view);
}

fn find_widget(name: &str) -> WRec {
    with(|c| {
        let ws = &c.prev_widgets;
        ws.iter()
            .find(|w| w.id == name)
            .or_else(|| ws.iter().find(|w| w.label == name))
            .cloned()
            .unwrap_or_else(|| {
                let names: Vec<String> = ws.iter().filter(|w| w.kind != "canvas").map(|w| format!("'{}'", w.label)).collect();
                rt_error(0, &format!("ui script: no widget '{name}' (widgets: {})", names.join(", ")))
            })
    })
}

/// Press and release the left button at (x, y), one frame per step, then settle.
fn click_at(view: i64, x: f32, y: f32) {
    with(|c| c.input.mouse = (x, y));
    frame_at(view);
    with(|c| {
        c.input.down = true;
        c.input.pressed = true;
    });
    frame_at(view);
    settle(view);
    with(|c| {
        c.input.down = false;
        c.input.released = true;
    });
    frame_at(view);
    settle(view);
}

fn centre(r: &Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn send_keys(view: i64, keys: Vec<Key>) {
    with(|c| c.input.keys = keys);
    frame_at(view);
    settle(view);
}

fn run_step(view: i64, step: &str) {
    let (cmd, arg) = step.split_once(':').unwrap_or((step, ""));
    let bad = || -> ! { rt_error(0, &format!("ui script: cannot understand step '{step}'")) };
    match cmd.trim() {
        "click" => {
            let w = find_widget(arg);
            let (x, y) = centre(&w.rect);
            click_at(view, x, y);
        }
        "type" => {
            let (id, txt) = arg.split_once('=').unwrap_or_else(|| bad());
            let w = find_widget(id);
            let (x, y) = centre(&w.rect);
            click_at(view, x, y);
            let mut keys = vec![Key::End];
            keys.extend(txt.chars().map(Key::Char));
            send_keys(view, keys);
        }
        "key" => {
            let keys: Vec<Key> = arg.split(',').map(|k| Key::parse(k.trim()).unwrap_or_else(|| bad())).collect();
            send_keys(view, keys);
        }
        "select" => {
            let (id, opt) = arg.split_once('=').unwrap_or_else(|| bad());
            let w = find_widget(id);
            let (x, y) = centre(&w.rect);
            click_at(view, x, y);
            let o = with(|c| c.prev_widgets.iter().find(|o| o.kind == "option" && o.label == opt && o.id.starts_with(&format!("{}/", w.id))).cloned());
            let o = o.unwrap_or_else(|| rt_error(0, &format!("ui script: '{id}' has no option '{opt}'")));
            let (x, y) = centre(&o.rect);
            click_at(view, x, y);
        }
        "slide" => {
            let (id, f) = arg.split_once('=').unwrap_or_else(|| bad());
            let f: f32 = f.trim().parse().unwrap_or_else(|_| bad());
            let w = find_widget(id);
            let knob = 8.0;
            let x = w.rect.x + knob + f.clamp(0.0, 1.0) * (w.rect.w - 2.0 * knob);
            click_at(view, x, w.rect.y + w.rect.h / 2.0);
        }
        "clickat" | "move" => {
            // "x,y" in window pixels, or the name of a widget (its centre)
            let xy = arg.split_once(',').and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)));
            let (x, y) = match xy {
                Some(p) => p,
                None => centre(&find_widget(arg).rect),
            };
            if cmd.trim() == "move" {
                with(|c| c.input.mouse = (x, y));
                frame_at(view);
                settle(view);
            } else {
                click_at(view, x, y);
            }
        }
        "frames" | "wait" => {
            let n: u32 = if arg.is_empty() { 1 } else { arg.trim().parse().unwrap_or_else(|_| bad()) };
            for _ in 0..n {
                if with(|c| c.close) {
                    break;
                }
                frame_at(view);
                settle(view);
            }
        }
        "dark" => with(|c| c.dark = true),
        "light" => with(|c| c.dark = false),
        "" => {}
        _ => bad(),
    }
}

fn run_headless(view: i64, script: String, snapshot: Option<String>) {
    with(|c| c.input.mouse = (-1.0, -1.0));
    frame_at(view);
    settle(view);
    for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if with(|c| c.close) {
            break;
        }
        run_step(view, step);
    }
    let extra: u32 = env_nonempty("FIREFLY_UI_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(1);
    for _ in 0..extra {
        if with(|c| c.close) {
            break;
        }
        frame_at(view);
        settle(view);
    }
    if let Some(path) = snapshot {
        let (w, h) = with(|c| (c.width as usize, c.height as usize));
        let mut px = vec![0u32; w * h];
        with(|c| c.paint(&mut paint::Target { px: &mut px, w, h, scale: 1.0 }));
        let png = paint::encode_png(&px, w, h);
        if let Err(e) = std::fs::write(&path, png) {
            rt_error(0, &format!("cannot write UI snapshot '{path}': {e}"));
        }
    }
}

// ---------------------------------------------------------------- builtins

fn b(x: bool) -> i64 {
    x as i64
}

fn str_list(l: i64) -> Vec<String> {
    if l == 0 {
        return Vec::new();
    }
    unsafe {
        let len = *(l as *const i64);
        let data = *(l as *const i64).add(2);
        (0..len.max(0) as usize).map(|i| text(*(data as *const i64).add(i)).into_owned()).collect()
    }
}

fn float_arr(a: i64) -> Vec<f64> {
    if a == 0 {
        return Vec::new();
    }
    unsafe {
        let len = *(a as *const i64);
        (0..len.max(0) as usize).map(|i| *(a as *const f64).add(1 + i)).collect()
    }
}

fn s(x: i64) -> String {
    text(x).into_owned()
}

fn col(c: i64) -> u32 {
    (c & 0xFF_FFFF) as u32
}

crate::rt_functions! { table_gui;
    fn firefly_ui_run(title: i64, w: i64, h: i64, view: i64) {
        if view == 0 {
            rt_error(0, "ui_app() needs a view function");
        }
        run_app(s(title), w, h, view);
    }
    fn firefly_ui_script(script: i64) {
        let sc = s(script);
        SCRIPT.with(|x| *x.borrow_mut() = Some(sc));
    }
    fn firefly_ui_heading(t: i64) {
        let t = s(t);
        with(|c| c.heading(&t));
    }
    fn firefly_ui_text(t: i64) {
        let t = s(t);
        with(|c| c.label(&t));
    }
    fn firefly_ui_button(label: i64) -> i64 {
        let l = s(label);
        b(with(|c| c.button(&l)))
    }
    fn firefly_ui_checkbox(label: i64, v: i64) -> i64 {
        let l = s(label);
        b(with(|c| c.checkbox(&l, v != 0)))
    }
    fn firefly_ui_slider(label: i64, v: f64, lo: f64, hi: f64) -> f64 {
        let l = s(label);
        with(|c| c.slider(&l, v, lo, hi))
    }
    fn firefly_ui_text_input(id: i64, value: i64) -> i64 {
        let (i, v) = (s(id), s(value));
        match with(|c| c.text_input(&i, &v)) {
            Some(n) => mk_string(&n),
            None => value,
        }
    }
    fn firefly_ui_select(id: i64, options: i64, sel: i64) -> i64 {
        let (i, o) = (s(id), str_list(options));
        with(|c| c.select(&i, &o, sel))
    }
    fn firefly_ui_radio(id: i64, options: i64, sel: i64) -> i64 {
        let (i, o) = (s(id), str_list(options));
        with(|c| c.radio(&i, &o, sel))
    }
    fn firefly_ui_separator() {
        with(|c| c.separator());
    }
    fn firefly_ui_spacer(n: i64) {
        with(|c| c.spacer(n as f32));
    }
    fn firefly_ui_progress(f: f64) {
        with(|c| c.progress(f));
    }
    fn firefly_ui_begin_row() {
        with(|c| c.begin_group(true));
    }
    fn firefly_ui_begin_column() {
        with(|c| c.begin_group(false));
    }
    fn firefly_ui_end_group() {
        with(|c| c.end_group());
    }
    fn firefly_ui_request_redraw() {
        with(|c| c.redraw = true);
    }
    fn firefly_ui_close() {
        with(|c| c.close = true);
    }
    fn firefly_ui_set_dark(d: i64) {
        with(|c| c.dark = d != 0);
    }
    fn firefly_ui_is_dark() -> i64 {
        b(with(|c| c.dark))
    }
    fn firefly_ui_time() -> f64 {
        with(|c| c.time)
    }
    fn firefly_ui_width() -> i64 {
        with(|c| c.width as i64)
    }
    fn firefly_ui_height() -> i64 {
        with(|c| c.height as i64)
    }
    fn firefly_ui_canvas(w: i64, h: i64) -> i64 {
        with(|c| c.canvas(w as f32, h as f32))
    }
    fn firefly_ui_cv_clear(cv: i64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            c.cv_push(cv, Shape::Rect { r, radius: 0.0, color: col(color) });
        });
    }
    fn firefly_ui_cv_line(cv: i64, x1: f64, y1: f64, x2: f64, y2: f64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            let (ox, oy) = (r.x, r.y);
            c.cv_push(cv, Shape::Line { x1: ox + x1 as f32, y1: oy + y1 as f32, x2: ox + x2 as f32, y2: oy + y2 as f32, width: 1.5, color: col(color) });
        });
    }
    fn firefly_ui_cv_rect(cv: i64, x: f64, y: f64, w: f64, h: f64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            let rr = Rect::new(r.x + x as f32, r.y + y as f32, w as f32, h as f32);
            c.cv_push(cv, Shape::Frame { r: rr, radius: 0.0, width: 1.0, color: col(color) });
        });
    }
    fn firefly_ui_cv_fill_rect(cv: i64, x: f64, y: f64, w: f64, h: f64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            let rr = Rect::new(r.x + x as f32, r.y + y as f32, w as f32, h as f32);
            c.cv_push(cv, Shape::Rect { r: rr, radius: 0.0, color: col(color) });
        });
    }
    fn firefly_ui_cv_circle(cv: i64, x: f64, y: f64, rad: f64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            c.cv_push(cv, Shape::Circle { cx: r.x + x as f32, cy: r.y + y as f32, r: rad as f32, fill: false, width: 1.5, color: col(color) });
        });
    }
    fn firefly_ui_cv_fill_circle(cv: i64, x: f64, y: f64, rad: f64, color: i64) {
        with(|c| {
            let r = c.cv(cv);
            c.cv_push(cv, Shape::Circle { cx: r.x + x as f32, cy: r.y + y as f32, r: rad as f32, fill: true, width: 0.0, color: col(color) });
        });
    }
    fn firefly_ui_cv_text(cv: i64, x: f64, y: f64, t: i64, color: i64) {
        let t = s(t);
        with(|c| {
            let r = c.cv(cv);
            c.cv_push(cv, Shape::Text { x: r.x + x as f32, y: r.y + y as f32, s: t, px: 13.0, color: col(color) });
        });
    }
    fn firefly_ui_cv_polyline(cv: i64, xs: i64, ys: i64, color: i64) {
        let (xs, ys) = (float_arr(xs), float_arr(ys));
        with(|c| {
            let r = c.cv(cv);
            let n = xs.len().min(ys.len());
            for i in 1..n {
                let sh = Shape::Line {
                    x1: r.x + xs[i - 1] as f32,
                    y1: r.y + ys[i - 1] as f32,
                    x2: r.x + xs[i] as f32,
                    y2: r.y + ys[i] as f32,
                    width: 1.8,
                    color: col(color),
                };
                c.cv_push(cv, sh);
            }
        });
    }
    fn firefly_ui_cv_mouse_x(cv: i64) -> f64 {
        with(|c| c.cv_mouse(cv).map(|m| m.0 as f64).unwrap_or(-1.0))
    }
    fn firefly_ui_cv_mouse_y(cv: i64) -> f64 {
        with(|c| c.cv_mouse(cv).map(|m| m.1 as f64).unwrap_or(-1.0))
    }
    fn firefly_ui_cv_down(cv: i64) -> i64 {
        b(with(|c| c.cv_mouse(cv).is_some() && c.input.down))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(c: &mut Core, view: impl Fn(&mut Core)) {
        c.begin_frame();
        view(c);
        c.end_frame();
    }

    #[test]
    fn rows_columns_and_clicks() {
        let mut c = Core::new(300.0, 200.0);
        let view = |c: &mut Core| {
            c.begin_group(true);
            c.button("a");
            c.button("b");
            c.end_group();
            c.button("a");
        };
        frame(&mut c, view);
        let w = c.prev_widgets.clone();
        assert_eq!(w.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["a", "b", "a#2"]);
        assert_eq!(w[0].rect.y, w[1].rect.y);
        assert!(w[1].rect.x > w[0].rect.x + w[0].rect.w);
        assert!(w[2].rect.y >= w[0].rect.y + w[0].rect.h);
        // press + release on "b" clicks it exactly once
        let (x, y) = centre(&w[1].rect);
        c.input.mouse = (x, y);
        c.input.down = true;
        c.input.pressed = true;
        let mut hits = Vec::new();
        c.begin_frame();
        c.begin_group(true);
        hits.push(c.button("a"));
        hits.push(c.button("b"));
        c.end_group();
        c.end_frame();
        c.input.down = false;
        c.input.released = true;
        c.begin_frame();
        c.begin_group(true);
        hits.push(c.button("a"));
        hits.push(c.button("b"));
        c.end_group();
        c.end_frame();
        assert_eq!(hits, [false, false, false, true]);
    }

    #[test]
    fn text_field_editing() {
        let mut c = Core::new(300.0, 100.0);
        frame(&mut c, |c| {
            c.text_input("f", "");
        });
        let r = c.prev_widgets[0].rect;
        c.input.mouse = centre(&r);
        c.input.down = true;
        c.input.pressed = true;
        frame(&mut c, |c| {
            c.text_input("f", "");
        });
        c.input.keys = vec![Key::Char('h'), Key::Char('i'), Key::Left, Key::Char('!'), Key::End, Key::Backspace];
        c.begin_frame();
        let out = c.text_input("f", "");
        c.end_frame();
        assert_eq!(out.as_deref(), Some("h!"));
    }

    #[test]
    fn png_header_and_size() {
        let px = vec![0x112233u32; 4 * 3];
        let png = paint::encode_png(&px, 4, 3);
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 4);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn renders_text_and_shapes() {
        let (w, h) = (60usize, 30usize);
        let mut px = vec![0xFFFFFFu32; w * h];
        let mut t = paint::Target { px: &mut px, w, h, scale: 1.0 };
        let clip = Rect::new(0.0, 0.0, w as f32, h as f32);
        t.draw(&Cmd { clip, shape: Shape::Text { x: 2.0, y: 2.0, s: "Hi".into(), px: 15.0, color: 0 } });
        t.draw(&Cmd { clip, shape: Shape::Circle { cx: 45.0, cy: 15.0, r: 6.0, fill: true, width: 0.0, color: 0xFF0000 } });
        assert!(px[..w * h].iter().any(|&p| (p >> 16) < 0x40 && p & 0xFF < 0x40));
        assert_eq!(px[15 * w + 45], 0xFF0000);
    }
}
