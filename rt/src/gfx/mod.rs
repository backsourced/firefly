//! GPU engine for games: window + game loop timing + input + a batched 2D renderer and a
//! forward 3D renderer on wgpu (Vulkan / Metal / DX12, loaded at run time).
//!
//! The Firefly library (`src/std/gfx.ffx`) owns the game loop (fixed-timestep `update`,
//! variable `draw`) and calls the `__gfx_*` builtins below; docs/gfx.md is the contract.
//! The runtime never holds pointers to Firefly objects: textures, meshes, materials, fonts,
//! shaders and render targets are integer handles, and draws are recorded into a frame
//! (`frame.rs`) that `gpu.rs` sorts, batches and renders at `__gfx_present()`.
//!
//! Modes:
//!   * window — winit window + surface (the event loop is shared with the GUI module);
//!   * headless — no window: FIREFLY_GFX_SNAPSHOT=out.png renders offscreen on the GPU
//!     and saves the last frame; a script (FIREFLY_GFX_SCRIPT or gfx_script()) drives
//!     input with exact 1/60 s frames. Script runs without a snapshot use no GPU at all
//!     ("null renderer": everything is recorded and counted, nothing is drawn) so tests
//!     are deterministic and work on machines without Vulkan.

pub mod font;
pub mod frame;
pub mod gamepad;
pub mod gpu;
pub mod input;
pub mod math;
pub mod mesh;
mod window;
#[cfg(test)]
mod tests;

use crate::sys::rt_error;
use crate::text::{mk_string, text};
use frame::{Cam2, Cam3, DirLight, Frame, Kind, LineVert, PointLight, QuadInst, Vert2};
use input::{Input, Script, Step};
use math::{color_bytes, color_linear, M4};
use std::cell::RefCell;
use std::time::Instant;

// ---------------------------------------------------------------- resources

pub struct TexInfo {
    pub w: u32,
    pub h: u32,
    pub nearest: bool,
    /// RGBA8 (sRGB) pixels waiting to be uploaded to the GPU
    pub pending: Option<Vec<u8>>,
    pub is_target: bool,
    /// bumped when the sampler/filter changes, so the GPU side rebuilds its bind group
    pub version: u32,
}

pub struct MeshInfo {
    pub data: mesh::MeshData,
    pub version: u32,
}

#[derive(Clone)]
pub struct MatInfo {
    pub color: [f32; 4],
    pub emissive: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub unlit: bool,
    pub double_sided: bool,
    pub cast_shadows: bool,
    pub wireframe: bool,
    pub tex: u32,
    pub shader: u32,
    pub uv: [f32; 4],
    pub version: u32,
}

impl Default for MatInfo {
    fn default() -> Self {
        MatInfo {
            color: [1.0, 1.0, 1.0, 1.0],
            emissive: [0.0; 3],
            metallic: 0.0,
            roughness: 0.6,
            unlit: false,
            double_sided: false,
            cast_shadows: true,
            wireframe: false,
            tex: 0,
            shader: 0,
            uv: [1.0, 1.0, 0.0, 0.0],
            version: 1,
        }
    }
}

pub const TEX_WHITE: u32 = 1;
pub const TEX_FONT: u32 = 2;

pub struct Res {
    /// index = texture id; 0 is unused, 1 = white pixel, 2 = glyph atlas
    pub textures: Vec<TexInfo>,
    /// index = mesh id (0 unused)
    pub meshes: Vec<MeshInfo>,
    /// index = material id; 0 = the default material
    pub materials: Vec<MatInfo>,
    /// index = shader id; 0 = built-in lighting
    pub shaders: Vec<String>,
    pub fonts: font::Fonts,
}

impl Res {
    fn new() -> Res {
        let blank = TexInfo { w: 1, h: 1, nearest: false, pending: None, is_target: false, version: 0 };
        let white = TexInfo { w: 1, h: 1, nearest: false, pending: Some(vec![255; 4]), is_target: false, version: 0 };
        let atlas = TexInfo { w: font::ATLAS, h: font::ATLAS, nearest: false, pending: None, is_target: false, version: 0 };
        Res {
            textures: vec![blank, white, atlas],
            meshes: vec![MeshInfo { data: mesh::MeshData::default(), version: 0 }],
            materials: vec![MatInfo::default()],
            shaders: vec![String::new()],
            fonts: font::Fonts::new(),
        }
    }
}

// ---------------------------------------------------------------- engine state

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub draw_calls: u64,
    pub quads: u64,
    pub triangles: u64,
    pub meshes: u64,
    pub commands: u64,
    pub passes: u64,
}

pub struct Gfx {
    pub open: bool,
    pub res: Res,
    pub frame: Frame,
    pub input: Input,
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    win: Option<window::Win>,
    pub gpu: Option<gpu::Gpu>,
    pads: gamepad::Pads,
    pub script: Option<Script>,
    pending_script: Option<String>,
    pub snapshot: Option<String>,
    capture: bool,
    headless: bool,
    /// logical window size (DPI independent)
    pub size: (f32, f32),
    pub scale: f32,
    pub virt: Option<(u32, u32)>,
    pub vsync: bool,
    pub pixel_art: bool,
    pub msaa: u32,
    pub dt: f64,
    pub time: f64,
    pub frame_no: u64,
    last: Option<Instant>,
    start: Option<Instant>,
    pub fps: f64,
    fps_frames: u32,
    fps_since: Option<Instant>,
    pub quit: bool,
    pub stats: Stats,
    last_mouse_phys: Option<(f64, f64)>,
    cursor_mode: i64,
}

impl Gfx {
    fn new() -> Gfx {
        let mut frame = Frame::default();
        frame.reset();
        Gfx {
            open: false,
            res: Res::new(),
            frame,
            input: Input::default(),
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            win: None,
            gpu: None,
            pads: gamepad::Pads::new(),
            script: None,
            pending_script: None,
            snapshot: None,
            capture: false,
            headless: false,
            size: (960.0, 540.0),
            scale: 1.0,
            virt: None,
            vsync: true,
            pixel_art: false,
            msaa: 4,
            dt: 1.0 / 60.0,
            time: 0.0,
            frame_no: 0,
            last: None,
            start: None,
            fps: 60.0,
            fps_frames: 0,
            fps_since: None,
            quit: false,
            stats: Stats::default(),
            last_mouse_phys: None,
            cursor_mode: 0,
        }
    }

    /// Size of the game's coordinate space: the virtual resolution, or the window in logical pixels.
    pub fn game_size(&self) -> (f32, f32) {
        match self.virt {
            Some((w, h)) => (w as f32, h as f32),
            None => self.size,
        }
    }

    /// Where the game image goes in the window (logical pixels): (x, y, scale).
    pub fn letterbox(&self) -> (f32, f32, f32) {
        match self.virt {
            None => (0.0, 0.0, 1.0),
            Some((vw, vh)) => {
                let (vw, vh) = (vw as f32, vh as f32);
                let mut s = (self.size.0 / vw).min(self.size.1 / vh);
                if self.pixel_art {
                    // whole physical pixels per game pixel
                    s = ((s * self.scale).floor().max(1.0)) / self.scale;
                }
                ((self.size.0 - vw * s) / 2.0, (self.size.1 - vh * s) / 2.0, s)
            }
        }
    }

