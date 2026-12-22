// 2D: instanced quads (sprites, glyphs, rectangles, lines, circles) and triangles (polygons).
struct Cam { m: mat4x4<f32>, viewport: vec4<f32> };  // viewport: target size in pixels
@group(0) @binding(0) var<uniform> cam: Cam;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) local: vec2<f32>,
    @location(3) @interpolate(flat) kind: vec3<f32>,  // kind, inner radius, pixels per unit of `local`
};

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_quad(
    @builtin(vertex_index) vi: u32,
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) origin: vec2<f32>,
    @location(3) rot_kind: vec2<f32>,
    @location(4) uv: vec4<f32>,
    @location(5) color: vec4<f32>,
    @location(6) param: f32,
) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));
    let c = corners[vi];
    let p = (c - origin) * size;
    let cs = cos(rot_kind.x);
    let sn = sin(rot_kind.x);
    let world = pos + vec2<f32>(p.x * cs - p.y * sn, p.x * sn + p.y * cs);
    var o: VOut;
    o.pos = cam.m * vec4<f32>(world, 0.0, 1.0);
    o.uv = mix(uv.xy, uv.zw, c);
    o.color = vec4<f32>(to_linear(color.rgb), color.a);
    o.local = c * 2.0 - vec2<f32>(1.0);
    // circle anti-aliasing width: how many pixels one unit of `local` spans (no derivatives)
    let px = length((cam.m * vec4<f32>(size.x * 0.5, 0.0, 0.0, 0.0)).xy) * cam.viewport.x * 0.5;
    o.kind = vec3<f32>(rot_kind.y, param, max(px, 0.5));
    return o;
}

@vertex
fn vs_tri(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>) -> VOut {
    var o: VOut;
    o.pos = cam.m * vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    o.color = vec4<f32>(to_linear(color.rgb), color.a);
    o.local = vec2<f32>(0.0);
    o.kind = vec3<f32>(0.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    if (in.kind.x < 0.5) {
        // sprites, glyphs, rectangles, lines, polygons: the common, cheap path
        return textureSample(tex, samp, in.uv) * in.color;
    }
    let d = length(in.local);
    var a = clamp((1.0 - d) * in.kind.z, 0.0, 1.0);
    if (in.kind.x > 1.5) {
        a = a * clamp((d - in.kind.y) * in.kind.z, 0.0, 1.0);
    }
    return vec4<f32>(in.color.rgb, in.color.a * a);
}
