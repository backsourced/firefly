//! The CSS subset of the component UI: declarations ("padding:8px;color:#222") are parsed once
//! per style class into `Decl`s, and folded into a node's computed style (`CStyle`) with the
//! inherited text properties of its parent. docs/ui.md lists the supported properties.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
    }
    pub fn with_alpha(self, a: f32) -> Rgba {
        Rgba { a: self.a * a, ..self }
    }
    pub fn lerp(self, o: Rgba, t: f32) -> Rgba {
        Rgba { r: self.r + (o.r - self.r) * t, g: self.g + (o.g - self.g) * t, b: self.b + (o.b - self.b) * t, a: self.a + (o.a - self.a) * t }
    }
    pub fn visible(&self) -> bool {
        self.a > 0.001
    }
}

/// A length: auto, pixels or percent.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Len {
    #[default]
    Auto,
    Px(f32),
    Pct(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Align {
    #[default]
    Normal,
    Start,
    End,
    Center,
    Stretch,
    Baseline,
    Between,
    Around,
    Evenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Pos {
    #[default]
    Relative,
    Absolute,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum WhiteSpace {
    #[default]
    Normal,
    PreWrap,
    NoWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
}

/// The computed style of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct CStyle {
    // layout
    pub display_none: bool,
    pub block: bool,
    pub row: bool,
    pub wrap: bool,
    pub justify: Align,
    pub align_items: Align,
    pub align_self: Align,
    pub align_content: Align,
    pub row_gap: f32,
    pub col_gap: f32,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Len,
    pub width: Len,
    pub height: Len,
    pub min_w: Len,
    pub min_h: Len,
    pub max_w: Len,
    pub max_h: Len,
    pub padding: [Len; 4],
    pub margin: [Len; 4],
    pub border_w: [f32; 4],
    pub border_c: [Rgba; 4],
    pub pos: Pos,
    pub inset: [Len; 4],
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub z: i32,
    // paint
    pub background: Rgba,
    pub radius: f32,
    pub opacity: f32,
    pub shadow: Option<Shadow>,
    pub transition_ms: f32,
    // text (inherited)
    pub color: Rgba,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    /// a factor of the font size
    pub line_height: f32,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    pub ellipsis: bool,
    pub underline: bool,
    pub uppercase: bool,
    pub cursor: u8,
}

pub const CURSOR_DEFAULT: u8 = 0;
pub const CURSOR_POINTER: u8 = 1;
pub const CURSOR_TEXT: u8 = 2;
pub const CURSOR_COL_RESIZE: u8 = 3;
pub const CURSOR_ROW_RESIZE: u8 = 4;
pub const CURSOR_MOVE: u8 = 5;
pub const CURSOR_NOT_ALLOWED: u8 = 6;

impl Default for CStyle {
    fn default() -> Self {
        CStyle {
            display_none: false,
            block: false,
            row: false,
            wrap: false,
            justify: Align::Normal,
            align_items: Align::Normal,
            align_self: Align::Normal,
            align_content: Align::Normal,
            row_gap: 0.0,
            col_gap: 0.0,
            grow: 0.0,
            shrink: 1.0,
            basis: Len::Auto,
            width: Len::Auto,
            height: Len::Auto,
            min_w: Len::Auto,
            min_h: Len::Auto,
            max_w: Len::Auto,
            max_h: Len::Auto,
            padding: [Len::Px(0.0); 4],
            margin: [Len::Px(0.0); 4],
            border_w: [0.0; 4],
            border_c: [Rgba::TRANSPARENT; 4],
            pos: Pos::Relative,
            inset: [Len::Auto; 4],
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            z: 0,
            background: Rgba::TRANSPARENT,
            radius: 0.0,
            opacity: 1.0,
            shadow: None,
            transition_ms: 0.0,
            color: Rgba::rgb(0x1f, 0x23, 0x28),
            font_size: 15.0,
            bold: false,
            italic: false,
            mono: false,
            line_height: 1.35,
            text_align: TextAlign::Left,
            white_space: WhiteSpace::Normal,
            ellipsis: false,
            underline: false,
            uppercase: false,
            cursor: CURSOR_DEFAULT,
        }
    }
}

impl CStyle {
    /// A child's starting point: inherited text properties, everything else initial.
    pub fn inherit(&self) -> CStyle {
        CStyle {
            color: self.color,
            font_size: self.font_size,
            bold: self.bold,
            italic: self.italic,
            mono: self.mono,
            line_height: self.line_height,
            text_align: self.text_align,
            white_space: self.white_space,
            uppercase: self.uppercase,
            cursor: self.cursor,
            ..CStyle::default()
        }
    }
    pub fn scrolls_y(&self) -> bool {
        self.overflow_y == Overflow::Auto
    }
    pub fn scrolls_x(&self) -> bool {
        self.overflow_x == Overflow::Auto
    }
    pub fn clips(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }
}

/// One parsed declaration.
#[derive(Clone, Debug)]
pub enum Decl {
    Display(bool, bool), // none, block
    Row(bool),
    Wrap(bool),
    Justify(Align),
    AlignItems(Align),
    AlignSelf(Align),
    AlignContent(Align),
    RowGap(f32),
    ColGap(f32),
    Grow(f32),
    Shrink(f32),
    Basis(Len),
    Width(Len),
    Height(Len),
    MinW(Len),
    MinH(Len),
    MaxW(Len),
    MaxH(Len),
    Padding(usize, Len),
    Margin(usize, Len),
    BorderW(usize, f32),
    BorderC(usize, Rgba),
    Pos(Pos),
    Inset(usize, Len),
    OverflowX(Overflow),
    OverflowY(Overflow),
    Z(i32),
    Background(Rgba),
    Radius(f32),
    Opacity(f32),
    Shadow(Option<Shadow>),
    Transition(f32),
    Color(Rgba),
    FontSize(f32),
    Bold(bool),
    Italic(bool),
    Mono(bool),
    LineHeight(f32),
    TextAlign(TextAlign),
    WhiteSpace(WhiteSpace),
    Ellipsis(bool),
    Underline(bool),
    Uppercase(bool),
    Cursor(u8),
}

pub fn apply(s: &mut CStyle, d: &Decl) {
    match *d {
        Decl::Display(none, block) => {
            s.display_none = none;
            s.block = block;
        }
        Decl::Row(r) => s.row = r,
        Decl::Wrap(w) => s.wrap = w,
        Decl::Justify(a) => s.justify = a,
        Decl::AlignItems(a) => s.align_items = a,
        Decl::AlignSelf(a) => s.align_self = a,
        Decl::AlignContent(a) => s.align_content = a,
        Decl::RowGap(v) => s.row_gap = v,
        Decl::ColGap(v) => s.col_gap = v,
        Decl::Grow(v) => s.grow = v,
        Decl::Shrink(v) => s.shrink = v,
        Decl::Basis(v) => s.basis = v,
        Decl::Width(v) => s.width = v,
        Decl::Height(v) => s.height = v,
        Decl::MinW(v) => s.min_w = v,
        Decl::MinH(v) => s.min_h = v,
        Decl::MaxW(v) => s.max_w = v,
        Decl::MaxH(v) => s.max_h = v,
        Decl::Padding(i, v) => s.padding[i] = v,
        Decl::Margin(i, v) => s.margin[i] = v,
        Decl::BorderW(i, v) => s.border_w[i] = v,
        Decl::BorderC(i, c) => s.border_c[i] = c,
        Decl::Pos(p) => s.pos = p,
        Decl::Inset(i, v) => s.inset[i] = v,
        Decl::OverflowX(o) => s.overflow_x = o,
        Decl::OverflowY(o) => s.overflow_y = o,
        Decl::Z(z) => s.z = z,
        Decl::Background(c) => s.background = c,
        Decl::Radius(r) => s.radius = r,
        Decl::Opacity(o) => s.opacity = o,
        Decl::Shadow(sh) => s.shadow = sh,
        Decl::Transition(t) => s.transition_ms = t,
        Decl::Color(c) => s.color = c,
        Decl::FontSize(v) => s.font_size = v,
        Decl::Bold(b) => s.bold = b,
        Decl::Italic(b) => s.italic = b,
        Decl::Mono(b) => s.mono = b,
        Decl::LineHeight(v) => s.line_height = v,
        Decl::TextAlign(a) => s.text_align = a,
        Decl::WhiteSpace(w) => s.white_space = w,
        Decl::Ellipsis(b) => s.ellipsis = b,
        Decl::Underline(b) => s.underline = b,
        Decl::Uppercase(b) => s.uppercase = b,
        Decl::Cursor(c) => s.cursor = c,
    }
}

// ---------------------------------------------------------------- parsing

fn num(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok()
}

pub fn parse_len(s: &str) -> Option<Len> {
    let s = s.trim();
    if s == "auto" {
        return Some(Len::Auto);
    }
    if let Some(p) = s.strip_suffix("px") {
        return num(p).map(Len::Px);
    }
    if let Some(p) = s.strip_suffix('%') {
        return num(p).map(Len::Pct);
    }
    if let Some(p) = s.strip_suffix("vh").or_else(|| s.strip_suffix("vw")) {
        // only used for the root (fills the window anyway)
        return num(p).map(Len::Pct);
    }
    num(s).map(Len::Px)
}

fn px(s: &str) -> Option<f32> {
    match parse_len(s)? {
        Len::Px(v) => Some(v),
        _ => None,
    }
}

fn hexval(s: &str) -> Option<u32> {
    u32::from_str_radix(s, 16).ok()
}

pub fn parse_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let v = hexval(h)?;
        return Some(match h.len() {
            3 => Rgba::rgb((((v >> 8) & 15) * 17) as u8, (((v >> 4) & 15) * 17) as u8, ((v & 15) * 17) as u8),
            6 => Rgba::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8),
            8 => Rgba::rgb((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8).with_alpha((v & 255) as f32 / 255.0),
            _ => return None,
        });
    }
    if let Some(body) = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb(")) {
        let body = body.trim_end_matches(')');
        let parts: Vec<f32> = body.split(',').filter_map(num).collect();
        if parts.len() >= 3 {
            let a = if parts.len() > 3 { parts[3] } else { 1.0 };
            return Some(Rgba { r: parts[0] / 255.0, g: parts[1] / 255.0, b: parts[2] / 255.0, a });
        }
        return None;
    }
    Some(match s {
        "transparent" | "none" => Rgba::TRANSPARENT,
        "white" => Rgba::rgb(255, 255, 255),
        "black" => Rgba::rgb(0, 0, 0),
        "red" => Rgba::rgb(255, 0, 0),
        "green" => Rgba::rgb(0, 128, 0),
        "blue" => Rgba::rgb(0, 0, 255),
        "gray" | "grey" => Rgba::rgb(128, 128, 128),
        _ => return None,
    })
}

