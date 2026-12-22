//! Painting: the laid-out tree becomes a display list (`DItem`s in logical pixels), which is
//! drawn by the GPU renderer (gpu.rs) or by the software rasteriser below (snapshots, and
//! windows when no GPU adapter is available). The same pass records hit-test boxes in paint
//! order, so the topmost element under the pointer is the last box containing it.

use super::css::{Pos, Rgba, TextAlign};
use super::dom::{Kind, Node, Rect, Tree};
use super::layout::{node_font, shown_text, text_layout};
use super::text;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub enum Item {
    Rect { r: Rect, radius: f32, color: Rgba },
    Ring { r: Rect, radius: f32, width: f32, color: Rgba },
    Shadow { r: Rect, radius: f32, blur: f32, color: Rgba },
    /// glyphs at (x, baseline) positions
    Text { font: u8, size: f32, color: Rgba, glyphs: Vec<(char, f32, f32)> },
    Image { r: Rect, src: String, alpha: f32 },
    Line { x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Rgba },
    Circle { cx: f32, cy: f32, r: f32, width: f32, color: Rgba },
    Poly { pts: Vec<(f32, f32)>, color: Rgba },
}

#[derive(Clone, Debug)]
pub struct DItem {
    pub clip: Rect,
    pub item: Item,
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub id: u32,
    pub r: Rect,
}

pub struct Img {
    pub w: u32,
    pub h: u32,
    /// RGBA8, straight alpha
    pub px: Vec<u8>,
    pub version: u32,
}

thread_local! {
    static IMAGES: RefCell<HashMap<String, Option<Rc<Img>>>> = RefCell::new(HashMap::new());
}

/// Load (once) an image file; None when it cannot be read.
pub fn image(src: &str) -> Option<Rc<Img>> {
    if src.is_empty() {
        return None;
    }
    IMAGES.with(|m| {
        m.borrow_mut()
            .entry(src.to_string())
            .or_insert_with(|| {
                let path = src.strip_prefix("file://").unwrap_or(src).trim_start_matches('/');
                let candidates = [src.to_string(), path.to_string(), format!("public/{path}")];
                for c in candidates {
                    if let Ok(i) = image::open(&c) {
                        let i = i.to_rgba8();
                        return Some(Rc::new(Img { w: i.width(), h: i.height(), px: i.into_raw(), version: 1 }));
                    }
                }
                None
            })
            .clone()
    })
}

pub fn image_size(src: &str) -> Option<(f32, f32)> {
    image(src).map(|i| (i.w as f32, i.h as f32))
}

pub struct Paint<'a> {
    pub tree: &'a Tree,
    pub text_boxes: &'a HashMap<u32, Rect>,
    pub focus: u32,
    pub caret_on: bool,
    pub items: Vec<DItem>,
    pub hits: Vec<Hit>,
    pub win: Rect,
    deferred: Vec<(i32, u32, Rect, f32)>,
}

fn alpha(c: Rgba, o: f32) -> Rgba {
    c.with_alpha(o)
}

