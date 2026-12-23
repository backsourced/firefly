//! GPU renderer of the component UI (wgpu: Vulkan / Metal / DX12, loaded at run time).
//!
//! Every display item becomes one instance of a unit quad; the fragment shader evaluates a
//! signed distance (rounded rectangles, borders, soft shadows, line segments, circle outlines)
//! or samples the glyph atlas / an image, and clips to the item's clip rectangle. Consecutive
//! items that use the same image are one instanced draw call, so a typical window is 1-3 draw
//! calls. Glyphs are rasterised at the physical size (DPI aware) into an R8 atlas.
//! Blending happens in gamma space (a non-sRGB target), like browsers and the software path.

use super::css::Rgba;
use super::paint::{image, DItem, Item};
use super::text;
use crate::gfx::gpu::block_on;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

const ATLAS: u32 = 2048;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Inst {
    rect: [f32; 4],
    clip: [f32; 4],
    color: [f32; 4],
    p: [f32; 4], // radius, border width, blur, mode
    uv: [f32; 4],
    seg: [f32; 4],
}

const SHADER: &str = r#"
struct U { size: vec2<f32>, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var nearest: sampler;
@group(2) @binding(0) var img: texture_2d<f32>;
@group(2) @binding(1) var linear: sampler;

struct Inst {
    @location(0) rect: vec4<f32>, @location(1) clip: vec4<f32>, @location(2) color: vec4<f32>,
    @location(3) p: vec4<f32>, @location(4) uv: vec4<f32>, @location(5) seg: vec4<f32>,
};
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) rect: vec4<f32>, @location(1) clip: vec4<f32>, @location(2) color: vec4<f32>,
    @location(3) p: vec4<f32>, @location(4) uv: vec2<f32>, @location(5) seg: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    var corners = array<vec2<f32>, 6>(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0));
    let c = corners[vi];
    let mode = i.p.w;
    var pad = 0.0;
    if (mode < 1.5 || mode > 3.5) { pad = i.p.z + i.p.y + 1.5; }
    let xy = i.rect.xy - vec2(pad) + c * (i.rect.zw + vec2(2.0 * pad));
    var o: VOut;
    o.pos = vec4(xy.x / u.size.x * 2.0 - 1.0, 1.0 - xy.y / u.size.y * 2.0, 0.0, 1.0);
    o.rect = i.rect;
    o.clip = i.clip;
    o.color = i.color;
    o.p = i.p;
    o.seg = i.seg;
    let t = (xy - i.rect.xy) / max(i.rect.zw, vec2(0.0001));
    o.uv = mix(i.uv.xy, i.uv.zw, t);
    return o;
}

fn rrect_sd(px: vec2<f32>, r: vec4<f32>, rad_in: f32) -> f32 {
    let half = r.zw * 0.5;
    let c = r.xy + half;
    let rad = clamp(rad_in, 0.0, min(half.x, half.y));
    let q = abs(px - c) - (half - vec2(rad));
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - rad;
}

fn seg_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let d = b - a;
    let l2 = dot(d, d);
    var t = 0.0;
    if (l2 > 0.0) { t = clamp(dot(p - a, d) / l2, 0.0, 1.0); }
    return length(a + t * d - p);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let px = v.pos.xy;
    if (px.x < v.clip.x || px.y < v.clip.y || px.x >= v.clip.x + v.clip.z || px.y >= v.clip.y + v.clip.w) { discard; }
    let mode = v.p.w;
    var a = 1.0;
    if (mode < 0.5) {
        let sd = rrect_sd(px, v.rect, v.p.x);
        if (v.p.y > 0.0) {
            let w = v.p.y;
            let inner = vec4(v.rect.xy + vec2(w), v.rect.zw - vec2(2.0 * w));
            a = clamp(0.5 - sd, 0.0, 1.0) - clamp(0.5 - rrect_sd(px, inner, max(v.p.x - w, 0.0)), 0.0, 1.0);
        } else {
            a = clamp(0.5 - sd, 0.0, 1.0);
        }
    } else if (mode < 1.5) {
        let b = max(v.p.z, 0.5);
        let t = clamp((rrect_sd(px, v.rect, v.p.x) + b * 0.5) / b, 0.0, 1.0);
        a = 1.0 - t * t * (3.0 - 2.0 * t);
    } else if (mode < 2.5) {
        a = textureSampleLevel(atlas, nearest, v.uv, 0.0).r;
    } else if (mode < 3.5) {
        let c = textureSampleLevel(img, linear, v.uv, 0.0);
        return vec4(c.rgb, c.a * v.color.a);
    } else if (mode < 4.5) {
        a = clamp(v.p.y * 0.5 + 0.5 - seg_dist(px, v.seg.xy, v.seg.zw), 0.0, 1.0);
    } else {
        let d = length(px - v.seg.xy);
        a = clamp(v.p.y * 0.5 + 0.5 - abs(d - v.seg.z), 0.0, 1.0);
    }
    return vec4(v.color.rgb, v.color.a * a);
}
"#;