fn align(s: &str) -> Align {
    match s.trim() {
        "flex-start" | "start" | "left" | "top" => Align::Start,
        "flex-end" | "end" | "right" | "bottom" => Align::End,
        "center" => Align::Center,
        "stretch" => Align::Stretch,
        "baseline" => Align::Baseline,
        "space-between" => Align::Between,
        "space-around" => Align::Around,
        "space-evenly" => Align::Evenly,
        _ => Align::Normal,
    }
}

fn overflow(s: &str) -> Overflow {
    match s.trim() {
        "hidden" | "clip" => Overflow::Hidden,
        "auto" | "scroll" => Overflow::Auto,
        _ => Overflow::Visible,
    }
}

/// Split by spaces outside parentheses.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if let Some(st) = start.take() {
                out.push(&s[st..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// top/right/bottom/left from the 1-4 value CSS shorthand.
fn sides<T: Copy>(vals: &[T]) -> Option<[T; 4]> {
    Some(match vals.len() {
        1 => [vals[0]; 4],
        2 => [vals[0], vals[1], vals[0], vals[1]],
        3 => [vals[0], vals[1], vals[2], vals[1]],
        4 => [vals[0], vals[1], vals[2], vals[3]],
        _ => return None,
    })
}

fn border(v: &str) -> (f32, Option<Rgba>) {
    let mut w = 0.0;
    let mut c = None;
    for t in words(v) {
        if let Some(x) = px(t) {
            w = x;
        } else if let Some(col) = parse_color(t) {
            c = Some(col);
        } else if t == "none" {
            w = 0.0;
        }
    }
    (w, c)
}

fn side_index(s: &str) -> Option<usize> {
    Some(match s {
        "top" => 0,
        "right" => 1,
        "bottom" => 2,
        "left" => 3,
        _ => return None,
    })
}

/// Parse "a:b;c:d" into declarations (unknown properties are ignored).
pub fn parse_decls(text: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    for part in text.split(';') {
        let Some((k, v)) = part.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().trim_end_matches("!important").trim();
        parse_one(&k, v, &mut out);
    }
    out
}

fn parse_one(k: &str, v: &str, out: &mut Vec<Decl>) {
    match k {
        "display" => out.push(Decl::Display(v == "none", v == "block" || v == "inline" || v == "inline-block")),
        "flex-direction" => out.push(Decl::Row(v.starts_with("row"))),
        "flex-wrap" => out.push(Decl::Wrap(v == "wrap")),
        "justify-content" => out.push(Decl::Justify(align(v))),
        "align-items" => out.push(Decl::AlignItems(align(v))),
        "align-self" => out.push(Decl::AlignSelf(align(v))),
        "align-content" => out.push(Decl::AlignContent(align(v))),
        "gap" => {
            let ws = words(v);
            if let Some(a) = ws.first().and_then(|w| px(w)) {
                let b = ws.get(1).and_then(|w| px(w)).unwrap_or(a);
                out.push(Decl::RowGap(a));
                out.push(Decl::ColGap(b));
            }
        }
        "row-gap" => {
            if let Some(a) = px(v) {
                out.push(Decl::RowGap(a))
            }
        }
        "column-gap" => {
            if let Some(a) = px(v) {
                out.push(Decl::ColGap(a))
            }
        }
        "flex-grow" => {
            if let Some(a) = num(v) {
                out.push(Decl::Grow(a))
            }
        }
        "flex-shrink" => {
            if let Some(a) = num(v) {
                out.push(Decl::Shrink(a))
            }
        }
        "flex-basis" => {
            if let Some(l) = parse_len(v) {
                out.push(Decl::Basis(l))
            }
        }
        "flex" => {
            let ws = words(v);
            if ws.len() == 1 && v == "none" {
                out.push(Decl::Grow(0.0));
                out.push(Decl::Shrink(0.0));
            } else {
                if let Some(g) = ws.first().and_then(|w| num(w)) {
                    out.push(Decl::Grow(g));
                    out.push(Decl::Shrink(1.0));
                    out.push(Decl::Basis(Len::Px(0.0)));
                }
                if let Some(s) = ws.get(1).and_then(|w| num(w)) {
                    out.push(Decl::Shrink(s));
                }
                if let Some(b) = ws.get(2).and_then(|w| parse_len(w)) {
                    out.push(Decl::Basis(b));
                }
            }
        }
        "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height" => {
            let l = if v == "none" { Some(Len::Auto) } else { parse_len(v) };
            if let Some(l) = l {
                out.push(match k {
                    "width" => Decl::Width(l),
                    "height" => Decl::Height(l),
                    "min-width" => Decl::MinW(l),
                    "min-height" => Decl::MinH(l),
                    "max-width" => Decl::MaxW(l),
                    _ => Decl::MaxH(l),
                });
            }
        }
        "padding" | "margin" => {
            let vals: Vec<Len> = words(v).into_iter().filter_map(parse_len).collect();
            if let Some(s4) = sides(&vals) {
                for (i, l) in s4.iter().enumerate() {
                    out.push(if k == "padding" { Decl::Padding(i, *l) } else { Decl::Margin(i, *l) });
                }
            }
        }
        "border" => {
            let (w, c) = border(v);
            for i in 0..4 {
                out.push(Decl::BorderW(i, w));
                if let Some(c) = c {
                    out.push(Decl::BorderC(i, c));
                }
            }
        }
        "border-color" => {
            if let Some(c) = parse_color(v) {
                for i in 0..4 {
                    out.push(Decl::BorderC(i, c));
                }
            }
        }
        "border-width" => {
            if let Some(w) = px(v) {
                for i in 0..4 {
                    out.push(Decl::BorderW(i, w));
                }
            }
        }
        "border-radius" => {
            if let Some(r) = words(v).first().and_then(|w| px(w)) {
                out.push(Decl::Radius(r))
            }
        }
        "position" => out.push(Decl::Pos(match v {
            "absolute" => Pos::Absolute,
            "fixed" => Pos::Fixed,
            _ => Pos::Relative,
        })),
        "top" | "right" | "bottom" | "left" => {
            if let (Some(i), Some(l)) = (side_index(k), parse_len(v)) {
                out.push(Decl::Inset(i, l))
            }
        }
        "inset" => {
            if let Some(l) = parse_len(v) {
                for i in 0..4 {
                    out.push(Decl::Inset(i, l));
                }
            }
        }
        "overflow" => {
            let ws = words(v);
            let x = overflow(ws.first().copied().unwrap_or("visible"));
            let y = ws.get(1).map(|w| overflow(w)).unwrap_or(x);
            out.push(Decl::OverflowX(x));
            out.push(Decl::OverflowY(y));
        }
        "overflow-x" => out.push(Decl::OverflowX(overflow(v))),
        "overflow-y" => out.push(Decl::OverflowY(overflow(v))),
        "z-index" => {
            if let Ok(z) = v.parse::<i32>() {
                out.push(Decl::Z(z))
            }
        }
        "background" | "background-color" => {
            if let Some(c) = parse_color(v) {
                out.push(Decl::Background(c))
            }
        }
        "color" => {
            if let Some(c) = parse_color(v) {
                out.push(Decl::Color(c))
            }
        }
        "opacity" => {
            if let Some(o) = num(v) {
                out.push(Decl::Opacity(o.clamp(0.0, 1.0)))
            }
        }
        "box-shadow" => {
            if v == "none" {
                out.push(Decl::Shadow(None));
                return;
            }
            let ws = words(v);
            let mut nums = Vec::new();
            let mut col = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.3 };
            for w in &ws {
                if let Some(c) = parse_color(w) {
                    col = c;
                } else if let Some(x) = px(w) {
                    nums.push(x);
                }
            }
            while nums.len() < 4 {
                nums.push(0.0);
            }
            out.push(Decl::Shadow(Some(Shadow { dx: nums[0], dy: nums[1], blur: nums[2], spread: nums[3], color: col })));
        }
        "transition" => {
            let ms = words(v).iter().find_map(|w| {
                if let Some(m) = w.strip_suffix("ms") {
                    num(m)
                } else {
                    w.strip_suffix('s').and_then(num).map(|s| s * 1000.0)
                }
            });
            out.push(Decl::Transition(ms.unwrap_or(0.0)));
        }
        "font-size" => {
            if let Some(p) = px(v) {
                out.push(Decl::FontSize(p))
            }
        }
        "font-weight" => out.push(Decl::Bold(v == "bold" || v.parse::<i32>().map(|w| w >= 600).unwrap_or(false))),
        "font-style" => out.push(Decl::Italic(v == "italic")),
        "font-family" => out.push(Decl::Mono(v.to_ascii_lowercase().contains("mono"))),
        "line-height" => {
            if let Some(p) = v.strip_suffix("px").and_then(num) {
                out.push(Decl::LineHeight(-p)) // negative = absolute pixels
            } else if let Some(f) = num(v) {
                out.push(Decl::LineHeight(f))
            }
        }
        "text-align" => out.push(Decl::TextAlign(match v {
            "center" => TextAlign::Center,
            "right" | "end" => TextAlign::Right,
            _ => TextAlign::Left,
        })),
        "white-space" => out.push(Decl::WhiteSpace(match v {
            "nowrap" | "pre" => WhiteSpace::NoWrap,
            "pre-wrap" | "pre-line" | "break-spaces" => WhiteSpace::PreWrap,
            _ => WhiteSpace::Normal,
        })),
        "text-overflow" => out.push(Decl::Ellipsis(v == "ellipsis")),
        "text-decoration" => out.push(Decl::Underline(v.contains("underline"))),
        "text-transform" => out.push(Decl::Uppercase(v == "uppercase")),
        "cursor" => out.push(Decl::Cursor(match v {
            "pointer" => CURSOR_POINTER,
            "text" => CURSOR_TEXT,
            "col-resize" | "ew-resize" => CURSOR_COL_RESIZE,
            "row-resize" | "ns-resize" => CURSOR_ROW_RESIZE,
            "move" | "grab" => CURSOR_MOVE,
            "not-allowed" => CURSOR_NOT_ALLOWED,
            _ => CURSOR_DEFAULT,
        })),
        _ => {
            if let Some(side) = k.strip_prefix("border-") {
                // border-top / border-top-width / border-top-color
                let (s, rest) = side.split_once('-').unwrap_or((side, ""));
                if let Some(i) = side_index(s) {
                    match rest {
                        "" => {
                            let (w, c) = border(v);
                            out.push(Decl::BorderW(i, w));
                            if let Some(c) = c {
                                out.push(Decl::BorderC(i, c));
                            }
                        }
                        "width" => {
                            if let Some(w) = px(v) {
                                out.push(Decl::BorderW(i, w))
                            }
                        }
                        "color" => {
                            if let Some(c) = parse_color(v) {
                                out.push(Decl::BorderC(i, c))
                            }
                        }
                        _ => {}
                    }
                }
            } else if let Some(side) = k.strip_prefix("padding-").and_then(side_index) {
                if let Some(l) = parse_len(v) {
                    out.push(Decl::Padding(side, l))
                }
            } else if let Some(side) = k.strip_prefix("margin-").and_then(side_index) {
                if let Some(l) = parse_len(v) {
                    out.push(Decl::Margin(side, l))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_common_declarations() {
        let mut s = CStyle::default();
        for d in parse_decls("padding:7px 14px;border:1px solid #d0d5dd;flex-direction:row;gap:8px;background:rgba(0,0,0,0.5);border-radius:6px;margin-left:auto;font-weight:700") {
            apply(&mut s, &d);
        }
        assert_eq!(s.padding, [Len::Px(7.0), Len::Px(14.0), Len::Px(7.0), Len::Px(14.0)]);
        assert_eq!(s.border_w, [1.0; 4]);
        assert!(s.row && s.bold);
        assert_eq!(s.col_gap, 8.0);
        assert_eq!(s.background.a, 0.5);
        assert_eq!(s.margin[3], Len::Auto);
        assert_eq!(parse_color("#fff"), Some(Rgba::rgb(255, 255, 255)));
    }
}
