//! A small software renderer: draws a display list into a 0x00RRGGBB pixel buffer.
//! Shapes are anti-aliased with signed distances; text uses `fontdue` and the embedded
//! DejaVu Sans font (see `rt/assets/DejaVuSans-LICENSE.txt`), subset to Latin, Greek,
//! Cyrillic, punctuation, arrows, maths, box drawing and common symbols to keep executables
//! small (`pyftsubset DejaVuSans.ttf --unicodes=U+0020-024F,U+0370-04FF,U+1E00-1EFF,
//! U+2000-27BF,U+FFFD --no-hinting`); other characters draw as the replacement box.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

static FONT_BYTES: &[u8] = include_bytes!("../../assets/DejaVuSans-subset.ttf");

fn font() -> &'static fontdue::Font {
    static F: OnceLock<fontdue::Font> = OnceLock::new();
    F.get_or_init(|| fontdue::Font::from_bytes(FONT_BYTES, fontdue::FontSettings::default()).expect("embedded font"))
}

struct Glyph {
    xmin: i32,
    ymin: i32,
    w: usize,
    h: usize,
    advance: f32,
    bitmap: Vec<u8>,
}

thread_local! {
    static GLYPHS: RefCell<HashMap<(char, u32), std::rc::Rc<Glyph>>> = RefCell::new(HashMap::new());
}

fn glyph(c: char, px: f32) -> std::rc::Rc<Glyph> {
    let key = (c, (px * 4.0).round() as u32);
    GLYPHS.with(|g| {
        let mut g = g.borrow_mut();
        if g.len() > 4096 {
            g.clear();
        }
        g.entry(key)
            .or_insert_with(|| {
                let (m, bitmap) = font().rasterize(c, px);
                std::rc::Rc::new(Glyph { xmin: m.xmin, ymin: m.ymin, w: m.width, h: m.height, advance: m.advance_width, bitmap })
            })
            .clone()
    })
}

/// Width in pixels of `s` set at size `px`.
pub fn text_width(s: &str, px: f32) -> f32 {
    s.chars().map(|c| glyph(c, px).advance).sum()
}

/// Distance from the top of a line to the baseline.
pub fn ascent(px: f32) -> f32 {
    font().horizontal_line_metrics(px).map(|m| m.ascent).unwrap_or(px * 0.8)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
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
}

/// One drawing command, in logical pixels.
#[derive(Clone, Debug)]
pub enum Shape {
    /// Filled rectangle, optionally with rounded corners.
    Rect { r: Rect, radius: f32, color: u32 },
    /// Rectangle outline of the given width.
    Frame { r: Rect, radius: f32, width: f32, color: u32 },
    Line { x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32 },
    Circle { cx: f32, cy: f32, r: f32, fill: bool, width: f32, color: u32 },
    /// Text whose top-left corner is at (x, y).
    Text { x: f32, y: f32, s: String, px: f32, color: u32 },
}

#[derive(Clone, Debug)]
pub struct Cmd {
    pub clip: Rect,
    pub shape: Shape,
}

pub struct Target<'a> {
    pub px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
    pub scale: f32,
}

#[inline]
fn blend(dst: &mut u32, color: u32, a: f32) {
    if a <= 0.0 {
        return;
    }
    if a >= 1.0 {
        *dst = color & 0xFF_FFFF;
        return;
    }
    let d = *dst;
    let mix = |sh: u32| -> u32 {
        let s = ((color >> sh) & 255) as f32;
        let t = ((d >> sh) & 255) as f32;
        ((s * a + t * (1.0 - a)) + 0.5) as u32 & 255
    };
    *dst = (mix(16) << 16) | (mix(8) << 8) | mix(0);
}

