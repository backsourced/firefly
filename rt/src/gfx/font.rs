//! Text: TTF fonts rasterised by fontdue into one glyph atlas texture (white RGB, coverage
//! in alpha), drawn as ordinary textured quads. Font 0 is the embedded DejaVu Sans subset
//! (rt/assets, see DejaVuSans-LICENSE.txt). Glyphs are rasterised at the on-screen pixel
//! size (font size x DPI scale) so text stays crisp; when the atlas fills up it is cleared
//! and refilled (glyphs drawn earlier in that frame may then be wrong for one frame).

use std::collections::HashMap;

static FONT_BYTES: &[u8] = include_bytes!("../../assets/DejaVuSans-subset.ttf");
pub const ATLAS: u32 = 1024;

#[derive(Clone, Copy)]
pub struct Glyph {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub xmin: f32,
    pub ymin: f32,
    pub advance: f32,
}

pub struct Fonts {
    pub fonts: Vec<fontdue::Font>,
    glyphs: HashMap<(u32, char, u32), Glyph>,
    pub pixels: Vec<u8>, // ATLAS * ATLAS * 4
    pub dirty: bool,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
}

/// One glyph quad of laid-out text: position/size in text space (top-left origin) and atlas rect.
pub struct GlyphQuad {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub src: [u32; 4],
}

impl Fonts {
    pub fn new() -> Fonts {
        let f = fontdue::Font::from_bytes(FONT_BYTES, fontdue::FontSettings::default()).expect("embedded font");
        let mut px = vec![0u8; (ATLAS * ATLAS * 4) as usize];
        for p in px.chunks_exact_mut(4) {
            p[0] = 255;
            p[1] = 255;
            p[2] = 255;
        }
        Fonts { fonts: vec![f], glyphs: HashMap::new(), pixels: px, dirty: true, shelf_x: 0, shelf_y: 0, shelf_h: 0 }
    }

    pub fn load(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let f = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).map_err(|e| e.to_string())?;
        self.fonts.push(f);
        Ok(self.fonts.len() - 1)
    }

    fn reset_atlas(&mut self) {
        self.glyphs.clear();
        for p in self.pixels.chunks_exact_mut(4) {
            p[3] = 0;
        }
        self.shelf_x = 0;
        self.shelf_y = 0;
        self.shelf_h = 0;
        self.dirty = true;
    }

    fn glyph(&mut self, font: u32, c: char, px: u32) -> Glyph {
        if let Some(g) = self.glyphs.get(&(font, c, px)) {
            return *g;
        }
        let f = &self.fonts[font as usize];
        let (m, bmp) = f.rasterize(c, px as f32);
        let (w, h) = (m.width as u32, m.height as u32);
        if self.shelf_x + w + 1 > ATLAS {
            self.shelf_x = 0;
            self.shelf_y += self.shelf_h + 1;
            self.shelf_h = 0;
        }
        if self.shelf_y + h + 1 > ATLAS {
            self.reset_atlas();
        }
        let (x, y) = (self.shelf_x, self.shelf_y);
        if w <= ATLAS && h <= ATLAS {
            for row in 0..h {
                for col in 0..w {
                    let o = (((y + row) * ATLAS + x + col) * 4 + 3) as usize;
                    self.pixels[o] = bmp[(row * w + col) as usize];
                }
            }
            self.shelf_x += w + 1;
            self.shelf_h = self.shelf_h.max(h);
            self.dirty = true;
        }
        let g = Glyph { x, y, w, h, xmin: m.xmin as f32, ymin: m.ymin as f32, advance: m.advance_width };
        self.glyphs.insert((font, c, px), g);
        g
    }

    fn line_metrics(&self, font: u32, size: f32) -> (f32, f32) {
        match self.fonts[font as usize].horizontal_line_metrics(size) {
            Some(m) => (m.ascent, m.new_line_size),
            None => (size * 0.8, size * 1.2),
        }
    }

    /// Lay out `s` at `size` logical pixels (rasterised at size * scale); returns quads in
    /// logical units relative to the text's top-left corner.
    pub fn layout(&mut self, font: u32, s: &str, size: f32, scale: f32) -> Vec<GlyphQuad> {
        let font = if (font as usize) < self.fonts.len() { font } else { 0 };
        let rpx = (size * scale).round().clamp(1.0, 512.0) as u32;
        let k = size / rpx as f32; // raster pixels -> logical units
        let (ascent, line) = self.line_metrics(font, rpx as f32);
        let mut out = Vec::with_capacity(s.len());
        let (mut pen, mut base) = (0.0f32, ascent);
        let mut prev: Option<char> = None;
        for c in s.chars() {
            if c == '\n' {
                pen = 0.0;
                base += line;
                prev = None;
                continue;
            }
            if let Some(p) = prev {
                pen += self.fonts[font as usize].horizontal_kern(p, c, rpx as f32).unwrap_or(0.0);
            }
            let g = self.glyph(font, c, rpx);
            if g.w > 0 && g.h > 0 {
                let gx = (pen + g.xmin).round();
                let gy = (base - g.ymin - g.h as f32).round();
                out.push(GlyphQuad { x: gx * k, y: gy * k, w: g.w as f32 * k, h: g.h as f32 * k, src: [g.x, g.y, g.w, g.h] });
            }
            pen += g.advance;
            prev = Some(c);
        }
        out
    }

    /// Width and height of `s` in logical pixels.
    pub fn measure(&self, font: u32, s: &str, size: f32) -> (f32, f32) {
        let font = if (font as usize) < self.fonts.len() { font } else { 0 };
        let f = &self.fonts[font as usize];
        let (_, line) = self.line_metrics(font, size);
        let (mut w, mut best, mut lines) = (0.0f32, 0.0f32, 1);
        let mut prev: Option<char> = None;
        for c in s.chars() {
            if c == '\n' {
                best = best.max(w);
                w = 0.0;
                lines += 1;
                prev = None;
                continue;
            }
            if let Some(p) = prev {
                w += f.horizontal_kern(p, c, size).unwrap_or(0.0);
            }
            w += f.metrics(c, size).advance_width;
            prev = Some(c);
        }
        (best.max(w), line * lines as f32)
    }
}
