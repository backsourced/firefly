//! Fonts and text layout for the component UI: DejaVu Sans (regular, bold) and DejaVu Sans
//! Mono, embedded as subsets (see rt/assets/DejaVuSans-LICENSE.txt), rasterised with fontdue.
//! Layout wraps at spaces (long words break anywhere), honours `\n`, and maps between
//! character indices and positions for carets and selections.

use super::css::WhiteSpace;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

static REGULAR: &[u8] = include_bytes!("../../assets/DejaVuSans-subset.ttf");
static BOLD: &[u8] = include_bytes!("../../assets/DejaVuSans-Bold-subset.ttf");
static MONO: &[u8] = include_bytes!("../../assets/DejaVuSansMono-subset.ttf");

pub const F_REGULAR: u8 = 0;
pub const F_BOLD: u8 = 1;
pub const F_MONO: u8 = 2;

fn fonts() -> &'static [fontdue::Font; 3] {
    static F: OnceLock<[fontdue::Font; 3]> = OnceLock::new();
    F.get_or_init(|| {
        let load = |b: &[u8]| fontdue::Font::from_bytes(b, fontdue::FontSettings::default()).expect("embedded font");
        [load(REGULAR), load(BOLD), load(MONO)]
    })
}

pub fn font_of(bold: bool, mono: bool) -> u8 {
    if mono {
        F_MONO
    } else if bold {
        F_BOLD
    } else {
        F_REGULAR
    }
}

/// Which font really has the glyph (bold/mono subsets fall back to regular).
fn pick(font: u8, c: char) -> u8 {
    let f = &fonts()[font as usize];
    if font != F_REGULAR && f.lookup_glyph_index(c) == 0 {
        F_REGULAR
    } else {
        font
    }
}

pub struct Glyph {
    pub xmin: i32,
    pub ymin: i32,
    pub w: usize,
    pub h: usize,
    pub advance: f32,
    pub bitmap: Vec<u8>,
}

thread_local! {
    static GLYPHS: RefCell<HashMap<(u8, char, u32), Rc<Glyph>>> = RefCell::new(HashMap::new());
    static ADV: RefCell<HashMap<(u8, char, u32), f32>> = RefCell::new(HashMap::new());
}

/// A rasterised glyph at `px` pixels (cached).
pub fn glyph(font: u8, c: char, px: f32) -> Rc<Glyph> {
    let font = pick(font, c);
    let key = (font, c, (px * 4.0).round() as u32);
    GLYPHS.with(|g| {
        let mut g = g.borrow_mut();
        if g.len() > 8192 {
            g.clear();
        }
        g.entry(key)
            .or_insert_with(|| {
                let (m, bitmap) = fonts()[font as usize].rasterize(c, px);
                Rc::new(Glyph { xmin: m.xmin, ymin: m.ymin, w: m.width, h: m.height, advance: m.advance_width, bitmap })
            })
            .clone()
    })
}

/// Horizontal advance of a character (cached, no rasterising).
pub fn advance(font: u8, c: char, px: f32) -> f32 {
    if c == '\n' {
        return 0.0;
    }
    let font = pick(font, c);
    let key = (font, c, (px * 4.0).round() as u32);
    ADV.with(|a| {
        let mut a = a.borrow_mut();
        if let Some(v) = a.get(&key) {
            return *v;
        }
        let v = fonts()[font as usize].metrics(c, px).advance_width;
        a.insert(key, v);
        v
    })
}

/// (ascent, descent) in pixels (descent negative).
pub fn vmetrics(font: u8, px: f32) -> (f32, f32) {
    fonts()[font as usize].horizontal_line_metrics(px).map(|m| (m.ascent, m.descent)).unwrap_or((px * 0.8, -px * 0.2))
}

/// Line height in pixels for a CSS line-height (factor, or -pixels).
pub fn line_px(size: f32, lh: f32) -> f32 {
    if lh < 0.0 {
        -lh
    } else {
        (size * lh).round().max(1.0)
    }
}

/// Distance from the top of a line box to the baseline (CSS half-leading).
pub fn baseline(font: u8, size: f32, line_h: f32) -> f32 {
    let (a, d) = vmetrics(font, size);
    ((line_h - (a - d)) / 2.0 + a).round()
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    /// character range [start, end); `end` excludes a trailing line break
    pub start: usize,
    pub end: usize,
    pub width: f32,
}

#[derive(Clone, Debug, Default)]
pub struct TextLayout {
    pub chars: Vec<char>,
    /// x of each character's left edge within its line
    pub xs: Vec<f32>,
    pub adv: Vec<f32>,
    pub lines: Vec<Line>,
    pub width: f32,
    pub height: f32,
    pub line_h: f32,
    pub font: u8,
    pub size: f32,
}

