// Depth-only pass for the directional light's shadow map.
struct Light { vp: mat4x4<f32> };
@group(0) @binding(0) var<uniform> light: Light;

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(3) m0: vec4<f32>, @location(4) m1: vec4<f32>, @location(5) m2: vec4<f32>, @location(6) m3: vec4<f32>) -> @builtin(position) vec4<f32> {
    let model = mat4x4<f32>(m0, m1, m2, m3);
    return light.vp * model * vec4<f32>(pos, 1.0);
}

@group(1) @binding(0) var<uniform> joints: array<mat4x4<f32>, 64>;

@vertex
fn vs_skinned(@location(0) pos: vec3<f32>, @location(3) m0: vec4<f32>, @location(4) m1: vec4<f32>, @location(5) m2: vec4<f32>, @location(6) m3: vec4<f32>, @location(11) jidx: vec4<f32>, @location(12) jw: vec4<f32>) -> @builtin(position) vec4<f32> {
    let skin = joints[u32(jidx.x)] * jw.x + joints[u32(jidx.y)] * jw.y + joints[u32(jidx.z)] * jw.z + joints[u32(jidx.w)] * jw.w;
    let model = mat4x4<f32>(m0, m1, m2, m3);
    return light.vp * model * skin * vec4<f32>(pos, 1.0);
}
