// 3D: forward-lit meshes (PBR-lite: GGX specular + Lambert diffuse), directional lights
// (one with a PCF shadow map), point lights, ambient, sky gradient, debug lines, wireframes.
// Custom shaders append a `fn shade(s: Surface) -> vec4<f32>`; the default one returns lit(s).

struct Scene {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light_vp: mat4x4<f32>,
    cam_pos: vec4<f32>,      // xyz, w = time in seconds
    ambient: vec4<f32>,
    counts: vec4<f32>,       // x = directional lights, y = point lights, z = shadows on, w = 1 / shadow map size
    sky_top: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_bottom: vec4<f32>,
    dir_dir: array<vec4<f32>, 4>,    // direction the light travels, w = 1 if it casts the shadow
    dir_color: array<vec4<f32>, 4>,
    pt_pos: array<vec4<f32>, 16>,    // w = range
    pt_color: array<vec4<f32>, 16>,
};
@group(0) @binding(0) var<uniform> scene: Scene;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_samp: sampler_comparison;

struct Material {
    color: vec4<f32>,
    emissive: vec4<f32>,
    params: vec4<f32>,       // metallic, roughness, unlit, has texture
    uv: vec4<f32>,           // scale xy, offset zw
};
@group(1) @binding(0) var<uniform> mat: Material;
@group(1) @binding(1) var mtex: texture_2d<f32>;
@group(1) @binding(2) var msamp: sampler;

struct Inst {
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) n0: vec4<f32>,
    @location(8) n1: vec4<f32>,
    @location(9) n2: vec4<f32>,
    @location(10) tint: vec4<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tint: vec4<f32>,
};

/// What a fragment knows: inputs for shade().
struct Surface {
    world: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    albedo: vec4<f32>,     // material colour x texture x instance tint (linear)
    view_dir: vec3<f32>,   // from the surface towards the camera
    time: f32,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, inst: Inst) -> VOut {
    let model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    let w = model * vec4<f32>(pos, 1.0);
    let nm = mat3x3<f32>(inst.n0.xyz, inst.n1.xyz, inst.n2.xyz);
    var o: VOut;
    o.pos = scene.view_proj * w;
    o.world = w.xyz;
    o.normal = nm * normal;
    o.uv = uv * mat.uv.xy + mat.uv.zw;
    o.tint = inst.tint;
    return o;
}

fn shadow_factor(world: vec3<f32>, n: vec3<f32>, l: vec3<f32>) -> f32 {
    let texel = scene.counts.w;
    // normal offset against acne
    let p = scene.light_vp * vec4<f32>(world + n * (texel * 40.0), 1.0);
    let ndc = p.xyz / p.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let bias = max(0.0015 * (1.0 - dot(n, l)), 0.0004);
    let depth = ndc.z - bias;
    var sum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            sum = sum + textureSampleCompareLevel(shadow_map, shadow_samp, uv + vec2<f32>(f32(x), f32(y)) * texel, depth);
        }
    }
    let inside = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && ndc.z <= 1.0;
    return select(1.0, sum / 9.0, inside);
}

const PI: f32 = 3.14159265;

fn brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, albedo: vec3<f32>, metallic: f32, rough: f32) -> vec3<f32> {
    let h = normalize(v + l);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 1e-4);
    let ndh = max(dot(n, h), 0.0);
    let vdh = max(dot(v, h), 0.0);
    let a = rough * rough;
    let a2 = a * a;
    let dd = ndh * ndh * (a2 - 1.0) + 1.0;
    let d = a2 / (PI * dd * dd);
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let g = (ndv / (ndv * (1.0 - k) + k)) * (ndl / (ndl * (1.0 - k) + k));
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vdh, 5.0);
    let spec = d * g * f / max(4.0 * ndv * ndl, 1e-4);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    return (kd * albedo / PI + spec) * ndl * PI;
}