struct Shared {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    bgl0: wgpu::BindGroupLayout,
    bgl1: wgpu::BindGroupLayout,
    bgl2: wgpu::BindGroupLayout,
    ubuf: wgpu::Buffer,
    bind0: wgpu::BindGroup,
    atlas: wgpu::Texture,
    bind1: wgpu::BindGroup,
    linear: wgpu::Sampler,
    white: wgpu::BindGroup,
    images: HashMap<String, (u32, wgpu::BindGroup)>,
    glyphs: HashMap<(u8, char, u32), [f32; 6]>, // u0 v0 u1 v1, w h, plus offsets in Inst
    glyph_off: HashMap<(u8, char, u32), (i32, i32)>,
    shelf: (u32, u32, u32), // x, y, row height
    ibuf: wgpu::Buffer,
    icap: u64,
}

thread_local! {
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn shared_new(surface: Option<&wgpu::Surface<'static>>, instance: Option<wgpu::Instance>) -> Result<Shared, String> {
    let instance = instance.unwrap_or_else(new_instance);
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::LowPower, force_fallback_adapter: false, compatible_surface: surface }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("firefly-ui"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        trace: wgpu::Trace::Off,
    }))
    .map_err(|e| format!("cannot open the GPU device: {e}"))?;
    let tex_entry = |b: u32| wgpu::BindGroupLayoutEntry {
        binding: b,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    };
    let samp_entry = |b: u32| wgpu::BindGroupLayoutEntry { binding: b, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
    let bgl0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ui-u"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        }],
    });
    let bgl1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("ui-atlas"), entries: &[tex_entry(0), samp_entry(1)] });
    let bgl2 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("ui-img"), entries: &[tex_entry(0), samp_entry(1)] });
    let ubuf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("ui-u"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let bind0 = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl0, entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }] });
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ui-atlas"),
        size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let nearest = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let linear = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
    let av = atlas.create_view(&Default::default());
    let bind1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl1,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&av) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&nearest) }],
    });
    let white = image_bind(&device, &queue, &bgl2, &linear, 1, 1, &[255, 255, 255, 255]);
    let icap = 4096u64;
    let ibuf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("ui-inst"), size: icap * std::mem::size_of::<Inst>() as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    Ok(Shared {
        instance,
        adapter,
        device,
        queue,
        pipelines: HashMap::new(),
        bgl0,
        bgl1,
        bgl2,
        ubuf,
        bind0,
        atlas,
        bind1,
        linear,
        white,
        images: HashMap::new(),
        glyphs: HashMap::new(),
        glyph_off: HashMap::new(),
        shelf: (0, 0, 0),
        ibuf,
        icap,
    })
}

fn new_instance() -> wgpu::Instance {
    let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY);
    wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, flags: wgpu::InstanceFlags::from_env_or_default(), ..Default::default() })
}

fn image_bind(device: &wgpu::Device, queue: &wgpu::Queue, bgl: &wgpu::BindGroupLayout, samp: &wgpu::Sampler, w: u32, h: u32, px: &[u8]) -> wgpu::BindGroup {
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ui-img"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        px,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    let v = t.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: bgl,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&v) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(samp) }],
    })
}

