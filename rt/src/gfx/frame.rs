//! What a frame records: draw commands in call order plus the instance/vertex data they
//! point into. The GPU backend (gpu.rs) sorts commands by (render target, layer), batches
//! them and draws; without a GPU (null mode) the frame is only counted and dropped.

use super::math::M4;
use bytemuck::{Pod, Zeroable};

/// One 2D quad: a sprite, a glyph, a rectangle, a line segment or a circle.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct QuadInst {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub origin: [f32; 2],
    pub rot: f32,
    /// 0 textured, 1 filled circle, 2 ring (param = inner radius / outer radius)
    pub kind: f32,
    pub uv: [f32; 4],
    pub color: [u8; 4],
    pub param: f32,
}

/// Vertex of 2D triangles (polygons).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vert2 {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

/// Vertex of 3D debug lines.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LineVert {
    pub pos: [f32; 3],
    pub color: [u8; 4],
}

/// Per-instance data of a 3D mesh draw.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct MeshInst {
    pub model: [f32; 16],
    pub nrm: [[f32; 4]; 3],
    pub tint: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// instanced quads [start, end) of `quads`, texture id
    Quads(u32),
    /// vertices [start, end) of `tris`, texture id
    Tris(u32),
    /// mesh models [start, end) of `models`, (mesh, material)
    Mesh(u32, u32),
    /// skinned meshes: entries [start, end) of `skinned`, (mesh, material)
    Skinned(u32, u32),
    /// vertices [start, end) of `lines`
    Lines,
    Sky,
}

#[derive(Clone, Copy, Debug)]
pub struct Cmd {
    pub target: u32,
    pub layer: i32,
    pub blend: u8,
    pub cam: u32,
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy)]
pub struct Cam2 {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
    pub rot: f32,
    /// screen space (no camera): pixels from the target's top-left corner
    pub screen: bool,
}

#[derive(Clone, Copy)]
pub struct Cam3 {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    /// > 0: orthographic, this many world units tall
    pub ortho: f32,
    pub sky: [[f32; 4]; 3],
}

#[derive(Clone, Copy)]
pub struct DirLight {
    pub dir: [f32; 3],
    pub color: [f32; 3],
    pub shadows: bool,
}

#[derive(Clone, Copy)]
pub struct PointLight {
    pub pos: [f32; 3],
    pub color: [f32; 3],
    pub range: f32,
}

#[derive(Default)]
pub struct Frame {
    pub cmds: Vec<Cmd>,
    pub quads: Vec<QuadInst>,
    pub tris: Vec<Vert2>,
    pub lines: Vec<LineVert>,
    pub models: Vec<(M4, [f32; 4])>,
    /// skinned draws: (model matrix, tint, first joint in `joints`, joint count)
    pub skinned: Vec<(M4, [f32; 4], u32, u32)>,
    /// joint palettes of skinned draws (model-space matrices)
    pub joints: Vec<M4>,
    pub cams2: Vec<Cam2>,
    pub cams3: Vec<Cam3>,
    /// render targets in order of first use (texture ids); 0 = the screen
    pub targets: Vec<u32>,
    /// clear colour per target id (linear RGBA)
    pub clears: Vec<(u32, [f32; 4])>,
    pub ambient: [f32; 3],
    pub dirs: Vec<DirLight>,
    pub points: Vec<PointLight>,
    pub shadow_extent: f32,
    // current state
    pub target: u32,
    pub target_stack: Vec<(u32, u32)>,
    pub layer: i32,
    pub blend: u8,
    pub cam2: u32,
    pub cam3: Option<u32>,
}

impl Frame {
    pub fn reset(&mut self) {
        self.cmds.clear();
        self.quads.clear();
        self.tris.clear();
        self.lines.clear();
        self.models.clear();
        self.skinned.clear();
        self.joints.clear();
        self.cams2.clear();
        self.cams2.push(Cam2 { x: 0.0, y: 0.0, zoom: 1.0, rot: 0.0, screen: true });
        self.cams3.clear();
        self.targets.clear();
        self.clears.clear();
        self.ambient = [0.08, 0.08, 0.1];
        self.dirs.clear();
        self.points.clear();
        self.shadow_extent = 0.0;
        self.target = 0;
        self.target_stack.clear();
        self.layer = 0;
        self.blend = 0;
        self.cam2 = 0;
        self.cam3 = None;
    }

    /// Append a command, merging it into the previous one when the state matches and the
    /// ranges are contiguous (this is what turns 10 000 sprite calls into one draw).
    pub fn push(&mut self, kind: Kind, start: u32, end: u32, cam: u32) {
        if let Some(l) = self.cmds.last_mut() {
            if l.target == self.target && l.layer == self.layer && l.blend == self.blend && l.cam == cam && l.kind == kind && l.end == start && !matches!(kind, Kind::Sky) {
                l.end = end;
                return;
            }
        }
        if !self.targets.contains(&self.target) {
            self.targets.push(self.target);
        }
        self.cmds.push(Cmd { target: self.target, layer: self.layer, blend: self.blend, cam, kind, start, end });
    }

    pub fn quad(&mut self, tex: u32, q: QuadInst) {
        let s = self.quads.len() as u32;
        self.quads.push(q);
        self.push(Kind::Quads(tex), s, s + 1, self.cam2);
    }
}