/// The built-in lighting for a surface.
fn lit(s: Surface) -> vec4<f32> {
    if (mat.params.z > 0.5) {
        return vec4<f32>(s.albedo.rgb + mat.emissive.rgb, s.albedo.a);
    }
    let n = s.normal;
    let v = s.view_dir;
    let metallic = mat.params.x;
    let rough = mat.params.y;
    // hemisphere ambient: a little brighter from above
    var col = scene.ambient.rgb * s.albedo.rgb * (0.75 + 0.25 * n.y) * (1.0 - 0.5 * metallic);
    let nd = i32(scene.counts.x);
    for (var i = 0; i < nd; i = i + 1) {
        let l = -normalize(scene.dir_dir[i].xyz);
        var sh = 1.0;
        if (scene.dir_dir[i].w > 0.5 && scene.counts.z > 0.5) {
            sh = shadow_factor(s.world, n, l);
        }
        col = col + brdf(n, v, l, s.albedo.rgb, metallic, rough) * scene.dir_color[i].rgb * sh;
    }
    let np = i32(scene.counts.y);
    for (var i = 0; i < np; i = i + 1) {
        let d = scene.pt_pos[i].xyz - s.world;
        let dist = length(d);
        let range = scene.pt_pos[i].w;
        let l = d / max(dist, 1e-4);
        let fall = clamp(1.0 - pow(dist / range, 4.0), 0.0, 1.0);
        let att = fall * fall / (1.0 + dist * dist);
        col = col + brdf(n, v, l, s.albedo.rgb, metallic, rough) * scene.pt_color[i].rgb * att;
    }
    return vec4<f32>(col + mat.emissive.rgb, s.albedo.a);
}

@fragment
fn fs_main(in: VOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var albedo = mat.color * in.tint;
    let t = textureSample(mtex, msamp, in.uv);
    if (mat.params.w > 0.5) {
        albedo = albedo * t;
    }
    var n = normalize(in.normal);
    if (!front) {
        n = -n;
    }
    var s: Surface;
    s.world = in.world;
    s.normal = n;
    s.uv = in.uv;
    s.albedo = albedo;
    s.view_dir = normalize(scene.cam_pos.xyz - in.world);
    s.time = scene.cam_pos.w;
    let c = shade(s);
    if (c.a <= 0.003) {
        discard;
    }
    return c;
}

// ---- wireframe (edges of the mesh in the material colour)
@vertex
fn vs_wire(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, inst: Inst) -> VOut {
    let model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    let w = model * vec4<f32>(pos, 1.0);
    var o: VOut;
    o.pos = scene.view_proj * w;
    o.world = w.xyz;
    o.normal = normal;
    o.uv = uv;
    o.tint = inst.tint;
    return o;
}

@fragment
fn fs_wire(in: VOut) -> @location(0) vec4<f32> {
    return mat.color * in.tint;
}

// ---- debug lines
struct LOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_line(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> LOut {
    var o: LOut;
    o.pos = scene.view_proj * vec4<f32>(pos, 1.0);
    o.color = vec4<f32>(to_linear(color.rgb), color.a);
    return o;
}

@fragment
fn fs_line(in: LOut) -> @location(0) vec4<f32> {
    return in.color;
}

// ---- sky gradient (full-screen triangle behind everything)
struct SOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) vi: u32) -> SOut {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    var o: SOut;
    o.pos = vec4<f32>(x, y, 1.0, 1.0);
    o.ndc = vec2<f32>(x, y);
    return o;
}

@fragment
fn fs_sky(in: SOut) -> @location(0) vec4<f32> {
    let far = scene.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let near = scene.inv_view_proj * vec4<f32>(in.ndc, 0.0, 1.0);
    let dir = normalize(far.xyz / far.w - near.xyz / near.w);
    let up = dir.y;
    var c = mix(scene.sky_horizon, scene.sky_top, pow(clamp(up, 0.0, 1.0), 0.6));
    if (up < 0.0) {
        c = mix(scene.sky_horizon, scene.sky_bottom, pow(clamp(-up, 0.0, 1.0), 0.5));
    }
    return vec4<f32>(c.rgb, 1.0);
}

// ---- skinned meshes (glTF skins): up to 4 joints per vertex, 64 joints per draw
@group(2) @binding(0) var<uniform> joints: array<mat4x4<f32>, 64>;

@vertex
fn vs_skinned(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, inst: Inst, @location(11) jidx: vec4<f32>, @location(12) jw: vec4<f32>) -> VOut {
    let skin = joints[u32(jidx.x)] * jw.x + joints[u32(jidx.y)] * jw.y + joints[u32(jidx.z)] * jw.z + joints[u32(jidx.w)] * jw.w;
    let model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    let w = model * (skin * vec4<f32>(pos, 1.0));
    let nm = mat3x3<f32>(inst.n0.xyz, inst.n1.xyz, inst.n2.xyz);
    let sn = (skin * vec4<f32>(normal, 0.0)).xyz;
    var o: VOut;
    o.pos = scene.view_proj * w;
    o.world = w.xyz;
    o.normal = nm * sn;
    o.uv = uv * mat.uv.xy + mat.uv.zw;
    o.tint = inst.tint;
    return o;
}