impl Shared {
    fn pipeline(&mut self, fmt: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        if !self.pipelines.contains_key(&fmt) {
            let m = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("ui"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
            let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&self.bgl0, &self.bgl1, &self.bgl2], push_constant_ranges: &[] });
            let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4];
            let p = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &m,
                    entry_point: Some("vs"),
                    buffers: &[wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Inst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attrs }],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &m,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: fmt,
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });
            self.pipelines.insert(fmt, p);
        }
        &self.pipelines[&fmt]
    }

    /// Atlas slot of a glyph at physical size `px` (uploads it on first use).
    fn glyph(&mut self, font: u8, c: char, px: f32) -> Option<([f32; 6], (i32, i32))> {
        let key = (font, c, (px * 4.0).round() as u32);
        if let Some(g) = self.glyphs.get(&key) {
            return Some((*g, self.glyph_off[&key]));
        }
        let g = text::glyph(font, c, px);
        let (w, h) = (g.w as u32, g.h as u32);
        if w == 0 || h == 0 {
            self.glyphs.insert(key, [0.0; 6]);
            self.glyph_off.insert(key, (0, 0));
            return Some(([0.0; 6], (0, 0)));
        }
        let (mut x, mut y, mut rh) = self.shelf;
        if x + w + 1 > ATLAS {
            x = 0;
            y += rh + 1;
            rh = 0;
        }
        if y + h + 1 > ATLAS {
            // full: start over (the frame re-uploads what it needs)
            self.glyphs.clear();
            self.glyph_off.clear();
            self.shelf = (0, 0, 0);
            return None;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.atlas, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &g.bitmap,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let a = ATLAS as f32;
        let slot = [x as f32 / a, y as f32 / a, (x + w) as f32 / a, (y + h) as f32 / a, w as f32, h as f32];
        self.shelf = (x + w + 1, y, rh.max(h));
        self.glyphs.insert(key, slot);
        self.glyph_off.insert(key, (g.xmin, g.ymin + g.h as i32));
        Some((slot, (g.xmin, g.ymin + g.h as i32)))
    }

    fn image_group(&mut self, src: &str) -> Option<()> {
        if self.images.contains_key(src) {
            return Some(());
        }
        let img = image(src)?;
        let b = image_bind(&self.device, &self.queue, &self.bgl2, &self.linear, img.w, img.h, &img.px);
        self.images.insert(src.to_string(), (img.version, b));
        Some(())
    }

    /// Instances for a display list; returns (instances, draw ranges with their image).
    fn build(&mut self, items: &[DItem], s: f32) -> (Vec<Inst>, Vec<(u32, u32, Option<String>)>) {
        let mut out: Vec<Inst> = Vec::with_capacity(items.len() * 2);
        let mut runs: Vec<(u32, u32, Option<String>)> = Vec::new();
        let col = |c: Rgba| [c.r, c.g, c.b, c.a];
        let mut cur_img: Option<String> = None;
        let mut run_start = 0u32;
        for d in items {
            let clip = [(d.clip.x * s).round(), (d.clip.y * s).round(), (d.clip.w * s).round(), (d.clip.h * s).round()];
            let base = Inst { rect: [0.0; 4], clip, color: [0.0; 4], p: [0.0; 4], uv: [0.0; 4], seg: [0.0; 4] };
            let r4 = |r: &super::dom::Rect| [r.x * s, r.y * s, r.w * s, r.h * s];
            let want_img = if let Item::Image { src, .. } = &d.item { Some(src.clone()) } else { None };
            if want_img.is_some() && want_img != cur_img {
                if out.len() as u32 > run_start {
                    runs.push((run_start, out.len() as u32, cur_img.clone()));
                }
                run_start = out.len() as u32;
                cur_img = want_img.clone();
            }
            match &d.item {
                Item::Rect { r, radius, color } => out.push(Inst { rect: r4(r), color: col(*color), p: [radius * s, 0.0, 0.0, 0.0], ..base }),
                Item::Ring { r, radius, width, color } => out.push(Inst { rect: r4(r), color: col(*color), p: [radius * s, (width * s).max(1.0), 0.0, 0.0], ..base }),
                Item::Shadow { r, radius, blur, color } => out.push(Inst { rect: r4(r), color: col(*color), p: [radius * s, 0.0, blur * s, 1.0], ..base }),
                Item::Line { x1, y1, x2, y2, width, color } => {
                    let (a, b) = ((x1 * s, y1 * s), (x2 * s, y2 * s));
                    let rect = [a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs()];
                    out.push(Inst { rect, color: col(*color), p: [0.0, (width * s).max(1.0), 0.0, 4.0], seg: [a.0, a.1, b.0, b.1], ..base });
                }
                Item::Circle { cx, cy, r, width, color } => {
                    let rect = [(cx - r) * s, (cy - r) * s, 2.0 * r * s, 2.0 * r * s];
                    if *width <= 0.0 {
                        out.push(Inst { rect, color: col(*color), p: [r * s, 0.0, 0.0, 0.0], ..base });
                    } else {
                        out.push(Inst { rect, color: col(*color), p: [0.0, (width * s).max(1.0), 0.0, 5.0], seg: [cx * s, cy * s, r * s, 0.0], ..base });
                    }
                }
                Item::Poly { pts, color } => {
                    // horizontal spans per pixel row (even-odd)
                    let p: Vec<(f32, f32)> = pts.iter().map(|(x, y)| (x * s, y * s)).collect();
                    if p.len() < 3 {
                        continue;
                    }
                    let y0 = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i32;
                    let y1 = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i32;
                    for py in y0..y1 {
                        let yy = py as f32 + 0.5;
                        let mut xs: Vec<f32> = Vec::new();
                        for i in 0..p.len() {
                            let (a, b) = (p[i], p[(i + 1) % p.len()]);
                            if (a.1 <= yy) != (b.1 <= yy) {
                                xs.push(a.0 + (yy - a.1) / (b.1 - a.1) * (b.0 - a.0));
                            }
                        }
                        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                        for pair in xs.chunks(2) {
                            if pair.len() == 2 && pair[1] > pair[0] {
                                out.push(Inst { rect: [pair[0], py as f32, pair[1] - pair[0], 1.0], color: col(*color), ..base });
                            }
                        }
                    }
                }
                Item::Text { font, size, color, glyphs } => {
                    let px = size * s;
                    for (c, x, y) in glyphs {
                        let Some((slot, (xmin, top))) = self.glyph(*font, *c, px) else { continue };
                        if slot[4] == 0.0 {
                            continue;
                        }
                        let gx = (x * s + xmin as f32).round();
                        let gy = (y * s).round() - top as f32;
                        out.push(Inst { rect: [gx, gy, slot[4], slot[5]], color: col(*color), p: [0.0, 0.0, 0.0, 2.0], uv: [slot[0], slot[1], slot[2], slot[3]], ..base });
                    }
                }
                Item::Image { r, src, alpha } => {
                    if self.image_group(src).is_some() {
                        out.push(Inst { rect: r4(r), color: [1.0, 1.0, 1.0, *alpha], p: [0.0, 0.0, 0.0, 3.0], uv: [0.0, 0.0, 1.0, 1.0], ..base });
                    }
                }
            }
        }
        if out.len() as u32 > run_start {
            runs.push((run_start, out.len() as u32, cur_img));
        }
        (out, runs)
    }

    fn draw(&mut self, items: &[DItem], target: &wgpu::TextureView, fmt: wgpu::TextureFormat, size: (u32, u32), scale: f32, clear: Rgba) {
        let (mut inst, mut runs) = self.build(items, scale);
        if self.glyphs.is_empty() && items.iter().any(|d| matches!(d.item, Item::Text { .. })) {
            // the atlas was reset during the build: build again
            let r = self.build(items, scale);
            inst = r.0;
            runs = r.1;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&inst);
        if inst.len() as u64 > self.icap {
            self.icap = (inst.len() as u64).next_power_of_two();
            self.ibuf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("ui-inst"), size: self.icap * std::mem::size_of::<Inst>() as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        }
        if !bytes.is_empty() {
            self.queue.write_buffer(&self.ibuf, 0, bytes);
        }
        self.queue.write_buffer(&self.ubuf, 0, bytemuck::cast_slice(&[size.0 as f32, size.1 as f32, 0.0, 0.0]));
        self.pipeline(fmt);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: clear.r as f64, g: clear.g as f64, b: clear.b as f64, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rp.set_pipeline(&self.pipelines[&fmt]);
            rp.set_bind_group(0, &self.bind0, &[]);
            rp.set_bind_group(1, &self.bind1, &[]);
            rp.set_vertex_buffer(0, self.ibuf.slice(..));
            for (a, b, img) in &runs {
                let g = match img {
                    Some(src) => self.images.get(src).map(|x| &x.1).unwrap_or(&self.white),
                    None => &self.white,
                };
                rp.set_bind_group(2, g, &[]);
                rp.draw(0..6, *a..*b);
            }
        }
        self.queue.submit([enc.finish()]);
    }
}