/// Collapse runs of white space (CSS `white-space: normal`).
pub fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut sp = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !sp {
                out.push(' ');
            }
            sp = true;
        } else {
            out.push(c);
            sp = false;
        }
    }
    out
}

/// Lay out `text` in lines of at most `max_w` pixels (None: no wrapping except `\n`).
pub fn layout(text: &str, font: u8, size: f32, line_h: f32, max_w: Option<f32>, ws: WhiteSpace) -> TextLayout {
    let owned;
    let text = if ws == WhiteSpace::Normal {
        owned = collapse(text);
        owned.as_str()
    } else {
        text
    };
    let chars: Vec<char> = text.chars().collect();
    let adv: Vec<f32> = chars.iter().map(|&c| advance(font, c, size)).collect();
    let mut xs = vec![0.0; chars.len()];
    let mut lines = Vec::new();
    let wrap = ws != WhiteSpace::NoWrap;
    let limit = if wrap { max_w.map(|m| m + 0.01) } else { None };
    let mut start = 0;
    let mut x = 0.0f32;
    let mut last_break: Option<usize> = None; // index after a space
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            lines.push(Line { start, end: i, width: x });
            start = i + 1;
            x = 0.0;
            last_break = None;
            i += 1;
            continue;
        }
        let w = adv[i];
        if let Some(lim) = limit {
            if x + w > lim && c != ' ' && i > start {
                // wrap: at the last space if any, else here (overflow-wrap: anywhere)
                let brk = last_break.filter(|b| *b > start).unwrap_or(i);
                let mut end = brk;
                while end > start && chars[end - 1] == ' ' {
                    end -= 1;
                }
                let lw = if end > start { xs[end - 1] + adv[end - 1] } else { 0.0 };
                lines.push(Line { start, end, width: lw });
                start = brk;
                // re-measure the carried-over part
                x = 0.0;
                for j in start..i {
                    xs[j] = x;
                    x += adv[j];
                }
                last_break = None;
                continue;
            }
        }
        xs[i] = x;
        x += w;
        if c == ' ' {
            last_break = Some(i + 1);
        }
        i += 1;
    }
    // trailing spaces hang
    let mut end = chars.len();
    let mut width = x;
    while end > start && chars[end - 1] == ' ' && wrap {
        end -= 1;
        width = if end > start { xs[end - 1] + adv[end - 1] } else { 0.0 };
    }
    let _ = end;
    lines.push(Line { start, end: chars.len(), width });
    let maxw = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
    let n = lines.len() as f32;
    TextLayout { chars, xs, adv, lines, width: maxw.ceil(), height: n * line_h, line_h, font, size }
}

impl TextLayout {
    /// Line containing character index `i` (a caret position).
    pub fn line_of(&self, i: usize) -> usize {
        for (k, l) in self.lines.iter().enumerate() {
            let next = self.lines.get(k + 1).map(|n| n.start).unwrap_or(usize::MAX);
            if i >= l.start && i < next && (i <= l.end || k + 1 == self.lines.len()) {
                return k;
            }
            if i >= l.start && i <= l.end && next > i {
                return k;
            }
        }
        self.lines.len().saturating_sub(1)
    }
    /// x of the caret before character `i` within its line.
    pub fn caret_x(&self, i: usize) -> f32 {
        let k = self.line_of(i);
        let l = &self.lines[k];
        if i <= l.start || self.chars.is_empty() {
            return 0.0;
        }
        let j = i.min(self.chars.len());
        if j > l.start && j - 1 < self.xs.len() {
            self.xs[j - 1] + self.adv[j - 1]
        } else {
            0.0
        }
    }
    /// Caret index nearest to (x, y) relative to the text's top-left.
    pub fn index_at(&self, x: f32, y: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let k = ((y / self.line_h).floor().max(0.0) as usize).min(self.lines.len() - 1);
        self.index_in_line(k, x)
    }
    pub fn index_in_line(&self, k: usize, x: f32) -> usize {
        let l = &self.lines[k];
        let mut best = l.start;
        for i in l.start..l.end.min(self.chars.len()) {
            if x > self.xs[i] + self.adv[i] / 2.0 {
                best = i + 1;
            }
        }
        best
    }
}

/// Width of a single line of text.
pub fn measure(s: &str, font: u8, size: f32) -> f32 {
    s.chars().map(|c| advance(font, c, size)).sum()
}

/// Shorten `s` to fit `max_w` with a trailing ellipsis.
pub fn ellipsize(s: &str, font: u8, size: f32, max_w: f32) -> String {
    if measure(s, font, size) <= max_w + 0.5 {
        return s.to_string();
    }
    let ell = advance(font, '…', size);
    let mut w = 0.0;
    let mut out = String::new();
    for c in s.chars() {
        let a = advance(font, c, size);
        if w + a + ell > max_w {
            break;
        }
        w += a;
        out.push(c);
    }
    out.push('…');
    out
}
