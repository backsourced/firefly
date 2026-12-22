//! CPU-side mesh data: vertices are [px, py, pz, nx, ny, nz, u, v]; triangles are
//! counter-clockwise when seen from the front. Built-in primitives are unit sized and
//! centred on the origin: cube 1x1x1, sphere and cylinder of diameter 1 and height 1,
//! plane 1x1 in the XZ plane facing +Y.

use super::math::{cross, norm, sub};
use std::f32::consts::PI;

pub type Vertex = [f32; 8];

#[derive(Clone, Default)]
pub struct MeshData {
    pub verts: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// skinning: per vertex 4 joint indices (as floats) + 4 weights; empty if not skinned
    pub skin: Vec<[f32; 8]>,
}

impl MeshData {
    /// Unique edges of every triangle (index pairs), for wireframe drawing.
    pub fn edges(&self) -> Vec<u32> {
        let mut set = std::collections::HashSet::new();
        let mut out = Vec::new();
        for t in self.indices.chunks_exact(3) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                // merge edges of vertices at the same position (duplicated for normals/uvs)
                let key = (self.pos_key(a.min(b)), self.pos_key(a.max(b)));
                let key = if key.0 <= key.1 { key } else { (key.1, key.0) };
                if set.insert(key) {
                    out.push(a);
                    out.push(b);
                }
            }
        }
        out
    }
    fn pos_key(&self, i: u32) -> [i32; 3] {
        let v = &self.verts[i as usize];
        [(v[0] * 1e4).round() as i32, (v[1] * 1e4).round() as i32, (v[2] * 1e4).round() as i32]
    }

    /// Smooth normals from the triangles (area weighted).
    pub fn compute_normals(&mut self) {
        for v in self.verts.iter_mut() {
            v[3] = 0.0;
            v[4] = 0.0;
            v[5] = 0.0;
        }
        for t in self.indices.chunks_exact(3) {
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            if a >= self.verts.len() || b >= self.verts.len() || c >= self.verts.len() {
                continue;
            }
            let p = |i: usize| [self.verts[i][0], self.verts[i][1], self.verts[i][2]];
            let n = cross(sub(p(b), p(a)), sub(p(c), p(a)));
            for i in [a, b, c] {
                self.verts[i][3] += n[0];
                self.verts[i][4] += n[1];
                self.verts[i][5] += n[2];
            }
        }
        for v in self.verts.iter_mut() {
            let n = norm([v[3], v[4], v[5]]);
            v[3] = n[0];
            v[4] = n[1];
            v[5] = n[2];
        }
    }

    pub fn bounds_radius(&self) -> f32 {
        self.verts.iter().map(|v| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()).fold(0.0, f32::max)
    }
}

pub fn cube() -> MeshData {
    let mut m = MeshData::default();
    // (normal, u axis, v axis)
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ];
    for (n, u, v) in faces {
        let base = m.verts.len() as u32;
        for (su, sv) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let p = [0.5 * (n[0] + su * u[0] + sv * v[0]), 0.5 * (n[1] + su * u[1] + sv * v[1]), 0.5 * (n[2] + su * u[2] + sv * v[2])];
            m.verts.push([p[0], p[1], p[2], n[0], n[1], n[2], (su + 1.0) / 2.0, (1.0 - sv) / 2.0]);
        }
        m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    m
}

pub fn plane(subdiv: u32) -> MeshData {
    let n = subdiv.max(1);
    let mut m = MeshData::default();
    for j in 0..=n {
        for i in 0..=n {
            let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
            m.verts.push([u - 0.5, 0.0, v - 0.5, 0.0, 1.0, 0.0, u, v]);
        }
    }
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            let (b, c, d) = (a + 1, a + n + 1, a + n + 2);
            m.indices.extend([a, c, b, b, c, d]);
        }
    }
    m
}

pub fn sphere(segments: u32, rings: u32) -> MeshData {
    let (seg, rings) = (segments.max(3), rings.max(2));
    let mut m = MeshData::default();
    for r in 0..=rings {
        let phi = PI * r as f32 / rings as f32; // 0 at the top
        for s in 0..=seg {
            let th = 2.0 * PI * s as f32 / seg as f32;
            let n = [phi.sin() * th.cos(), phi.cos(), -phi.sin() * th.sin()];
            m.verts.push([n[0] * 0.5, n[1] * 0.5, n[2] * 0.5, n[0], n[1], n[2], s as f32 / seg as f32, r as f32 / rings as f32]);
        }
    }
    for r in 0..rings {
        for s in 0..seg {
            let a = r * (seg + 1) + s;
            let (b, c, d) = (a + 1, a + seg + 1, a + seg + 2);
            if r != 0 {
                m.indices.extend([a, c, b]);
            }
            if r != rings - 1 {
                m.indices.extend([b, c, d]);
            }
        }
    }
    m
}

pub fn cylinder(segments: u32) -> MeshData {
    let seg = segments.max(3);
    let mut m = MeshData::default();
    for s in 0..=seg {
        let th = 2.0 * PI * s as f32 / seg as f32;
        let (x, z) = (th.cos(), -th.sin());
        let u = s as f32 / seg as f32;
        m.verts.push([x * 0.5, -0.5, z * 0.5, x, 0.0, z, u, 1.0]);
        m.verts.push([x * 0.5, 0.5, z * 0.5, x, 0.0, z, u, 0.0]);
    }
    for s in 0..seg {
        let a = s * 2;
        m.indices.extend([a, a + 2, a + 1, a + 1, a + 2, a + 3]);
    }
    for (y, ny) in [(0.5f32, 1.0f32), (-0.5, -1.0)] {
        let centre = m.verts.len() as u32;
        m.verts.push([0.0, y, 0.0, 0.0, ny, 0.0, 0.5, 0.5]);
        for s in 0..=seg {
            let th = 2.0 * PI * s as f32 / seg as f32;
            let (x, z) = (th.cos(), -th.sin());
            m.verts.push([x * 0.5, y, z * 0.5, 0.0, ny, 0.0, 0.5 + x * 0.5, 0.5 + z * 0.5]);
        }
        for s in 0..seg {
            let (a, b) = (centre + 1 + s, centre + 2 + s);
            if ny > 0.0 {
                m.indices.extend([centre, a, b]);
            } else {
                m.indices.extend([centre, b, a]);
            }
        }
    }
    m
}