fn seg_dist(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((px - x1) * dx + (py - y1) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (x1 + t * dx - px, y1 + t * dy - py);
    (qx * qx + qy * qy).sqrt()
}

/// Signed distance to a rounded rectangle (negative inside).
fn rrect_sd(px: f32, py: f32, r: &Rect, rad: f32) -> f32 {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let rad = rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let qx = (px - cx).abs() - (r.w / 2.0 - rad);
    let qy = (py - cy).abs() - (r.h / 2.0 - rad);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad
}

impl<'a> Target<'a> {
    pub fn clear(&mut self, color: u32) {
        self.px.fill(color & 0xFF_FFFF);
    }

    /// Integer pixel bounds of a (scaled) box clipped to the clip rect and the target.
    fn bounds(&self, clip: &Rect, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(usize, usize, usize, usize)> {
        let c = Rect::new(clip.x, clip.y, clip.w, clip.h);
        let bx0 = x0.max(c.x).max(0.0).floor() as i64;
        let by0 = y0.max(c.y).max(0.0).floor() as i64;
        let bx1 = x1.min(c.x + c.w).min(self.w as f32).ceil() as i64;
        let by1 = y1.min(c.y + c.h).min(self.h as f32).ceil() as i64;
        if bx1 <= bx0 || by1 <= by0 {
            return None;
        }
        Some((bx0 as usize, by0 as usize, bx1 as usize, by1 as usize))
    }

    /// Run `cov(x, y)` (coverage 0..1 at pixel centre) over a box.
    fn shade(&mut self, clip: &Rect, b: (f32, f32, f32, f32), color: u32, cov: impl Fn(f32, f32) -> f32) {
        let Some((x0, y0, x1, y1)) = self.bounds(clip, b.0, b.1, b.2, b.3) else { return };
        for y in y0..y1 {
            let row = y * self.w;
            for x in x0..x1 {
                let a = cov(x as f32 + 0.5, y as f32 + 0.5);
                if a > 0.0 {
                    blend(&mut self.px[row + x], color, a.min(1.0));
                }
            }
        }
    }

    pub fn draw(&mut self, cmd: &Cmd) {
        let s = self.scale;
        let clip = Rect::new(cmd.clip.x * s, cmd.clip.y * s, cmd.clip.w * s, cmd.clip.h * s);
        match &cmd.shape {
            Shape::Rect { r, radius, color } => {
                let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
                let rad = radius * s;
                if rad <= 0.0 {
                    let Some((x0, y0, x1, y1)) = self.bounds(&clip, r.x.round(), r.y.round(), (r.x + r.w).round(), (r.y + r.h).round()) else { return };
                    for y in y0..y1 {
                        self.px[y * self.w + x0..y * self.w + x1].fill(color & 0xFF_FFFF);
                    }
                } else {
                    self.shade(&clip, (r.x, r.y, r.x + r.w, r.y + r.h), *color, |x, y| 0.5 - rrect_sd(x, y, &r, rad));
                }
            }
            Shape::Frame { r, radius, width, color } => {
                let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
                let (rad, hw) = (radius * s, (width * s).max(1.0) / 2.0);
                // the stroke is centred on a rectangle inset by half the width
                let inner = Rect::new(r.x + hw, r.y + hw, r.w - 2.0 * hw, r.h - 2.0 * hw);
                self.shade(&clip, (r.x, r.y, r.x + r.w, r.y + r.h), *color, |x, y| {
                    hw + 0.5 - rrect_sd(x, y, &inner, (rad - hw).max(0.0)).abs()
                });
            }
            Shape::Line { x1, y1, x2, y2, width, color } => {
                let (x1, y1, x2, y2) = (x1 * s, y1 * s, x2 * s, y2 * s);
                let hw = (width * s).max(1.0) / 2.0;
                let m = hw + 1.0;
                let b = (x1.min(x2) - m, y1.min(y2) - m, x1.max(x2) + m, y1.max(y2) + m);
                self.shade(&clip, b, *color, |x, y| hw + 0.5 - seg_dist(x, y, x1, y1, x2, y2));
            }
            Shape::Circle { cx, cy, r, fill, width, color } => {
                let (cx, cy, r) = (cx * s, cy * s, r * s);
                let hw = (width * s).max(1.0) / 2.0;
                let m = r + hw + 1.0;
                let b = (cx - m, cy - m, cx + m, cy + m);
                if *fill {
                    self.shade(&clip, b, *color, |x, y| r + 0.5 - ((x - cx).hypot(y - cy)));
                } else {
                    self.shade(&clip, b, *color, |x, y| hw + 0.5 - ((x - cx).hypot(y - cy) - r).abs());
                }
            }
            Shape::Text { x, y, s: text, px, color } => {
                let size = px * s;
                let base = (y * s + ascent(size)).round() as i64;
                let mut pen = x * s;
                for c in text.chars() {
                    let g = glyph(c, size);
                    let gx = (pen + g.xmin as f32).round() as i64;
                    let gy = base - g.h as i64 - g.ymin as i64;
                    if g.w > 0 {
                        let cx0 = clip.x.max(0.0) as i64;
                        let cy0 = clip.y.max(0.0) as i64;
                        let cx1 = ((clip.x + clip.w).min(self.w as f32)) as i64;
                        let cy1 = ((clip.y + clip.h).min(self.h as f32)) as i64;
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
                                let a = g.bitmap[(row as usize) * g.w + col as usize];
                                if a > 0 {
                                    blend(&mut self.px[py as usize * self.w + pxx as usize], *color, a as f32 / 255.0);
                                }
                            }
                        }
                    }
                    pen += g.advance;
                }
            }
        }
    }
}

/// Encode a 0x00RRGGBB buffer as an (uncompressed) PNG file.
pub fn encode_png(px: &[u32], w: usize, h: usize) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0); // filter: none
        for x in 0..w {
            let p = px[y * w + x];
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    // zlib stream with stored (uncompressed) deflate blocks
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(if i + 1 == blocks.len() { 1 } else { 0 });
        let n = b.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    if blocks.is_empty() {
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}