/// A window's GPU surface.
pub struct WinGpu {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl WinGpu {
    pub fn new(window: Arc<winit::window::Window>) -> Result<WinGpu, String> {
        let have = SHARED.with(|s| s.borrow().is_some());
        let instance = if have { SHARED.with(|s| s.borrow().as_ref().unwrap().instance.clone()) } else { new_instance() };
        let inst = &instance;
        let w2 = window.clone();
        let surface = crate::gui::platform::run_on_main(move || inst.create_surface(w2)).map_err(|e| format!("cannot create a drawing surface: {e}"))?;
        if !have {
            let sh = shared_new(Some(&surface), Some(instance.clone()))?;
            SHARED.with(|s| *s.borrow_mut() = Some(sh));
        }
        // asking the window for anything from this thread would wait for the main thread forever on macOS
        let sz = crate::gui::platform::run_on_main(move || window.inner_size());
        SHARED.with(|s| {
            let s = s.borrow();
            let sh = s.as_ref().unwrap();
            let caps = surface.get_capabilities(&sh.adapter);
            if caps.formats.is_empty() {
                return Err("the GPU cannot present to this window".to_string());
            }
            let fmt = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: fmt,
                width: sz.width.max(1),
                height: sz.height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: 2,
                alpha_mode: caps.alpha_modes[0],
                view_formats: vec![],
            };
            surface.configure(&sh.device, &config);
            Ok(WinGpu { surface, config })
        })
    }