impl<'a> Paint<'a> {
    pub fn new(tree: &'a Tree, text_boxes: &'a HashMap<u32, Rect>, focus: u32, caret_on: bool, w: f32, h: f32) -> Paint<'a> {
        Paint { tree, text_boxes, focus, caret_on, items: Vec::new(), hits: Vec::new(), win: Rect::new(0.0, 0.0, w, h), deferred: Vec::new() }
    }

    fn push(&mut self, clip: Rect, item: Item) {
        if clip.w > 0.0 && clip.h > 0.0 {
            self.items.push(DItem { clip, item });
        }
    }

    pub fn window(&mut self, root: u32, bg: Rgba) {
        self.push(self.win, Item::Rect { r: self.win, radius: 0.0, color: bg });
        self.node(root, self.win, 1.0, true);
        while !self.deferred.is_empty() {
            let mut d = std::mem::take(&mut self.deferred);
            d.sort_by_key(|x| x.0);
            for (_, id, clip, op) in d {
                self.node(id, clip, op, true);
            }
        }
    }

    fn node(&mut self, id: u32, clip: Rect, opacity: f32, top: bool) {
        let Some(n) = self.tree.nodes.get(&id) else { return };
        if !n.visible || n.style.display_none {
            return;
        }
        let s = &n.style;
        if !top && (s.pos == Pos::Fixed || (s.pos == Pos::Absolute && s.z > 0)) {
            let c = if s.pos == Pos::Fixed { self.win } else { clip };
            self.deferred.push((s.z, id, c, opacity));
            return;
        }
        let op = opacity * n.shown_opacity;
        if op <= 0.003 {
            return;
        }
        let r = n.rect;
        let radius = s.radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        if let Some(sh) = s.shadow {
            let sr = Rect::new(r.x + sh.dx - sh.spread, r.y + sh.dy - sh.spread, r.w + 2.0 * sh.spread, r.h + 2.0 * sh.spread);
            self.push(clip, Item::Shadow { r: sr, radius: radius + sh.spread, blur: sh.blur, color: alpha(sh.color, op) });
        }
        if n.shown_bg.visible() {
            self.push(clip, Item::Rect { r, radius, color: alpha(n.shown_bg, op) });
        }
        let bw = s.border_w;
        if bw.iter().any(|w| *w > 0.0) {
            let uniform = bw.iter().all(|w| *w == bw[0]) && s.border_c.iter().all(|c| *c == s.border_c[0]);
            if uniform {
                let c = alpha(n.shown_border, op);
                if c.visible() {
                    self.push(clip, Item::Ring { r, radius, width: bw[0], color: c });
                }
            } else {
                let sides = [
                    Rect::new(r.x, r.y, r.w, bw[0]),
                    Rect::new(r.x + r.w - bw[1], r.y, bw[1], r.h),
                    Rect::new(r.x, r.y + r.h - bw[2], r.w, bw[2]),
                    Rect::new(r.x, r.y, bw[3], r.h),
                ];
                for i in 0..4 {
                    let c = alpha(s.border_c[i], op);
                    if bw[i] > 0.0 && c.visible() {
                        self.push(clip, Item::Rect { r: sides[i], radius: 0.0, color: c });
                    }
                }
            }
        }
        let hr = r.intersect(&clip);
        if hr.w > 0.0 && hr.h > 0.0 {
            self.hits.push(Hit { id, r: hr });
        }
        let color = alpha(n.shown_color, op);
        match n.kind {
            Kind::Input | Kind::TextArea => self.field(n, clip, color, op),
            Kind::Img => {
                let cr = n.content_rect();
                if let Some(img) = image(n.prop("src")) {
                    // object-fit: contain
                    let k = (cr.w / img.w as f32).min(cr.h / img.h as f32);
                    let (w, h) = (img.w as f32 * k, img.h as f32 * k);
                    let ir = Rect::new(cr.x + (cr.w - w) / 2.0, cr.y + (cr.h - h) / 2.0, w, h);
                    self.push(clip, Item::Image { r: ir, src: n.prop("src").to_string(), alpha: op });
                }
            }
            Kind::Canvas => {
                let cr = n.content_rect();
                let cc = clip.intersect(&cr);
                canvas_items(n.prop("draw"), cr.x, cr.y, op, &mut |it| self.push(cc, it));
            }
            _ => {
                if !n.text().is_empty() {
                    let tb = match self.text_boxes.get(&id) {
                        Some(b) => *b,
                        None => n.content_rect(),
                    };
                    self.text(n, tb, clip, color);
                }
            }
        }
        let inner = if s.clips() { clip.intersect(&n.padding_rect()) } else { clip };
        for c in self.tree.ordered_children(id) {
            self.node(c, inner, op, false);
        }
        // scroll bar
        if s.scrolls_y() {
            let pr = n.padding_rect();
            if n.content_h > pr.h + 1.0 {
                let th = (pr.h * pr.h / n.content_h).max(24.0);
                let ty = pr.y + (pr.h - th) * (n.scroll.1 / (n.content_h - pr.h)).clamp(0.0, 1.0);
                let sc = if n.style.color.r + n.style.color.g + n.style.color.b > 1.5 { Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.25 } } else { Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.25 } };
                self.push(clip, Item::Rect { r: Rect::new(pr.x + pr.w - 6.0, ty + 2.0, 4.0, th - 4.0), radius: 2.0, color: alpha(sc, op) });
            }
        }
    }

    fn text(&mut self, n: &Node, tb: Rect, clip: Rect, color: Rgba) {
        let s = &n.style;
        let font = node_font(s);
        let mut l = text_layout(n, Some(tb.w + 0.5));
        if s.ellipsis && l.width > tb.w + 0.5 {
            let short = text::ellipsize(&shown_text(n), font, s.font_size, tb.w);
            l = text::layout(&short, font, s.font_size, l.line_h, None, super::css::WhiteSpace::NoWrap);
        }
        let base = text::baseline(font, s.font_size, l.line_h);
        let mut glyphs = Vec::new();
        for (k, line) in l.lines.iter().enumerate() {
            let dx = match s.text_align {
                TextAlign::Left => 0.0,
                TextAlign::Center => ((tb.w - line.width) / 2.0).max(0.0),
                TextAlign::Right => (tb.w - line.width).max(0.0),
            };
            let y = tb.y + k as f32 * l.line_h + base;
            if y - l.line_h > clip.y + clip.h || y + l.line_h < clip.y {
                continue;
            }
            for i in line.start..line.end.min(l.chars.len()) {
                let c = l.chars[i];
                if c != ' ' {
                    glyphs.push((c, tb.x + dx + l.xs[i], y));
                }
            }
            if s.underline {
                self.push(clip, Item::Rect { r: Rect::new(tb.x + dx, y + 2.0, line.width, 1.0), radius: 0.0, color });
            }
        }
        if !glyphs.is_empty() {
            self.push(clip, Item::Text { font, size: s.font_size, color, glyphs });
        }
    }

    fn field(&mut self, n: &Node, clip: Rect, color: Rgba, op: f32) {
        let s = &n.style;
        let cr = n.content_rect();
        let fc = clip.intersect(&Rect::new(cr.x - 1.0, n.rect.y, cr.w + 2.0, n.rect.h));
        let focused = self.focus == n.id;
        let multi = n.kind == Kind::TextArea;
        let font = node_font(s);
        let lh = text::line_px(s.font_size, s.line_height);
        let base = text::baseline(font, s.font_size, lh);
        let oy = if multi { cr.y - n.scroll.1 } else { cr.y + ((cr.h - lh) / 2.0).round() };
        if n.value().is_empty() {
            let ph = n.prop("placeholder");
            if !ph.is_empty() {
                let mut glyphs = Vec::new();
                let mut x = cr.x;
                for c in ph.chars() {
                    glyphs.push((c, x, oy + base));
                    x += text::advance(font, c, s.font_size);
                }
                self.push(fc, Item::Text { font, size: s.font_size, color: color.with_alpha(0.5), glyphs });
            }
            if focused && self.caret_on {
                self.push(fc, Item::Rect { r: Rect::new(cr.x, oy + 1.0, 1.5, lh - 2.0), radius: 0.0, color });
            }
            return;
        }
        let l = text_layout(n, if multi { Some(cr.w) } else { None });
        let ox = cr.x - if multi { 0.0 } else { n.edit.scroll_x };
        // selection
        if focused && n.edit.caret != n.edit.anchor {
            let (a, b) = (n.edit.caret.min(n.edit.anchor), n.edit.caret.max(n.edit.anchor));
            for (k, line) in l.lines.iter().enumerate() {
                let s0 = a.max(line.start);
                let s1 = b.min(line.end);
                if s0 > s1 || (s0 == s1 && !(b > line.end && a <= line.end)) {
                    continue;
                }
                let x0 = l.caret_x(s0);
                let mut x1 = if s1 > line.start { l.xs[s1 - 1] + l.adv[s1 - 1] } else { 0.0 };
                if b > line.end {
                    x1 += 4.0;
                }
                let sel = Rgba { r: 0.23, g: 0.51, b: 0.96, a: 0.35 * op };
                self.push(fc, Item::Rect { r: Rect::new(ox + x0, oy + k as f32 * lh, (x1 - x0).max(2.0), lh), radius: 0.0, color: sel });
            }
        }
        let mut glyphs = Vec::new();
        for (k, line) in l.lines.iter().enumerate() {
            let y = oy + k as f32 * lh + base;
            if y + lh < fc.y || y - lh > fc.y + fc.h {
                continue;
            }
            for i in line.start..line.end.min(l.chars.len()) {
                if l.chars[i] != ' ' {
                    glyphs.push((l.chars[i], ox + l.xs[i], y));
                }
            }
        }
        self.push(fc, Item::Text { font, size: s.font_size, color, glyphs });
        if focused && self.caret_on {
            let k = l.line_of(n.edit.caret);
            let x = ox + l.caret_x(n.edit.caret);
            self.push(fc, Item::Rect { r: Rect::new(x.round(), oy + k as f32 * lh + 1.0, 1.5, lh - 2.0), radius: 0.0, color });
        }
    }
}