    fn set_mouse_logical(&mut self, lx: f32, ly: f32) {
        let (ox, oy, s) = self.letterbox();
        self.input.mouse = ((lx - ox) / s, (ly - oy) / s);
    }

    fn need_cam3(&self) -> u32 {
        match self.frame.cam3 {
            Some(c) => c,
            None => rt_error(0, "3D drawing needs a camera: call r.begin3d(camera) first"),
        }
    }
}

thread_local! {
    static GFX: RefCell<Option<Box<Gfx>>> = const { RefCell::new(None) };
}

pub fn with<R>(f: impl FnOnce(&mut Gfx) -> R) -> R {
    GFX.with(|c| {
        let mut b = c.borrow_mut();
        let g = b.get_or_insert_with(|| Box::new(Gfx::new()));
        f(g)
    })
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

// ---------------------------------------------------------------- open / loop

const F_VSYNC: i64 = 1;
const F_FULLSCREEN: i64 = 2;
const F_RESIZABLE: i64 = 4;
const F_PIXEL_ART: i64 = 8;

fn open(title: String, w: i64, h: i64, flags: i64, msaa: i64) {
    with(|g| {
        if g.open {
            rt_error(0, "run_game() cannot be called while another game is running");
        }
        g.open = true;
        g.quit = false;
        g.size = (w.clamp(1, 16384) as f32, h.clamp(1, 16384) as f32);
        g.vsync = flags & F_VSYNC != 0;
        g.pixel_art = flags & F_PIXEL_ART != 0;
        g.msaa = if msaa >= 4 { 4 } else { 1 };
        g.frame_no = 0;
        g.time = 0.0;
        g.last = None;
        g.start = None;
        g.input = Input::default();
        g.stats = Stats::default();
        g.capture = false;
        if g.pixel_art {
            // pixel art: crisp edges unless asked otherwise
            for t in g.res.textures.iter_mut().skip(3) {
                if !t.nearest {
                    t.nearest = true;
                    t.version += 1;
                }
            }
        }
        let script_src = g.pending_script.take().or_else(|| env_nonempty("FIREFLY_GFX_SCRIPT"));
        g.snapshot = env_nonempty("FIREFLY_GFX_SNAPSHOT");
        let headless_env = env_nonempty("FIREFLY_GFX_HEADLESS").or_else(|| env_nonempty("FIREFLY_UI_HEADLESS")).is_some_and(|v| v != "0");
        g.headless = script_src.is_some() || g.snapshot.is_some() || headless_env;
        g.script = None;
        if g.headless {
            let steps = match input::parse_script(script_src.as_deref().unwrap_or("")) {
                Ok(s) => s,
                Err(e) => rt_error(0, &e),
            };
            let default_extra = if script_src.is_some() { 1 } else if g.snapshot.is_some() { 3 } else { 60 };
            let extra = env_nonempty("FIREFLY_GFX_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(default_extra);
            if steps.iter().any(|s| matches!(s, Step::PadDown(_) | Step::PadUp(_) | Step::PadAxis(..))) {
                g.input.pads.push(input::Pad { name: "Scripted gamepad".into(), connected: true, ..Default::default() });
            }
            g.script = Some(Script { steps: steps.into(), wait: 0, extra });
            g.scale = env_nonempty("FIREFLY_GFX_SCALE").and_then(|v| v.parse().ok()).unwrap_or(1.0f32).clamp(0.5, 4.0);
            let want_gpu = g.snapshot.is_some() || env_nonempty("FIREFLY_GFX_GPU").is_some_and(|v| v != "0");
            if want_gpu {
                let phys = phys_size(g);
                match gpu::Gpu::new(None, phys, false, g.msaa) {
                    Ok(gp) => g.gpu = Some(gp),
                    Err(e) => rt_error(0, &format!("cannot render offscreen: {e}")),
                }
            }
            g.input.mouse = (-1.0, -1.0);
        } else {
            open_window(g, &title, flags);
        }
    });
}

fn phys_size(g: &Gfx) -> (u32, u32) {
    (((g.size.0 * g.scale).round() as u32).max(1), ((g.size.1 * g.scale).round() as u32).max(1))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn open_window(g: &mut Gfx, title: &str, flags: i64) {
    let w = match window::Win::open(title, g.size, flags & F_FULLSCREEN != 0, flags & F_RESIZABLE != 0) {
        Ok(w) => w,
        Err(e) => rt_error(0, &format!("cannot open a game window: {e}\n(no display? set FIREFLY_GFX_SNAPSHOT=out.png to render offscreen)")),
    };
    g.scale = w.scale();
    let phys = w.phys_size();
    g.size = (phys.0 as f32 / g.scale, phys.1 as f32 / g.scale);
    match gpu::Gpu::new(Some(w.window.clone()), phys, g.vsync, g.msaa) {
        Ok(gp) => g.gpu = Some(gp),
        Err(e) => rt_error(0, &format!("cannot start the GPU renderer: {e}")),
    }
    g.win = Some(w);
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
fn open_window(_g: &mut Gfx, _title: &str, _flags: i64) {
    rt_error(0, "game windows are not available on this platform yet (FIREFLY_GFX_SNAPSHOT renders offscreen)");
}

/// Start a frame: process input (or the next script steps). False when the game should end.
fn poll() -> bool {
    let go = with(|g| {
        if !g.open {
            rt_error(0, "__gfx_poll outside run_game()");
        }
        if g.quit {
            return false;
        }
        g.frame.reset();
        if g.headless {
            if !poll_script(g) {
                return false;
            }
            g.dt = 1.0 / 60.0;
            g.time = g.frame_no as f64 / 60.0;
            g.fps = 60.0;
            true
        } else {
            poll_window(g)
        }
    });
    if go {
        with(|g| g.frame_no += 1);
    }
    go
}

fn poll_script(g: &mut Gfx) -> bool {
    let Some(mut sc) = g.script.take() else { return false };
    let r = poll_script_in(g, &mut sc);
    g.script = Some(sc);
    r
}

fn poll_script_in(g: &mut Gfx, sc: &mut Script) -> bool {
    loop {
        if sc.wait > 0 {
            sc.wait -= 1;
            break;
        }
        match sc.steps.pop_front() {
            Some(step) => match step {
                Step::Wait(n) => sc.wait = n,
                Step::KeyDown(k) => g.input.set_key(k, true),
                Step::KeyUp(k) => g.input.set_key(k, false),
                Step::MouseMove(x, y) => {
                    let (ox, oy) = g.input.mouse;
                    g.set_mouse_logical(x, y);
                    if ox >= 0.0 {
                        g.input.mouse_delta.0 += g.input.mouse.0 - ox;
                        g.input.mouse_delta.1 += g.input.mouse.1 - oy;
                    }
                }
                Step::MouseDown(b) => g.input.set_button(b, true),
                Step::MouseUp(b) => g.input.set_button(b, false),
                Step::Wheel(d) => g.input.wheel.1 += d,
                Step::Text(t) => g.input.text.push_str(&t),
                Step::PadDown(b) => g.input.pads[0].set_button(b, true),
                Step::PadUp(b) => g.input.pads[0].set_button(b, false),
                Step::PadAxis(a, v) => g.input.pads[0].axes[a] = v.clamp(-1.0, 1.0),
                Step::Resize(w, h) => {
                    g.size = (w.max(1.0), h.max(1.0));
                    let phys = phys_size(g);
                    if let Some(gp) = g.gpu.as_mut() {
                        gp.resize(phys);
                    }
                }
                Step::Quit => {
                    sc.steps.clear();
                    sc.extra = 0;
                    return false;
                }
            },
            None => {
                if sc.extra > 0 {
                    sc.extra -= 1;
                    break;
                }
                return false;
            }
        }
    }
    // the frame after which the script ends is the one to capture
    let last = sc.wait == 0 && sc.extra == 0 && !sc.steps.iter().any(|s| matches!(s, Step::Wait(n) if *n > 0));
    g.capture = g.snapshot.is_some() && last;
    true
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn poll_window(g: &mut Gfx) -> bool {
    use window::Ev;
    let Some(w) = g.win.as_mut() else { return false };
    let evs = w.pump();
    let scale = w.scale();
    let phys = w.phys_size();
    let mut closing = false;
    for ev in evs {
        match ev {
            Ev::Close => closing = true,
            Ev::Key(k, d) => g.input.set_key(k, d),
            Ev::Text(t) => g.input.text.push_str(&t),
            Ev::Move(x, y) => {
                if let Some((px, py)) = g.last_mouse_phys {
                    if g.cursor_mode != 2 {
                        let (_, _, s) = g.letterbox();
                        g.input.mouse_delta.0 += ((x - px) as f32 / scale) / s;
                        g.input.mouse_delta.1 += ((y - py) as f32 / scale) / s;
                    }
                }
                g.last_mouse_phys = Some((x, y));
                g.set_mouse_logical(x as f32 / scale, y as f32 / scale);
            }
            Ev::Raw(dx, dy) => {
                if g.cursor_mode == 2 {
                    g.input.mouse_delta.0 += dx as f32;
                    g.input.mouse_delta.1 += dy as f32;
                }
            }
            Ev::Button(b, d) => g.input.set_button(b, d),
            Ev::Wheel(x, y) => {
                g.input.wheel.0 += x;
                g.input.wheel.1 += y;
            }
            Ev::Focus(f) => {
                g.input.focused = f;
                if !f {
                    g.input.release_all();
                }
            }
        }
    }
    if closing {
        return false;
    }
    g.scale = scale;
    let new_size = (phys.0 as f32 / scale, phys.1 as f32 / scale);
    if let Some(gp) = g.gpu.as_mut() {
        gp.resize(phys);
    }
    g.size = new_size;
    let base = g.input.pads.iter().filter(|p| p.name == "Scripted gamepad").count();
    g.pads.poll(&mut g.input.pads, base);
    let now = Instant::now();
    let start = *g.start.get_or_insert(now);
    g.dt = match g.last {
        Some(l) => (now - l).as_secs_f64().min(0.25),
        None => 1.0 / 60.0,
    };
    g.last = Some(now);
    g.time = (now - start).as_secs_f64();
    g.fps_frames += 1;
    let since = *g.fps_since.get_or_insert(now);
    if (now - since).as_secs_f64() >= 0.5 {
        g.fps = g.fps_frames as f64 / (now - since).as_secs_f64();
        g.fps_frames = 0;
        g.fps_since = Some(now);
    }
    true
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
fn poll_window(_g: &mut Gfx) -> bool {
    false
}

fn present() {
    with(|g| {
        let capture = g.capture || (g.snapshot.is_some() && g.quit);
        let (gw, gh) = g.game_size();
        let params = gpu::FrameParams { game_size: (gw, gh), window_size: g.size, scale: g.scale, letterbox: g.letterbox(), virt: g.virt, pixel_art: g.pixel_art, capture, time: g.time };
        let mut st = Stats { commands: g.frame.cmds.len() as u64, quads: g.frame.quads.len() as u64, ..Default::default() };
        st.meshes = (g.frame.models.len() + g.frame.skinned.len()) as u64;
        let gp_opt = g.gpu.take();
        if let Some(mut gp) = gp_opt {
            let res = gp.render(&g.frame, &mut g.res, &params);
            g.gpu = Some(gp);
            match res {
                Ok((s, img)) => {
                    st.draw_calls = s.draw_calls;
                    st.triangles = s.triangles;
                    st.passes = s.passes;
                    if let (Some(path), Some((w, h, px))) = (g.snapshot.clone(), img) {
                        save_png(&path, w, h, px);
                    }
                }
                Err(e) => rt_error(0, &format!("GPU error: {e}")),
            }
        } else {
            st.draw_calls = g.frame.cmds.len() as u64;
            // null renderer: keep the glyph atlas from growing forever
            g.res.fonts.dirty = false;
        }
        g.stats = st;
    });
}

fn save_png(path: &str, w: u32, h: u32, px: Vec<u8>) {
    let img = match image::RgbaImage::from_raw(w, h, px) {
        Some(i) => i,
        None => rt_error(0, "snapshot: bad image size"),
    };
    if let Err(e) = img.save_with_format(path, image::ImageFormat::Png) {
        rt_error(0, &format!("cannot write game snapshot '{path}': {e}"));
    }
}

fn shutdown() {
    with(|g| {
        g.open = false;
        g.gpu = None;
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
        if let Some(w) = g.win.take() {
            w.close();
        }
        g.script = None;
        g.headless = false;
        g.virt = None;
    });
}

// ---------------------------------------------------------------- builtin helpers

fn s(x: i64) -> String {
    text(x).into_owned()
}

fn b(x: bool) -> i64 {
    x as i64
}

fn float_arr<'a>(a: i64) -> &'a [f64] {
    if a == 0 {
        return &[];
    }
    unsafe {
        let len = *(a as *const i64);
        std::slice::from_raw_parts((a as *const f64).add(1), len.max(0) as usize)
    }
}

fn int_arr<'a>(a: i64) -> &'a [i64] {
    if a == 0 {
        return &[];
    }
    unsafe {
        let len = *(a as *const i64);
        std::slice::from_raw_parts((a as *const i64).add(1), len.max(0) as usize)
    }
}

fn key_sel(name: i64) -> input::KeySel {
    let n = text(name);
    input::key_code(&n).unwrap_or_else(|| rt_error(0, &format!("unknown key name '{n}' (letters, digits, Space, Enter, Escape, Left, Right, Up, Down, Shift, Ctrl, Alt, F1..F12, ...; see docs/gfx.md)")))
}

fn tex_check(g: &Gfx, t: i64) -> u32 {
    if t <= 0 || t as usize >= g.res.textures.len() {
        rt_error(0, &format!("invalid texture handle {t}"));
    }
    t as u32
}

fn mesh_check(g: &Gfx, m: i64) -> u32 {
    if m <= 0 || m as usize >= g.res.meshes.len() {
        rt_error(0, &format!("invalid mesh handle {m}"));
    }
    m as u32
}

fn mat_check(g: &Gfx, m: i64) -> u32 {
    if m < 0 || m as usize >= g.res.materials.len() {
        rt_error(0, &format!("invalid material handle {m}"));
    }
    m as u32
}

fn add_texture(g: &mut Gfx, w: u32, h: u32, px: Vec<u8>) -> i64 {
    g.res.textures.push(TexInfo { w, h, nearest: g.pixel_art, pending: Some(px), is_target: false, version: 0 });
    (g.res.textures.len() - 1) as i64
}

fn add_mesh(g: &mut Gfx, data: mesh::MeshData) -> i64 {
    g.res.meshes.push(MeshInfo { data, version: 1 });
    (g.res.meshes.len() - 1) as i64
}

fn rgb3(c: [f32; 4], k: f32) -> [f32; 3] {
    [c[0] * k, c[1] * k, c[2] * k]
}

/// Polygon triangulation by ear clipping (any simple polygon, either winding).
fn triangulate(pts: &[(f32, f32)]) -> Vec<usize> {
    let n = pts.len();
    if n < 3 {
        return Vec::new();
    }
    let area: f32 = (0..n).map(|i| {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        a.0 * b.1 - b.0 * a.1
    }).sum();
    let mut idx: Vec<usize> = (0..n).collect();
    if area < 0.0 {
        idx.reverse();
    }
    let cross = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let inside = |p: (f32, f32), a, b, c| cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0;
    let mut out = Vec::with_capacity((n - 2) * 3);
    let mut guard = 0;
    while idx.len() > 3 && guard < n * n {
        guard += 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let (ia, ib, ic) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            let (a, b, c) = (pts[ia], pts[ib], pts[ic]);
            if cross(a, b, c) <= 0.0 {
                continue; // reflex
            }
            if idx.iter().any(|&j| j != ia && j != ib && j != ic && inside(pts[j], a, b, c)) {
                continue;
            }
            out.extend([ia, ib, ic]);
            idx.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            break; // degenerate: fan the rest
        }
    }
    for k in 1..idx.len().saturating_sub(1) {
        out.extend([idx[0], idx[k], idx[k + 1]]);
    }
    out
}

fn push_line3(g: &mut Gfx, a: [f32; 3], b2: [f32; 3], color: i64) {
    let cam = g.need_cam3();
    let c = color_bytes(color);
    let s = g.frame.lines.len() as u32;
    g.frame.lines.push(LineVert { pos: a, color: c });
    g.frame.lines.push(LineVert { pos: b2, color: c });
    g.frame.push(Kind::Lines, s, s + 2, cam);
}

fn push_mesh(g: &mut Gfx, mesh: u32, mat: u32, models: &[M4], tint: [f32; 4]) {
    let cam = g.need_cam3();
    let s = g.frame.models.len() as u32;
    for m in models {
        g.frame.models.push((*m, tint));
    }
    g.frame.push(Kind::Mesh(mesh, mat), s, s + models.len() as u32, cam);
}

// ---------------------------------------------------------------- builtins

crate::rt_functions! { table_gfx;
    // ---- window & loop
    fn firefly_gfx_open(title: i64, w: i64, h: i64, flags: i64, msaa: i64) {
        open(s(title), w, h, flags, msaa);
    }
    fn firefly_gfx_virtual(w: i64, h: i64) {
        with(|g| g.virt = if w > 0 && h > 0 { Some((w.min(16384) as u32, h.min(16384) as u32)) } else { None });
    }
    fn firefly_gfx_script(sc: i64) {
        let src = s(sc);
        if let Err(e) = input::parse_script(&src) {
            rt_error(0, &e);
        }
        with(|g| g.pending_script = Some(src));
    }
    fn firefly_gfx_poll() -> i64 {
        b(poll())
    }
    fn firefly_gfx_dt() -> f64 {
        with(|g| g.dt)
    }
    fn firefly_gfx_end_update() {
        with(|g| g.input.end_update());
    }
    fn firefly_gfx_present() {
        present();
    }
    fn firefly_gfx_shutdown() {
        shutdown();
    }
    fn firefly_gfx_quit() {
        with(|g| g.quit = true);
    }
    fn firefly_gfx_time() -> f64 {
        with(|g| g.time)
    }
    fn firefly_gfx_fps() -> f64 {
        with(|g| g.fps)
    }
    fn firefly_gfx_frame() -> i64 {
        with(|g| g.frame_no as i64)
    }
    fn firefly_gfx_size(which: i64) -> f64 {
        with(|g| {
            let (w, h) = g.game_size();
            match which {
                0 => w as f64,
                1 => h as f64,
                2 => g.scale as f64,
                3 => g.size.0 as f64,
                _ => g.size.1 as f64,
            }
        })
    }
    fn firefly_gfx_set_title(t: i64) {
        let _t = s(t);
        with(|_g| {
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            if let Some(w) = _g.win.as_ref() {
                w.window.set_title(&_t);
            }
        });
    }
    fn firefly_gfx_set_fullscreen(on: i64) {
        with(|_g| {
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            if let Some(w) = _g.win.as_ref() {
                w.set_fullscreen(on != 0);
            }
            let _ = on;
        });
    }
    fn firefly_gfx_set_vsync(on: i64) {
        with(|g| {
            g.vsync = on != 0;
            if let Some(gp) = g.gpu.as_mut() {
                gp.set_vsync(on != 0);
            }
        });
    }
    fn firefly_gfx_stat(name: i64) -> i64 {
        let n = s(name);
        with(|g| match n.as_str() {
            "draw_calls" => g.stats.draw_calls as i64,
            "quads" | "sprites" => g.stats.quads as i64,
            "triangles" => g.stats.triangles as i64,
            "meshes" => g.stats.meshes as i64,
            "commands" => g.stats.commands as i64,
            "passes" => g.stats.passes as i64,
            "gpu" => b(g.gpu.is_some()),
            "textures" => g.res.textures.len() as i64 - 1,
            _ => rt_error(0, &format!("unknown statistic '{n}' (draw_calls, sprites, triangles, meshes, commands, passes, gpu, textures)")),
        })
    }
    fn firefly_gfx_gpu_name() -> i64 {
        let n = with(|g| g.gpu.as_ref().map(|gp| gp.adapter_name()).unwrap_or_else(|| "none".into()));
        mk_string(&n)
    }

    // Fraction of pixels (0..1) whose colour differs by more than `tol` (0..255) in some
    // channel between two image files; 1.0 if the sizes differ. For golden-image tests.
    fn firefly_gfx_image_diff(a: i64, bb: i64, tol: i64) -> f64 {
        let (pa, pb) = (s(a), s(bb));
        let load = |p: &str| image::open(p).map(|i| i.to_rgba8()).unwrap_or_else(|e| rt_error(0, &format!("image_diff: cannot load '{p}': {e}")));
        let (ia, ib) = (load(&pa), load(&pb));
        if ia.dimensions() != ib.dimensions() {
            return 1.0;
        }
        let n = (ia.width() * ia.height()).max(1) as f64;
        let bad = ia.pixels().zip(ib.pixels()).filter(|(x, y)| x.0.iter().zip(y.0.iter()).any(|(c, d)| (*c as i64 - *d as i64).abs() > tol)).count();
        bad as f64 / n
    }
    // ---- input
    fn firefly_gfx_key(name: i64, mode: i64) -> i64 {
        let k = key_sel(name);
        with(|g| {
            let i = &g.input;
            b(match mode {
                0 => i.sel(k, &i.down),
                1 => i.sel(k, &i.pressed),
                _ => i.sel(k, &i.released),
            })
        })
    }
    fn firefly_gfx_text() -> i64 {
        let t = with(|g| g.input.text.clone());
        mk_string(&t)
    }
    fn firefly_gfx_mouse(which: i64) -> f64 {
        with(|g| {
            let i = &g.input;
            (match which {
                0 => i.mouse.0,
                1 => i.mouse.1,
                2 => i.mouse_delta.0,
                3 => i.mouse_delta.1,
                4 => i.wheel.1,
                _ => i.wheel.0,
            }) as f64
        })
    }
    fn firefly_gfx_button(btn: i64, mode: i64) -> i64 {
        with(|g| {
            let i = &g.input;
            let k = btn.clamp(0, 4) as usize;
            b(match mode {
                0 => i.buttons[k],
                1 => i.bpressed[k],
                _ => i.breleased[k],
            })
        })
    }
    fn firefly_gfx_cursor(mode: i64) {
        with(|g| {
            g.cursor_mode = mode;
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            if let Some(w) = g.win.as_ref() {
                w.set_cursor(mode);
            }
        });
    }
    fn firefly_gfx_pad_count() -> i64 {
        with(|g| g.input.pads.len() as i64)
    }
    fn firefly_gfx_pad_button(pad: i64, name: i64, mode: i64) -> i64 {
        let n = s(name);
        let bt = input::pad_button(&n).unwrap_or_else(|| rt_error(0, &format!("unknown gamepad button '{n}' (A, B, X, Y, LB, RB, LT, RT, Back, Start, Guide, LStick, RStick, DPadUp, DPadDown, DPadLeft, DPadRight)")));
        with(|g| match g.input.pads.get(pad.max(0) as usize) {
            Some(p) => b(match mode {
                0 => p.down[bt],
                1 => p.pressed[bt],
                _ => p.released[bt],
            }),
            None => 0,
        })
    }
    fn firefly_gfx_pad_axis(pad: i64, name: i64) -> f64 {
        let n = s(name);
        let a = input::pad_axis(&n).unwrap_or_else(|| rt_error(0, &format!("unknown gamepad axis '{n}' (LeftX, LeftY, RightX, RightY, LT, RT)")));
        with(|g| g.input.pads.get(pad.max(0) as usize).map(|p| p.axes[a] as f64).unwrap_or(0.0))
    }
    fn firefly_gfx_pad_name(pad: i64) -> i64 {
        let n = with(|g| g.input.pads.get(pad.max(0) as usize).map(|p| if p.connected { p.name.clone() } else { String::new() }).unwrap_or_default());
        mk_string(&n)
    }

    // ---- resources
    fn firefly_gfx_texture_load(path: i64) -> i64 {
        let p = s(path);
        let img = match crate::assets::read(&p).map_err(|e| e.to_string()).and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string())) {
            Ok(i) => i.to_rgba8(),
            Err(e) => rt_error(0, &format!("cannot load texture '{p}': {e}")),
        };
        let (w, h) = img.dimensions();
        with(|g| add_texture(g, w, h, img.into_raw()))
    }
    // An image (PNG/JPEG bytes) -> texture; 0 + last_error on failure. `key` names it (the
    // browser backend looks up images it decoded while preloading).
    fn firefly_gfx_texture_bytes(data: i64, key: i64) -> i64 {
        let _ = key;
        match image::load_from_memory(crate::text::bytes(data)) {
            Ok(i) => {
                let i = i.to_rgba8();
                let (w, h) = i.dimensions();
                with(|g| add_texture(g, w, h, i.into_raw()))
            }
            Err(e) => {
                crate::sys::set_err(e.to_string());
                0
            }
        }
    }
    // Hot reload: replace a texture's pixels from its file (size may change).
    fn firefly_gfx_texture_reload(t: i64, path: i64) -> i64 {
        let p = s(path);
        let Ok(img) = crate::assets::read(&p).map_err(|e| e.to_string()).and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string())) else { return 0 };
        let img = img.to_rgba8();
        let (w, h) = img.dimensions();
        with(|g| {
            let t = tex_check(g, t);
            let ti = &mut g.res.textures[t as usize];
            ti.w = w;
            ti.h = h;
            ti.pending = Some(img.into_raw());
            ti.version += 1;
        });
        1
    }
    // Attach skinning data: 8 floats per vertex (4 joint indices, 4 weights).
    fn firefly_gfx_mesh_skin(m: i64, arr: i64) {
        let a = float_arr(arr);
        with(|g| {
            let m = mesh_check(g, m);
            let mi = &mut g.res.meshes[m as usize];
            if a.len() != mi.data.verts.len() * 8 {
                rt_error(0, &format!("mesh skin data needs 8 floats per vertex ({} vertices, got {} floats)", mi.data.verts.len(), a.len()));
            }
            mi.data.skin = a.chunks_exact(8).map(|c| {
                let mut o = [0f32; 8];
                for (d, x) in o.iter_mut().zip(c) {
                    *d = *x as f32;
                }
                o
            }).collect();
            mi.version += 1;
        });
    }
    // A skinned mesh: model matrix (16 floats) + joint palette (16 floats per joint, at most 64).
    fn firefly_gfx_draw_skinned(m: i64, mat: i64, model_arr: i64, joints_arr: i64, tint: i64) {
        let a = float_arr(model_arr);
        let j = float_arr(joints_arr);
        if a.len() < 16 || j.len() % 16 != 0 {
            rt_error(0, "draw_skinned: needs a 16-float matrix and 16 floats per joint");
        }
        let mut model = [0f32; 16];
        for (o, x) in model.iter_mut().zip(a) {
            *o = *x as f32;
        }
        let n = (j.len() / 16).min(64);
        with(|g| {
            let (m, mat) = (mesh_check(g, m), mat_check(g, mat));
            let cam = g.need_cam3();
            let js = g.frame.joints.len() as u32;
            for c in j.chunks_exact(16).take(n) {
                let mut x = [0f32; 16];
                for (o, v) in x.iter_mut().zip(c) {
                    *o = *v as f32;
                }
                g.frame.joints.push(x);
            }
            let s = g.frame.skinned.len() as u32;
            g.frame.skinned.push((model, color_linear(tint), js, n as u32));
            g.frame.push(Kind::Skinned(m, mat), s, s + 1, cam);
        });
    }
    // Browser builds drive frames from requestAnimationFrame; natively the loop runs in place.
    fn firefly_gfx_run_async(f: i64) -> i64 {
        let _ = f;
        0
    }
    fn firefly_gfx_texture_pixels(w: i64, h: i64, px: i64) -> i64 {
        if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
            rt_error(0, &format!("bad texture size {w}x{h}"));
        }
        let src = int_arr(px);
        let n = (w * h) as usize;
        if src.len() < n {
            rt_error(0, &format!("Texture.from_pixels: {w}x{h} needs {n} colours, got {}", src.len()));
        }
        let mut out = Vec::with_capacity(n * 4);
        for &c in &src[..n] {
            out.extend(color_bytes(c));
        }
        with(|g| add_texture(g, w as u32, h as u32, out))
    }
    fn firefly_gfx_texture_size(t: i64, which: i64) -> i64 {
        with(|g| {
            let t = tex_check(g, t);
            let ti = &g.res.textures[t as usize];
            if which == 0 { ti.w as i64 } else { ti.h as i64 }
        })
    }
    fn firefly_gfx_texture_filter(t: i64, smooth: i64) {
        with(|g| {
            let t = tex_check(g, t);
            let ti = &mut g.res.textures[t as usize];
            ti.nearest = smooth == 0;
            ti.version += 1;
        });
    }
    fn firefly_gfx_target_create(w: i64, h: i64) -> i64 {
        if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            rt_error(0, &format!("bad render target size {w}x{h}"));
        }
        with(|g| {
            g.res.textures.push(TexInfo { w: w as u32, h: h as u32, nearest: g.pixel_art, pending: None, is_target: true, version: 0 });
            (g.res.textures.len() - 1) as i64
        })
    }
    fn firefly_gfx_font_load(path: i64) -> i64 {
        let p = s(path);
        let bytes = crate::allow::read(&p).and_then(std::fs::read).unwrap_or_else(|e| rt_error(0, &format!("cannot load font '{p}': {e}")));
        with(|g| match g.res.fonts.load(&bytes) {
            Ok(i) => i as i64,
            Err(e) => rt_error(0, &format!("cannot load font '{p}': {e}")),
        })
    }
    fn firefly_gfx_text_size(font: i64, t: i64, size: f64, which: i64) -> f64 {
        let txt = s(t);
        with(|g| {
            let (w, h) = g.res.fonts.measure(font.max(0) as u32, &txt, size as f32);
            if which == 0 { w as f64 } else { h as f64 }
        })
    }
    fn firefly_gfx_mesh_primitive(kind: i64, detail: i64) -> i64 {
        let k = s(kind);
        let d = detail.clamp(0, 512) as u32;
        let data = match k.as_str() {
            "cube" => mesh::cube(),
            "plane" => mesh::plane(d.max(1)),
            "sphere" => mesh::sphere(if d == 0 { 32 } else { d }, if d == 0 { 16 } else { (d / 2).max(2) }),
            "cylinder" => mesh::cylinder(if d == 0 { 32 } else { d }),
            _ => rt_error(0, &format!("unknown primitive '{k}' (cube, plane, sphere, cylinder)")),
        };
        with(|g| add_mesh(g, data))
    }
    fn firefly_gfx_mesh_create(verts: i64, idx: i64, normals: i64) -> i64 {
        let v = float_arr(verts);
        let ix = int_arr(idx);
        if v.len() % 8 != 0 {
            rt_error(0, "Mesh: the vertex array needs 8 floats per vertex (x, y, z, nx, ny, nz, u, v)");
        }
        let nv = v.len() / 8;
        let mut data = mesh::MeshData::default();
        for c in v.chunks_exact(8) {
            let mut a = [0f32; 8];
            for (o, x) in a.iter_mut().zip(c) {
                *o = *x as f32;
            }
            data.verts.push(a);
        }
        for &i in ix {
            if i < 0 || i as usize >= nv {
                rt_error(0, &format!("Mesh: index {i} out of range (mesh has {nv} vertices)"));
            }
            data.indices.push(i as u32);
        }
        if data.indices.len() % 3 != 0 {
            rt_error(0, "Mesh: the index count must be a multiple of 3 (triangles)");
        }
        if normals != 0 {
            data.compute_normals();
        }
        with(|g| add_mesh(g, data))
    }
    fn firefly_gfx_mesh_info(m: i64, which: i64) -> i64 {
        with(|g| {
            let m = mesh_check(g, m);
            let d = &g.res.meshes[m as usize].data;
            if which == 0 { d.verts.len() as i64 } else { (d.indices.len() / 3) as i64 }
        })
    }
    fn firefly_gfx_material_create() -> i64 {
        with(|g| {
            g.res.materials.push(MatInfo::default());
            (g.res.materials.len() - 1) as i64
        })
    }
    fn firefly_gfx_material_set(m: i64, prop: i64, v: f64) {
        let p = s(prop);
        with(|g| {
            let m = mat_check(g, m);
            let mi = &mut g.res.materials[m as usize];
            let v32 = v as f32;
            match p.as_str() {
                "metallic" => mi.metallic = v32.clamp(0.0, 1.0),
                "roughness" => mi.roughness = v32.clamp(0.02, 1.0),
                "alpha" => mi.color[3] = v32.clamp(0.0, 1.0),
                "unlit" => mi.unlit = v != 0.0,
                "double_sided" => mi.double_sided = v != 0.0,
                "cast_shadows" => mi.cast_shadows = v != 0.0,
                "wireframe" => mi.wireframe = v != 0.0,
                "uv_scale_x" => mi.uv[0] = v32,
                "uv_scale_y" => mi.uv[1] = v32,
                "uv_offset_x" => mi.uv[2] = v32,
                "uv_offset_y" => mi.uv[3] = v32,
                _ => rt_error(0, &format!("unknown material property '{p}'")),
            }
            mi.version += 1;
        });
    }
    fn firefly_gfx_material_color(m: i64, prop: i64, c: i64) {
        let p = s(prop);
        with(|g| {
            let m = mat_check(g, m);
            let mi = &mut g.res.materials[m as usize];
            let lc = color_linear(c);
            match p.as_str() {
                "color" => mi.color = lc,
                "emissive" => mi.emissive = [lc[0], lc[1], lc[2]],
                _ => rt_error(0, &format!("unknown material colour '{p}'")),
            }
            mi.version += 1;
        });
    }
    fn firefly_gfx_material_texture(m: i64, t: i64) {
        with(|g| {
            let m = mat_check(g, m);
            let t = if t == 0 { 0 } else { tex_check(g, t) };
            let mi = &mut g.res.materials[m as usize];
            mi.tex = t;
            mi.version += 1;
        });
    }
    fn firefly_gfx_material_shader(m: i64, sh: i64) {
        with(|g| {
            let m = mat_check(g, m);
            if sh < 0 || sh as usize >= g.res.shaders.len() {
                rt_error(0, &format!("invalid shader handle {sh}"));
            }
            let mi = &mut g.res.materials[m as usize];
            mi.shader = sh as u32;
            mi.version += 1;
        });
    }
    fn firefly_gfx_shader_create(src: i64) -> i64 {
        let code = s(src);
        with(|g| {
            if let Some(gp) = g.gpu.as_ref() {
                if let Err(e) = gp.validate_user_shader(&code) {
                    rt_error(0, &format!("shader error: {e}"));
                }
            }
            g.res.shaders.push(code);
            (g.res.shaders.len() - 1) as i64
        })
    }

    // ---- 2D state
    fn firefly_gfx_clear(c: i64) {
        with(|g| {
            let t = g.frame.target;
            let lc = color_linear(c);
            g.frame.clears.retain(|(x, _)| *x != t);
            g.frame.clears.push((t, lc));
            if !g.frame.targets.contains(&t) {
                g.frame.targets.push(t);
            }
        });
    }
    fn firefly_gfx_layer(z: i64) {
        with(|g| g.frame.layer = z.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
    }
    fn firefly_gfx_blend(mode: i64) {
        with(|g| g.frame.blend = mode.clamp(0, 3) as u8);
    }
    fn firefly_gfx_camera2d(x: f64, y: f64, zoom: f64, rot: f64) {
        with(|g| {
            g.frame.cams2.push(Cam2 { x: x as f32, y: y as f32, zoom: (zoom as f32).max(1e-6), rot: rot as f32, screen: false });
            g.frame.cam2 = (g.frame.cams2.len() - 1) as u32;
        });
    }
    fn firefly_gfx_camera_reset() {
        with(|g| g.frame.cam2 = 0);
    }
    fn firefly_gfx_begin_target(t: i64) {
        with(|g| {
            let t = tex_check(g, t);
            if !g.res.textures[t as usize].is_target {
                rt_error(0, "begin_target() needs a RenderTarget");
            }
            if g.frame.target_stack.iter().any(|(x, _)| *x == t) || g.frame.target == t {
                rt_error(0, "a render target cannot be drawn into while it is already being drawn into");
            }
            g.frame.target_stack.push((g.frame.target, g.frame.cam2));
            g.frame.target = t;
            g.frame.cam2 = 0;
            if !g.frame.targets.contains(&t) {
                // targets render before whatever samples them: keep them ahead of the screen
                let pos = g.frame.targets.iter().position(|x| *x == 0).unwrap_or(g.frame.targets.len());
                g.frame.targets.insert(pos, t);
            }
        });
    }
    fn firefly_gfx_end_target() {
        with(|g| match g.frame.target_stack.pop() {
            Some((t, c)) => {
                g.frame.target = t;
                g.frame.cam2 = c;
            }
            None => rt_error(0, "end_target() without begin_target()"),
        });
    }

    // ---- 2D drawing
    fn firefly_gfx_sprite(t: i64, sx: f64, sy: f64, sw: f64, sh: f64, x: f64, y: f64, w: f64, h: f64, rot: f64, ox: f64, oy: f64, color: i64, flags: i64) {
        with(|g| {
            let t = tex_check(g, t);
            let ti = &g.res.textures[t as usize];
            let (tw, th) = (ti.w as f32, ti.h as f32);
            let (sw, sh) = (if sw <= 0.0 { tw } else { sw as f32 }, if sh <= 0.0 { th } else { sh as f32 });
            let (sx, sy) = (sx as f32, sy as f32);
            let mut uv = [sx / tw, sy / th, (sx + sw) / tw, (sy + sh) / th];
            if flags & 1 != 0 {
                uv.swap(0, 2);
            }
            if flags & 2 != 0 {
                uv.swap(1, 3);
            }
            let (w, h) = (if w < 0.0 { sw } else { w as f32 }, if h < 0.0 { sh } else { h as f32 });
            g.frame.quad(t, QuadInst { pos: [x as f32, y as f32], size: [w, h], origin: [ox as f32, oy as f32], rot: rot as f32, kind: 0.0, uv, color: color_bytes(color), param: 0.0 });
        });
    }
    fn firefly_gfx_rect(x: f64, y: f64, w: f64, h: f64, rot: f64, ox: f64, oy: f64, color: i64) {
        with(|g| {
            g.frame.quad(TEX_WHITE, QuadInst { pos: [x as f32, y as f32], size: [w as f32, h as f32], origin: [ox as f32, oy as f32], rot: rot as f32, kind: 0.0, uv: [0.0, 0.0, 1.0, 1.0], color: color_bytes(color), param: 0.0 });
        });
    }
    fn firefly_gfx_circle(x: f64, y: f64, r: f64, color: i64, thickness: f64) {
        with(|g| {
            let r = r.max(0.0) as f32;
            let (kind, param) = if thickness > 0.0 && (thickness as f32) < r { (2.0, ((r - thickness as f32) / r).max(0.0)) } else { (1.0, 0.0) };
            g.frame.quad(TEX_WHITE, QuadInst { pos: [x as f32, y as f32], size: [2.0 * r, 2.0 * r], origin: [0.5, 0.5], rot: 0.0, kind, uv: [0.0, 0.0, 1.0, 1.0], color: color_bytes(color), param });
        });
    }
    fn firefly_gfx_line(x1: f64, y1: f64, x2: f64, y2: f64, width: f64, color: i64) {
        with(|g| {
            let (dx, dy) = ((x2 - x1) as f32, (y2 - y1) as f32);
            let len = (dx * dx + dy * dy).sqrt();
            g.frame.quad(TEX_WHITE, QuadInst { pos: [x1 as f32, y1 as f32], size: [len, width.max(0.0) as f32], origin: [0.0, 0.5], rot: dy.atan2(dx), kind: 0.0, uv: [0.0, 0.0, 1.0, 1.0], color: color_bytes(color), param: 0.0 });
        });
    }
    fn firefly_gfx_poly(xs: i64, ys: i64, color: i64) {
        let (xs, ys) = (float_arr(xs), float_arr(ys));
        let pts: Vec<(f32, f32)> = xs.iter().zip(ys).map(|(x, y)| (*x as f32, *y as f32)).collect();
        let tri = triangulate(&pts);
        with(|g| {
            let c = color_bytes(color);
            let s0 = g.frame.tris.len() as u32;
            for i in tri {
                g.frame.tris.push(Vert2 { pos: [pts[i].0, pts[i].1], uv: [0.5, 0.5], color: c });
            }
            let s1 = g.frame.tris.len() as u32;
            if s1 > s0 {
                let cam = g.frame.cam2;
                g.frame.push(Kind::Tris(TEX_WHITE), s0, s1, cam);
            }
        });
    }
    fn firefly_gfx_text_draw(font: i64, t: i64, x: f64, y: f64, size: f64, color: i64) {
        let txt = s(t);
        with(|g| {
            // text inside the virtual-resolution image is rasterised in its pixels; in a render
            // target in the target's pixels; otherwise at the window's DPI scale
            let scale = if g.virt.is_some() || g.frame.target != 0 { 1.0 } else { g.scale };
            let quads = g.res.fonts.layout(font.max(0) as u32, &txt, size as f32, scale);
            let c = color_bytes(color);
            let a = font::ATLAS as f32;
            for q in quads {
                let [sx, sy, sw, sh] = q.src;
                let uv = [sx as f32 / a, sy as f32 / a, (sx + sw) as f32 / a, (sy + sh) as f32 / a];
                g.frame.quad(TEX_FONT, QuadInst { pos: [x as f32 + q.x, y as f32 + q.y], size: [q.w, q.h], origin: [0.0, 0.0], rot: 0.0, kind: 0.0, uv, color: c, param: 0.0 });
            }
        });
    }

    // ---- 3D
    fn firefly_gfx_camera3d(px: f64, py: f64, pz: f64, tx: f64, ty: f64, tz: f64, ux: f64, uy: f64, uz: f64, fov: f64, near: f64, far: f64, ortho: f64) {
        with(|g| {
            let sky = match g.frame.cam3 {
                Some(c) => g.frame.cams3[c as usize].sky,
                None => [[0.0; 4]; 3],
            };
            g.frame.cams3.push(Cam3 {
                eye: [px as f32, py as f32, pz as f32],
                target: [tx as f32, ty as f32, tz as f32],
                up: [ux as f32, uy as f32, uz as f32],
                fov: (fov as f32).clamp(1.0, 179.0).to_radians(),
                near: (near as f32).max(1e-4),
                far: (far as f32).max(near as f32 + 1e-3),
                ortho: ortho.max(0.0) as f32,
                sky,
            });
            g.frame.cam3 = Some((g.frame.cams3.len() - 1) as u32);
        });
    }
    fn firefly_gfx_sky(top: i64, horizon: i64, bottom: i64) {
        with(|g| {
            let cam = g.need_cam3();
            g.frame.cams3[cam as usize].sky = [color_linear(top), color_linear(horizon), color_linear(bottom)];
            g.frame.push(Kind::Sky, 0, 0, cam);
        });
    }
    fn firefly_gfx_ambient(c: i64, k: f64) {
        with(|g| g.frame.ambient = rgb3(color_linear(c), k as f32));
    }
    fn firefly_gfx_dir_light(dx: f64, dy: f64, dz: f64, c: i64, k: f64, shadows: i64) {
        with(|g| {
            if g.frame.dirs.len() >= 4 {
                rt_error(0, "at most 4 directional lights per frame");
            }
            let shadows = shadows != 0 && !g.frame.dirs.iter().any(|d| d.shadows);
            g.frame.dirs.push(DirLight { dir: math::norm([dx as f32, dy as f32, dz as f32]), color: rgb3(color_linear(c), k as f32), shadows });
        });
    }
    fn firefly_gfx_point_light(x: f64, y: f64, z: f64, c: i64, k: f64, range: f64) {
        with(|g| {
            if g.frame.points.len() >= 16 {
                rt_error(0, "at most 16 point lights per frame");
            }
            g.frame.points.push(PointLight { pos: [x as f32, y as f32, z as f32], color: rgb3(color_linear(c), k as f32), range: (range as f32).max(1e-3) });
        });
    }
    fn firefly_gfx_shadow_area(extent: f64) {
        with(|g| g.frame.shadow_extent = extent.max(0.0) as f32);
    }
    fn firefly_gfx_draw_trs(m: i64, mat: i64, px: f64, py: f64, pz: f64, qx: f64, qy: f64, qz: f64, qw: f64, sx: f64, sy: f64, sz: f64, tint: i64) {
        with(|g| {
            let (m, mat) = (mesh_check(g, m), mat_check(g, mat));
            let model = math::trs([px as f32, py as f32, pz as f32], [qx as f32, qy as f32, qz as f32, qw as f32], [sx as f32, sy as f32, sz as f32]);
            push_mesh(g, m, mat, &[model], color_linear(tint));
        });
    }
    fn firefly_gfx_draw_matrix(m: i64, mat: i64, arr: i64, tint: i64) {
        let a = float_arr(arr);
        if a.len() < 16 {
            rt_error(0, "draw_matrix: the matrix needs 16 floats (column-major)");
        }
        let mut model = [0f32; 16];
        for (o, x) in model.iter_mut().zip(a) {
            *o = *x as f32;
        }
        with(|g| {
            let (m, mat) = (mesh_check(g, m), mat_check(g, mat));
            push_mesh(g, m, mat, &[model], color_linear(tint));
        });
    }
    fn firefly_gfx_draw_instances(m: i64, mat: i64, arr: i64, tint: i64) {
        let a = float_arr(arr);
        if a.len() % 16 != 0 {
            rt_error(0, "draw_instances: the array needs 16 floats (a column-major matrix) per instance");
        }
        let models: Vec<M4> = a.chunks_exact(16).map(|c| {
            let mut model = [0f32; 16];
            for (o, x) in model.iter_mut().zip(c) {
                *o = *x as f32;
            }
            model
        }).collect();
        with(|g| {
            let (m, mat) = (mesh_check(g, m), mat_check(g, mat));
            push_mesh(g, m, mat, &models, color_linear(tint));
        });
    }
    fn firefly_gfx_line3d(x1: f64, y1: f64, z1: f64, x2: f64, y2: f64, z2: f64, color: i64) {
        with(|g| push_line3(g, [x1 as f32, y1 as f32, z1 as f32], [x2 as f32, y2 as f32, z2 as f32], color));
    }
    // out = parent * translate(p) * rotate(q) * scale(s); `parent` may be empty (identity).
    fn firefly_gfx_trs_matrix(out: i64, parent: i64, px: f64, py: f64, pz: f64, qx: f64, qy: f64, qz: f64, qw: f64, sx: f64, sy: f64, sz: f64) {
        let p = float_arr(parent);
        let local = math::trs([px as f32, py as f32, pz as f32], [qx as f32, qy as f32, qz as f32, qw as f32], [sx as f32, sy as f32, sz as f32]);
        let m = if p.len() >= 16 {
            let mut pm = [0f32; 16];
            for (o, x) in pm.iter_mut().zip(p) {
                *o = *x as f32;
            }
            math::mul(&pm, &local)
        } else {
            local
        };
        if out == 0 {
            return;
        }
        unsafe {
            let len = *(out as *const i64);
            if len < 16 {
                rt_error(0, "matrix output array needs 16 floats");
            }
            let o = (out as *mut f64).add(1);
            for (i, v) in m.iter().enumerate() {
                *o.add(i) = *v as f64;
            }
        }
    }
    // Project a world point with the current 3D camera to game coordinates: which 0 = x, 1 = y, 2 = depth (< 0 behind).
    fn firefly_gfx_project(x: f64, y: f64, z: f64, which: i64) -> f64 {
        with(|g| {
            let cam = g.need_cam3();
            let (w, h) = g.game_size();
            let vp = gpu::cam3_view_proj(&g.frame.cams3[cam as usize], w / h);
            let c = math::transform_point(&vp, [x as f32, y as f32, z as f32]);
            let iw = if c[3].abs() < 1e-9 { 0.0 } else { 1.0 / c[3] };
            (match which {
                0 => (c[0] * iw * 0.5 + 0.5) * w,
                1 => (0.5 - c[1] * iw * 0.5) * h,
                _ => c[3],
            }) as f64
        })
    }
}

/// Make the event loop and other per-thread state reusable (used by the GUI module too).
pub fn active() -> bool {
    GFX.with(|c| c.borrow().as_ref().is_some_and(|g| g.open))
}