    pub fn render(&mut self, items: &[DItem], phys: (u32, u32), scale: f32) -> Result<(), String> {
        SHARED.with(|s| {
            let mut s = s.borrow_mut();
            let sh = s.as_mut().unwrap();
            if (self.config.width, self.config.height) != phys {
                self.config.width = phys.0;
                self.config.height = phys.1;
                self.surface.configure(&sh.device, &self.config);
            }
            let frame = match crate::thread::blocking(|| self.surface.get_current_texture()) {
                Ok(f) => f,
                Err(wgpu::SurfaceError::Outdated) | Err(wgpu::SurfaceError::Lost) => {
                    self.surface.configure(&sh.device, &self.config);
                    return Ok(());
                }
                Err(e) => return Err(e.to_string()),
            };
            let view = frame.texture.create_view(&Default::default());
            let bg = match items.first().map(|d| &d.item) {
                Some(Item::Rect { color, .. }) => *color,
                _ => Rgba::rgb(255, 255, 255),
            };
            sh.draw(items, &view, self.config.format, phys, scale, bg);
            crate::thread::blocking(|| frame.present());
            Ok(())
        })
    }
}

/// Render a display list offscreen on the GPU; returns 0x00RRGGBB pixels.
pub fn render_offscreen(items: &[DItem], w: f32, h: f32, scale: f32) -> Result<(Vec<u32>, usize, usize), String> {
    if SHARED.with(|s| s.borrow().is_none()) {
        let sh = shared_new(None, None)?;
        SHARED.with(|s| *s.borrow_mut() = Some(sh));
    }
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        let sh = s.as_mut().unwrap();
        let (pw, ph) = ((w * scale).round().max(1.0) as u32, (h * scale).round().max(1.0) as u32);
        let fmt = wgpu::TextureFormat::Rgba8Unorm;
        let tex = sh.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui-offscreen"),
            size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        sh.draw(items, &view, fmt, (pw, ph), scale, Rgba::rgb(255, 255, 255));
        let bpr = (pw as u64 * 4).div_ceil(256) * 256;
        let buf = sh.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: bpr * ph as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = sh.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr as u32), rows_per_image: Some(ph) } },
            wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        );
        sh.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = crate::thread::blocking(|| sh.device.poll(wgpu::PollType::Wait));
        let data = slice.get_mapped_range();
        let mut px = Vec::with_capacity((pw * ph) as usize);
        for row in 0..ph as u64 {
            let o = (row * bpr) as usize;
            for x in 0..pw as usize {
                let p = &data[o + x * 4..o + x * 4 + 4];
                px.push(((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32);
            }
        }
        drop(data);
        buf.unmap();
        Ok((px, pw as usize, ph as usize))
    })
}