/// Canvas drawing commands (std/components.ffx `Painter`) to display items.
pub fn canvas_items(cmds: &str, ox: f32, oy: f32, op: f32, out: &mut dyn FnMut(Item)) {
    use super::css::parse_color;
    for c in cmds.split('\u{1d}') {
        let f: Vec<&str> = c.split('\u{1c}').collect();
        let n = |i: usize| f.get(i).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        let col = |i: usize| parse_color(f.get(i).copied().unwrap_or("")).unwrap_or(Rgba::TRANSPARENT).with_alpha(op);
        let pts = |i: usize| -> Vec<(f32, f32)> {
            let v: Vec<f32> = f.get(i).copied().unwrap_or("").split(',').filter_map(|s| s.parse().ok()).collect();
            v.chunks(2).filter(|p| p.len() == 2).map(|p| (ox + p[0], oy + p[1])).collect()
        };
        match f[0] {
            "C" => out(Item::Rect { r: Rect::new(ox, oy, 1.0e6, 1.0e6), radius: 0.0, color: col(1) }),
            "R" => out(Item::Rect { r: Rect::new(ox + n(1), oy + n(2), n(3), n(4)), radius: 0.0, color: col(5) }),
            "Q" => out(Item::Rect { r: Rect::new(ox + n(1), oy + n(2), n(3), n(4)), radius: n(5), color: col(6) }),
            "r" => out(Item::Ring { r: Rect::new(ox + n(1), oy + n(2), n(3), n(4)), radius: 0.0, width: n(5), color: col(6) }),
            "L" => out(Item::Line { x1: ox + n(1), y1: oy + n(2), x2: ox + n(3), y2: oy + n(4), width: n(5), color: col(6) }),
            "O" => out(Item::Circle { cx: ox + n(1), cy: oy + n(2), r: n(3), width: 0.0, color: col(4) }),
            "o" => out(Item::Circle { cx: ox + n(1), cy: oy + n(2), r: n(3), width: n(4), color: col(5) }),
            "P" => {
                let p = pts(3);
                let (w, c) = (n(1), col(2));
                for s in p.windows(2) {
                    out(Item::Line { x1: s[0].0, y1: s[0].1, x2: s[1].0, y2: s[1].1, width: w, color: c });
                }
            }
            "G" => out(Item::Poly { pts: pts(2), color: col(1) }),
            "T" => {
                let size = n(3).max(1.0);
                let s = f.get(5).copied().unwrap_or("");
                let lh = text::line_px(size, 1.2);
                let base = text::baseline(text::F_REGULAR, size, lh);
                let mut x = ox + n(1);
                let mut y = oy + n(2) + base;
                let x0 = x;
                let mut glyphs = Vec::new();
                for ch in s.chars() {
                    if ch == '\n' {
                        x = x0;
                        y += lh;
                        continue;
                    }
                    glyphs.push((ch, x, y));
                    x += text::advance(text::F_REGULAR, ch, size);
                }
                out(Item::Text { font: text::F_REGULAR, size, color: col(4), glyphs });
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- software rasteriser

pub struct Raster<'a> {
    pub px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
    pub scale: f32,
}

#[inline]
fn blend(dst: &mut u32, c: Rgba, cov: f32) {
    let a = (c.a * cov).clamp(0.0, 1.0);
    if a <= 0.002 {
        return;
    }
    let d = *dst;
    let mix = |s: f32, sh: u32| -> u32 {
        let t = ((d >> sh) & 255) as f32;
        ((s * 255.0 * a + t * (1.0 - a)) + 0.5).clamp(0.0, 255.0) as u32
    };
    *dst = (mix(c.r, 16) << 16) | (mix(c.g, 8) << 8) | mix(c.b, 0);
}

fn rrect_sd(px: f32, py: f32, r: &Rect, rad: f32) -> f32 {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let rad = rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let qx = (px - cx).abs() - (r.w / 2.0 - rad);
    let qy = (py - cy).abs() - (r.h / 2.0 - rad);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
}

fn seg_dist(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((px - x1) * dx + (py - y1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (x1 + t * dx - px, y1 + t * dy - py);
    (qx * qx + qy * qy).sqrt()
}

impl<'a> Raster<'a> {
    fn bounds(&self, clip: &Rect, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(usize, usize, usize, usize)> {
        let bx0 = x0.max(clip.x).max(0.0).floor() as i64;
        let by0 = y0.max(clip.y).max(0.0).floor() as i64;
        let bx1 = x1.min(clip.x + clip.w).min(self.w as f32).ceil() as i64;
        let by1 = y1.min(clip.y + clip.h).min(self.h as f32).ceil() as i64;
        if bx1 <= bx0 || by1 <= by0 {
            return None;
        }
        Some((bx0 as usize, by0 as usize, bx1 as usize, by1 as usize))
    }

    fn shade(&mut self, clip: &Rect, b: (f32, f32, f32, f32), c: Rgba, cov: impl Fn(f32, f32) -> f32) {
        let Some((x0, y0, x1, y1)) = self.bounds(clip, b.0, b.1, b.2, b.3) else { return };
        // pixels only partly inside the clip get partial coverage (no hard seams at fractions)
        for y in y0..y1 {
            let row = y * self.w;
            for x in x0..x1 {
                let a = cov(x as f32 + 0.5, y as f32 + 0.5);
                if a > 0.0 {
                    blend(&mut self.px[row + x], c, a.min(1.0));
                }
            }
        }
    }

    pub fn draw(&mut self, d: &DItem) {
        let s = self.scale;
        let sr = |r: &Rect| Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let clip = sr(&d.clip);
        let clip = Rect::new(clip.x.round(), clip.y.round(), clip.w.round(), clip.h.round());
        match &d.item {
            Item::Rect { r, radius, color } => {
                let r = sr(r);
                let rad = radius * s;
                if rad <= 0.0 {
                    // pixel-aligned fill with fractional edges
                    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
                    self.shade(&clip, (x0, y0, x1, y1), *color, |x, y| {
                        let cx = (x1.min(x + 0.5) - x0.max(x - 0.5)).clamp(0.0, 1.0);
                        let cy = (y1.min(y + 0.5) - y0.max(y - 0.5)).clamp(0.0, 1.0);
                        cx * cy
                    });
                } else {
                    self.shade(&clip, (r.x, r.y, r.x + r.w, r.y + r.h), *color, |x, y| 0.5 - rrect_sd(x, y, &r, rad));
                }
            }
            Item::Ring { r, radius, width, color } => {
                let r = sr(r);
                let rad = radius * s;
                let w = (width * s).max(1.0);
                let inner = Rect::new(r.x + w, r.y + w, r.w - 2.0 * w, r.h - 2.0 * w);
                let irad = (rad - w).max(0.0);
                self.shade(&clip, (r.x, r.y, r.x + r.w, r.y + r.h), *color, |x, y| {
                    let o = (0.5 - rrect_sd(x, y, &r, rad)).clamp(0.0, 1.0);
                    let i = (0.5 - rrect_sd(x, y, &inner, irad)).clamp(0.0, 1.0);
                    o - i
                });
            }
            Item::Shadow { r, radius, blur, color } => {
                let r = sr(r);
                let rad = radius * s;
                let b = (blur * s).max(0.5);
                self.shade(&clip, (r.x - b, r.y - b, r.x + r.w + b, r.y + r.h + b), *color, |x, y| {
                    let d = rrect_sd(x, y, &r, rad);
                    let t = ((d + b / 2.0) / b).clamp(0.0, 1.0);
                    1.0 - t * t * (3.0 - 2.0 * t)
                });
            }
            Item::Line { x1, y1, x2, y2, width, color } => {
                let (x1, y1, x2, y2) = (x1 * s, y1 * s, x2 * s, y2 * s);
                let hw = (width * s).max(1.0) / 2.0;
                let m = hw + 1.0;
                self.shade(&clip, (x1.min(x2) - m, y1.min(y2) - m, x1.max(x2) + m, y1.max(y2) + m), *color, |x, y| hw + 0.5 - seg_dist(x, y, x1, y1, x2, y2));
            }
            Item::Circle { cx, cy, r, width, color } => {
                let (cx, cy, r) = (cx * s, cy * s, r * s);
                let hw = (width * s).max(1.0) / 2.0;
                let m = r + hw + 1.0;
                let fill = *width <= 0.0;
                self.shade(&clip, (cx - m, cy - m, cx + m, cy + m), *color, |x, y| {
                    let d = (x - cx).hypot(y - cy);
                    if fill {
                        r + 0.5 - d
                    } else {
                        hw + 0.5 - (d - r).abs()
                    }
                });
            }
            Item::Poly { pts, color } => {
                if pts.len() < 3 {
                    return;
                }
                let p: Vec<(f32, f32)> = pts.iter().map(|(x, y)| (x * s, y * s)).collect();
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for (x, y) in &p {
                    x0 = x0.min(*x);
                    y0 = y0.min(*y);
                    x1 = x1.max(*x);
                    y1 = y1.max(*y);
                }
                let Some((bx0, by0, bx1, by1)) = self.bounds(&clip, x0, y0, x1 + 1.0, y1 + 1.0) else { return };
                // 4x4 supersampled even-odd fill
                for py in by0..by1 {
                    let mut cov = vec![0u8; bx1 - bx0];
                    for sy in 0..4 {
                        let yy = py as f32 + (sy as f32 + 0.5) / 4.0;
                        let mut xs: Vec<f32> = Vec::new();
                        for i in 0..p.len() {
                            let (a, b) = (p[i], p[(i + 1) % p.len()]);
                            if (a.1 <= yy) != (b.1 <= yy) {
                                xs.push(a.0 + (yy - a.1) / (b.1 - a.1) * (b.0 - a.0));
                            }
                        }
                        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                        for pair in xs.chunks(2) {
                            if pair.len() < 2 {
                                continue;
                            }
                            for (k, cv) in cov.iter_mut().enumerate() {
                                for sx in 0..4 {
                                    let xx = (bx0 + k) as f32 + (sx as f32 + 0.5) / 4.0;
                                    if xx >= pair[0] && xx < pair[1] {
                                        *cv += 1;
                                    }
                                }
                            }
                        }
                    }
                    for (k, cv) in cov.iter().enumerate() {
                        if *cv > 0 {
                            blend(&mut self.px[py * self.w + bx0 + k], *color, *cv as f32 / 16.0);
                        }
                    }
                }
            }
            Item::Text { font, size, color, glyphs } => {
                let size = size * s;
                let cx0 = clip.x.max(0.0) as i64;
                let cy0 = clip.y.max(0.0) as i64;
                let cx1 = (clip.x + clip.w).min(self.w as f32) as i64;
                let cy1 = (clip.y + clip.h).min(self.h as f32) as i64;
                for (c, x, y) in glyphs {
                    let g = text::glyph(*font, *c, size);
                    let gx = (x * s + g.xmin as f32).round() as i64;
                    let gy = (y * s).round() as i64 - g.h as i64 - g.ymin as i64;
                    for row in 0..g.h as i64 {
                        let py = gy + row;
                        if py < cy0 || py >= cy1 {
                            continue;
                        }
                        for col in 0..g.w as i64 {
                            let pxx = gx + col;
                            if pxx < cx0 || pxx >= cx1 {
                                continue;
                            }
                            let a = g.bitmap[row as usize * g.w + col as usize];
                            if a > 0 {
                                blend(&mut self.px[py as usize * self.w + pxx as usize], *color, a as f32 / 255.0);
                            }
                        }
                    }
                }
            }
            Item::Image { r, src, alpha } => {
                let Some(img) = image(src) else { return };
                let r = sr(r);
                let Some((x0, y0, x1, y1)) = self.bounds(&clip, r.x, r.y, r.x + r.w, r.y + r.h) else { return };
                let (iw, ih) = (img.w as f32, img.h as f32);
                for y in y0..y1 {
                    let v = ((y as f32 + 0.5 - r.y) / r.h * ih - 0.5).clamp(0.0, ih - 1.0);
                    for x in x0..x1 {
                        let u = ((x as f32 + 0.5 - r.x) / r.w * iw - 0.5).clamp(0.0, iw - 1.0);
                        let (ui, vi) = (u.floor() as usize, v.floor() as usize);
                        let (u1, v1) = ((ui + 1).min(img.w as usize - 1), (vi + 1).min(img.h as usize - 1));
                        let (fu, fv) = (u - ui as f32, v - vi as f32);
                        let at = |xx: usize, yy: usize, ch: usize| img.px[(yy * img.w as usize + xx) * 4 + ch] as f32 / 255.0;
                        let sample = |ch: usize| {
                            let a = at(ui, vi, ch) * (1.0 - fu) + at(u1, vi, ch) * fu;
                            let b = at(ui, v1, ch) * (1.0 - fu) + at(u1, v1, ch) * fu;
                            a * (1.0 - fv) + b * fv
                        };
                        let c = Rgba { r: sample(0), g: sample(1), b: sample(2), a: sample(3) * alpha };
                        blend(&mut self.px[y * self.w + x], c, 1.0);
                    }
                }
            }
        }
    }
}

/// Render a display list into a 0x00RRGGBB buffer (physical pixels = logical * scale).
pub fn rasterize(items: &[DItem], w: usize, h: usize, scale: f32) -> Vec<u32> {
    let mut px = vec![0xFFFFFFu32; w * h];
    let mut r = Raster { px: &mut px, w, h, scale };
    for d in items {
        r.draw(d);
    }
    px
}
