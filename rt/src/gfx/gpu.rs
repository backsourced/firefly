//! wgpu backend: owns the device, the window surface (or an offscreen image in headless
//! mode), GPU copies of textures/meshes/materials, pipelines (created on first use and
//! cached), and renders one recorded `Frame` per `render()` call:
//!
//!   1. upload new/changed resources (textures, glyph atlas, meshes, materials);
//!   2. sort commands by (render target, layer, call order); inside a run of 3D commands
//!      draw the sky first, then opaque meshes grouped by pipeline/material/mesh (adjacent
//!      draws of the same mesh+material become one instanced draw), then lines and
//!      wireframes, then transparent meshes back to front;
//!   3. shadow pass (one directional light), one render pass per render target, the
//!      screen pass (MSAA, resolved), and a letterboxed blit when a virtual resolution is set;
//!   4. present, or copy the image back for a snapshot.

use super::frame::{Cam2, Cam3, Frame, Kind, LineVert, MeshInst, QuadInst, Vert2};
use super::math::{self, M4};
use super::{Res, Stats, TEX_FONT, TEX_WHITE};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

const SPRITE_WGSL: &str = include_str!("shaders/sprite.wgsl");
const MESH_WGSL: &str = include_str!("shaders/mesh.wgsl");
const SHADOW_WGSL: &str = include_str!("shaders/shadow.wgsl");
const BLIT_WGSL: &str = include_str!("shaders/blit.wgsl");
const DEFAULT_SHADE: &str = "\nfn shade(s: Surface) -> vec4<f32> { return lit(s); }\n";

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const RT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SHADOW_SIZE: u32 = 2048;
const SCENE_FLOATS: usize = 232;
/// one skinned draw's joint palette: 64 mat4
const JOINT_SLOT: u64 = 64 * 64;

pub struct FrameParams {
    pub game_size: (f32, f32),
    pub window_size: (f32, f32),
    pub scale: f32,
    pub letterbox: (f32, f32, f32),
    pub virt: Option<(u32, u32)>,
    pub pixel_art: bool,
    pub capture: bool,
    pub time: f64,
}

pub fn block_on<F: Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

pub fn cam3_view_proj(c: &Cam3, aspect: f32) -> M4 {
    let view = math::look_at(c.eye, c.target, c.up);
    let proj = if c.ortho > 0.0 {
        let h = c.ortho / 2.0;
        math::ortho(-h * aspect, h * aspect, -h, h, c.near, c.far)
    } else {
        math::perspective(c.fov, aspect, c.near, c.far)
    };
    math::mul(&proj, &view)
}

fn cam2_matrix(c: &Cam2, w: f32, h: f32, pixel_art: bool) -> M4 {
    let proj: M4 = [2.0 / w, 0.0, 0.0, 0.0, 0.0, -2.0 / h, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 1.0, 0.0, 1.0];
    if c.screen {
        return proj;
    }
    let (mut cx, mut cy) = (c.x, c.y);
    if pixel_art {
        cx = (cx * c.zoom).round() / c.zoom;
        cy = (cy * c.zoom).round() / c.zoom;
    }
    let half = (-c.rot / 2.0).sin_cos();
    let view = math::mul(
        &math::trs([w / 2.0, h / 2.0, 0.0], [0.0, 0.0, half.0, half.1], [c.zoom, c.zoom, 1.0]),
        &math::trs([-cx, -cy, 0.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0]),
    );
    math::mul(&proj, &view)
}

struct DynBuf {
    buf: wgpu::Buffer,
    cap: u64,
    usage: wgpu::BufferUsages,
    label: &'static str,
}

impl DynBuf {
    fn new(dev: &wgpu::Device, label: &'static str, usage: wgpu::BufferUsages, cap: u64) -> DynBuf {
        let buf = dev.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: cap, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        DynBuf { buf, cap, usage, label }
    }
    /// Upload `data`; true if the buffer had to be re-created (bind groups must be rebuilt).
    fn write(&mut self, dev: &wgpu::Device, q: &wgpu::Queue, data: &[u8]) -> bool {
        let mut grown = false;
        if data.len() as u64 > self.cap {
            let cap = (data.len() as u64).next_power_of_two();
            *self = DynBuf::new(dev, self.label, self.usage, cap);
            grown = true;
        }
        if !data.is_empty() {
            q.write_buffer(&self.buf, 0, data);
        }
        grown
    }
}

struct GTex {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    /// texture + clamp sampler (2D drawing)
    bind: wgpu::BindGroup,
    depth: Option<wgpu::TextureView>,
    version: u32,
    gen: u64,
    w: u32,
    h: u32,
}

struct GMesh {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    n_idx: u32,
    eb: Option<(wgpu::Buffer, u32)>,
    /// skinning attributes (joints + weights), if the mesh is skinned
    sb: Option<wgpu::Buffer>,
    version: u32,
}

struct GMat {
    buf: wgpu::Buffer,
    bind: wgpu::BindGroup,
    key: (u32, u32, u64),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum PK {
    Quad,
    Tri,
    /// shader id, double sided, transparent
    Mesh(u32, bool, bool),
    /// skinned mesh: shader id, double sided, transparent
    Skinned(u32, bool, bool),
    Wire,
    Line,
    Sky,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PipeKey {
    kind: PK,
    fmt: wgpu::TextureFormat,
    samples: u32,
    blend: u8,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Quads { tex: u32, cam: u32, start: u32, end: u32 },
    Tris { tex: u32, cam: u32, start: u32, end: u32 },
    Mesh { mesh: u32, mat: u32, scene: u32, start: u32, end: u32 },
    Skinned { mesh: u32, mat: u32, scene: u32, inst: u32, slot: u32 },
    Wire { mesh: u32, mat: u32, scene: u32, start: u32, end: u32 },
    Lines { scene: u32, start: u32, end: u32 },
    Sky { scene: u32 },
}

struct PassOps {
    target: u32,
    clear: Option<[f32; 4]>,
    ops: Vec<(PipeKey, Op)>,
}

struct Main {
    size: (u32, u32),
    fmt: wgpu::TextureFormat,
    msaa: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    /// the virtual-resolution image and its blit bind group
    virt: Option<(wgpu::Texture, wgpu::TextureView, wgpu::BindGroup)>,
    nearest: bool,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    name: String,
    surface: Option<(wgpu::Surface<'static>, wgpu::SurfaceConfiguration)>,
    phys: (u32, u32),
    surface_fmt: wgpu::TextureFormat,
    msaa: u32,
    vsync: bool,
    align: u64,
    main: Option<Main>,
    headless_out: Option<(wgpu::Texture, wgpu::TextureView, (u32, u32))>,
    s_linear: wgpu::Sampler,
    s_nearest: wgpu::Sampler,
    s_linear_rep: wgpu::Sampler,
    s_nearest_rep: wgpu::Sampler,
    s_shadow: wgpu::Sampler,
    bgl_cam: wgpu::BindGroupLayout,
    bgl_tex: wgpu::BindGroupLayout,
    bgl_scene: wgpu::BindGroupLayout,
    bgl_mat: wgpu::BindGroupLayout,
    bgl_light: wgpu::BindGroupLayout,
    bgl_joints: wgpu::BindGroupLayout,
    pl_skin: wgpu::PipelineLayout,
    p_shadow_skin: wgpu::RenderPipeline,
    b_joints: DynBuf,
    bind_joints: wgpu::BindGroup,
    pl_2d: wgpu::PipelineLayout,
    pl_3d: wgpu::PipelineLayout,
    pl_line: wgpu::PipelineLayout,
    pl_shadow: wgpu::PipelineLayout,
    pl_blit: wgpu::PipelineLayout,
    sm_sprite: wgpu::ShaderModule,
    sm_shadow: wgpu::ShaderModule,
    sm_blit: wgpu::ShaderModule,
    sm_mesh: HashMap<u32, wgpu::ShaderModule>,
    pipes: HashMap<PipeKey, wgpu::RenderPipeline>,
    p_shadow: wgpu::RenderPipeline,
    p_blit: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    textures: Vec<Option<GTex>>,
    meshes: Vec<Option<GMesh>>,
    mats: Vec<Option<GMat>>,
    b_quads: DynBuf,
    b_tris: DynBuf,
    b_lines: DynBuf,
    b_inst: DynBuf,
    b_cam: DynBuf,
    b_scene: DynBuf,
    b_light: wgpu::Buffer,
    bind_cam: wgpu::BindGroup,
    bind_scene: wgpu::BindGroup,
    bind_light: wgpu::BindGroup,
    shadow_view: wgpu::TextureView,
    gen: u64,
    error: Arc<Mutex<Option<String>>>,
}

fn sampler(dev: &wgpu::Device, nearest: bool, repeat: bool) -> wgpu::Sampler {
    let f = if nearest { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear };
    let a = if repeat { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge };
    dev.create_sampler(&wgpu::SamplerDescriptor { address_mode_u: a, address_mode_v: a, address_mode_w: a, mag_filter: f, min_filter: f, mipmap_filter: wgpu::FilterMode::Nearest, ..Default::default() })
}

fn bgl_entry(binding: u32, vis: wgpu::ShaderStages, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: vis, ty, count: None }
}

fn uniform_ty(dynamic: bool, size: u64) -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: wgpu::BufferSize::new(size) }
}

fn tex_ty() -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }
}

fn align_up(x: u64, a: u64) -> u64 {
    x.div_ceil(a) * a
}

impl Gpu {
    pub fn new(window: Option<Arc<winit::window::Window>>, phys: (u32, u32), vsync: bool, msaa: u32) -> Result<Gpu, String> {
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY);
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, flags: wgpu::InstanceFlags::from_env_or_default(), ..Default::default() });
        let surface = match window {
            // on the main thread: Metal surfaces must be created there (gui/platform.rs)
            Some(w) => Some({ let inst = &instance; crate::gui::platform::run_on_main(move || inst.create_surface(w)) }.map_err(|e| format!("cannot create a drawing surface: {e}"))?),
            None => None,
        };
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: surface.as_ref(),
        }))
        .map_err(|e| format!("no GPU adapter (Vulkan, Metal or DX12) found: {e}"))?;
        let info = adapter.get_info();
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("firefly"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| format!("cannot open the GPU device: {e}"))?;
        let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let err = error.clone();
            device.on_uncaptured_error(Box::new(move |e| {
                let mut g = err.lock().unwrap();
                if g.is_none() {
                    *g = Some(e.to_string());
                }
            }));
        }
        let mut surface_fmt = RT_FORMAT;
        let surface = match surface {
            Some(s) => {
                let caps = s.get_capabilities(&adapter);
                surface_fmt = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
                let cfg = wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format: surface_fmt,
                    width: phys.0,
                    height: phys.1,
                    present_mode: if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
                    desired_maximum_frame_latency: 2,
                    alpha_mode: caps.alpha_modes[0],
                    view_formats: vec![],
                };
                s.configure(&device, &cfg);
                Some((s, cfg))
            }
            None => None,
        };
        let ms_ok = |f: wgpu::TextureFormat| adapter.get_texture_format_features(f).flags.sample_count_supported(4);
        let msaa = if msaa >= 4 && ms_ok(surface_fmt) && ms_ok(RT_FORMAT) && ms_ok(DEPTH) { 4 } else { 1 };
        let align = device.limits().min_uniform_buffer_offset_alignment as u64;

        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let bgl_cam = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("cam2d"), entries: &[bgl_entry(0, wgpu::ShaderStages::VERTEX, uniform_ty(true, 80))] });
        let bgl_tex = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tex"),
            entries: &[bgl_entry(0, wgpu::ShaderStages::FRAGMENT, tex_ty()), bgl_entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering))],
        });
        let bgl_scene = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene"),
            entries: &[
                bgl_entry(0, vf, uniform_ty(true, (SCENE_FLOATS * 4) as u64)),
                bgl_entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                bgl_entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)),
            ],
        });
        let bgl_mat = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material"),
            entries: &[
                bgl_entry(0, vf, uniform_ty(false, 64)),
                bgl_entry(1, wgpu::ShaderStages::FRAGMENT, tex_ty()),
                bgl_entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let bgl_light = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("light"), entries: &[bgl_entry(0, wgpu::ShaderStages::VERTEX, uniform_ty(false, 64))] });
        let pl = |bgls: &[&wgpu::BindGroupLayout]| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: bgls, push_constant_ranges: &[] });
        let pl_2d = pl(&[&bgl_cam, &bgl_tex]);
        let pl_3d = pl(&[&bgl_scene, &bgl_mat]);
        let pl_line = pl(&[&bgl_scene]);
        let pl_shadow = pl(&[&bgl_light]);
        let pl_blit = pl(&[&bgl_tex]);
        let bgl_joints = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("joints"), entries: &[bgl_entry(0, wgpu::ShaderStages::VERTEX, uniform_ty(true, JOINT_SLOT))] });
        let pl_skin = pl(&[&bgl_scene, &bgl_mat, &bgl_joints]);
        let pl_shadow_skin = pl(&[&bgl_light, &bgl_joints]);
        let module = |src: &str, label: &str| device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(src.into()) });
        let sm_sprite = module(SPRITE_WGSL, "sprite");
        let sm_shadow = module(SHADOW_WGSL, "shadow");
        let sm_blit = module(BLIT_WGSL, "blit");
        let mut sm_mesh = HashMap::new();
        sm_mesh.insert(0, module(&format!("{MESH_WGSL}{DEFAULT_SHADE}"), "mesh"));

        let s_shadow = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow map"),
            size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&Default::default());
        let p_shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&pl_shadow),
            vertex: wgpu::VertexState { module: &sm_shadow, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[mesh_layout(), inst_layout()] },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview: None,
            cache: None,
        });
        let p_shadow_skin = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow skinned"),
            layout: Some(&pl_shadow_skin),
            vertex: wgpu::VertexState { module: &sm_shadow, entry_point: Some("vs_skinned"), compilation_options: Default::default(), buffers: &[mesh_layout(), inst_layout(), skin_layout()] },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview: None,
            cache: None,
        });
        let b_joints = DynBuf::new(&device, "joints", wgpu::BufferUsages::UNIFORM, JOINT_SLOT * 4);
        let bind_joints = Self::make_joint_bind(&device, &bgl_joints, &b_joints.buf);
        let b_cam = DynBuf::new(&device, "cam2d", wgpu::BufferUsages::UNIFORM, 256 * 16);
        let b_scene = DynBuf::new(&device, "scene", wgpu::BufferUsages::UNIFORM, 1024 * 4);
        let b_light = device.create_buffer(&wgpu::BufferDescriptor { label: Some("light"), size: 64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind_light = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl_light, entries: &[wgpu::BindGroupEntry { binding: 0, resource: b_light.as_entire_binding() }] });
        let bind_cam = Self::make_cam_bind(&device, &bgl_cam, &b_cam.buf);
        let bind_scene = Self::make_scene_bind(&device, &bgl_scene, &b_scene.buf, &shadow_view, &s_shadow);
        let g = Gpu {
            b_quads: DynBuf::new(&device, "quads", wgpu::BufferUsages::VERTEX, 1 << 16),
            b_tris: DynBuf::new(&device, "tris", wgpu::BufferUsages::VERTEX, 1 << 12),
            b_lines: DynBuf::new(&device, "lines", wgpu::BufferUsages::VERTEX, 1 << 12),
            b_inst: DynBuf::new(&device, "instances", wgpu::BufferUsages::VERTEX, 1 << 14),
            b_cam,
            b_scene,
            b_light,
            bind_cam,
            bind_scene,
            bind_light,
            s_linear: sampler(&device, false, false),
            s_nearest: sampler(&device, true, false),
            s_linear_rep: sampler(&device, false, true),
            s_nearest_rep: sampler(&device, true, true),
            s_shadow,
            name: format!("{} ({:?})", info.name, info.backend),
            surface,
            phys,
            surface_fmt,
            msaa,
            vsync,
            align,
            main: None,
            headless_out: None,
            bgl_cam,
            bgl_tex,
            bgl_scene,
            bgl_mat,
            bgl_light,
            bgl_joints,
            pl_skin,
            p_shadow_skin,
            b_joints,
            bind_joints,
            pl_2d,
            pl_3d,
            pl_line,
            pl_shadow,
            pl_blit,
            sm_sprite,
            sm_shadow,
            sm_blit,
            sm_mesh,
            pipes: HashMap::new(),
            p_shadow,
            p_blit: HashMap::new(),
            textures: Vec::new(),
            meshes: Vec::new(),
            mats: Vec::new(),
            shadow_view,
            gen: 0,
            error,
            device,
            queue,
        };
        let _ = (&g.pl_shadow, &g.sm_shadow, &g.bgl_light);
        g.check_error()?;
        Ok(g)
    }

    fn make_cam_bind(dev: &wgpu::Device, l: &wgpu::BindGroupLayout, b: &wgpu::Buffer) -> wgpu::BindGroup {
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: l,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: b, offset: 0, size: wgpu::BufferSize::new(80) }) }],
        })
    }

    fn make_joint_bind(dev: &wgpu::Device, l: &wgpu::BindGroupLayout, b: &wgpu::Buffer) -> wgpu::BindGroup {
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: l,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: b, offset: 0, size: wgpu::BufferSize::new(JOINT_SLOT) }) }],
        })
    }

    fn make_scene_bind(dev: &wgpu::Device, l: &wgpu::BindGroupLayout, b: &wgpu::Buffer, shadow: &wgpu::TextureView, s: &wgpu::Sampler) -> wgpu::BindGroup {
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: l,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: b, offset: 0, size: wgpu::BufferSize::new((SCENE_FLOATS * 4) as u64) }) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadow) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(s) },
            ],
        })
    }

    fn check_error(&self) -> Result<(), String> {
        match self.error.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn adapter_name(&self) -> String {
        self.name.clone()
    }

    pub fn resize(&mut self, phys: (u32, u32)) {
        let phys = (phys.0.max(1), phys.1.max(1));
        if phys == self.phys {
            return;
        }
        self.phys = phys;
        if let Some((s, cfg)) = self.surface.as_mut() {
            cfg.width = phys.0;
            cfg.height = phys.1;
            s.configure(&self.device, cfg);
        }
    }

    pub fn set_vsync(&mut self, on: bool) {
        if on == self.vsync {
            return;
        }
        self.vsync = on;
        if let Some((s, cfg)) = self.surface.as_mut() {
            cfg.present_mode = if on { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
            s.configure(&self.device, cfg);
        }
    }

    /// Compile a user shader (mesh.wgsl + the user's `shade` function) and report errors.
    pub fn validate_user_shader(&self, src: &str) -> Result<(), String> {
        self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let m = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("user shader"), source: wgpu::ShaderSource::Wgsl(format!("{MESH_WGSL}\n{src}\n").into()) });
        drop(m);
        match block_on(self.device.pop_error_scope()) {
            Some(e) => Err(e.to_string()),
            None => Ok(()),
        }
    }

    // ------------------------------------------------------------ resources

    fn sync(&mut self, res: &mut Res) {
        // textures
        if self.textures.len() < res.textures.len() {
            self.textures.resize_with(res.textures.len(), || None);
        }
        if res.fonts.dirty {
            res.fonts.dirty = false;
            let a = super::font::ATLAS;
            if self.textures[TEX_FONT as usize].is_none() {
                self.create_texture(TEX_FONT, a, a, false, false, res.textures[TEX_FONT as usize].version);
            }
            let t = self.textures[TEX_FONT as usize].as_ref().unwrap();
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &t.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &res.fonts.pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * a), rows_per_image: Some(a) },
                wgpu::Extent3d { width: a, height: a, depth_or_array_layers: 1 },
            );
        }
        for id in 1..res.textures.len() {
            let ti = &mut res.textures[id];
            let need_new = match &self.textures[id] {
                None => ti.pending.is_some() || ti.is_target || id == TEX_FONT as usize,
                Some(g) => g.w != ti.w || g.h != ti.h,
            };
            if need_new {
                self.create_texture(id as u32, ti.w, ti.h, ti.nearest, ti.is_target, ti.version);
            } else if let Some(g) = &self.textures[id] {
                if g.version != ti.version {
                    let view = g.view.clone();
                    let bind = self.tex_bind(&view, ti.nearest);
                    self.gen += 1;
                    let g = self.textures[id].as_mut().unwrap();
                    g.bind = bind;
                    g.version = ti.version;
                    g.gen = self.gen;
                }
            }
            if let Some(px) = ti.pending.take() {
                let g = self.textures[id].as_ref().unwrap();
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &g.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    &px,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * ti.w), rows_per_image: Some(ti.h) },
                    wgpu::Extent3d { width: ti.w, height: ti.h, depth_or_array_layers: 1 },
                );
            }
        }
        // meshes
        if self.meshes.len() < res.meshes.len() {
            self.meshes.resize_with(res.meshes.len(), || None);
        }
        for id in 1..res.meshes.len() {
            let mi = &res.meshes[id];
            if self.meshes[id].as_ref().is_some_and(|m| m.version == mi.version) {
                continue;
            }
            use wgpu::util::DeviceExt;
            let verts: &[f32] = bytemuck::cast_slice(&mi.data.verts);
            let vb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh vertices"), contents: bytemuck::cast_slice(verts), usage: wgpu::BufferUsages::VERTEX });
            let idx = if mi.data.indices.is_empty() { vec![0u32; 3] } else { mi.data.indices.clone() };
            let ib = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh indices"), contents: bytemuck::cast_slice(&idx), usage: wgpu::BufferUsages::INDEX });
            let sb = if mi.data.skin.len() == mi.data.verts.len() && !mi.data.skin.is_empty() {
                Some(self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh skin"), contents: bytemuck::cast_slice(&mi.data.skin), usage: wgpu::BufferUsages::VERTEX }))
            } else {
                None
            };
            self.meshes[id] = Some(GMesh { vb, ib, n_idx: mi.data.indices.len() as u32, eb: None, sb, version: mi.version });
        }
        // materials
        if self.mats.len() < res.materials.len() {
            self.mats.resize_with(res.materials.len(), || None);
        }
        for id in 0..res.materials.len() {
            let m = &res.materials[id];
            let tex = if m.tex != 0 && self.textures.get(m.tex as usize).is_some_and(|t| t.is_some()) { m.tex } else { TEX_WHITE };
            let tgen = self.textures.get(tex as usize).and_then(|t| t.as_ref()).map(|t| t.gen).unwrap_or(0);
            let key = (m.version, tex, tgen);
            let uni: [f32; 16] = [
                m.color[0], m.color[1], m.color[2], m.color[3],
                m.emissive[0], m.emissive[1], m.emissive[2], 0.0,
                m.metallic, m.roughness, if m.unlit { 1.0 } else { 0.0 }, if m.tex != 0 { 1.0 } else { 0.0 },
                m.uv[0], m.uv[1], m.uv[2], m.uv[3],
            ];
            match self.mats[id].as_ref() {
                Some(g) if g.key == key => continue,
                Some(g) if g.key.1 == tex && g.key.2 == tgen => {
                    self.queue.write_buffer(&g.buf, 0, bytemuck::cast_slice(&uni));
                    self.mats[id].as_mut().unwrap().key = key;
                    continue;
                }
                _ => {}
            }
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("material"), size: 64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            self.queue.write_buffer(&buf, 0, bytemuck::cast_slice(&uni));
            let Some(t) = self.textures.get(tex as usize).and_then(|t| t.as_ref()) else { continue };
            let nearest = res.textures[tex as usize].nearest;
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.bgl_mat,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&t.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(if nearest { &self.s_nearest_rep } else { &self.s_linear_rep }) },
                ],
            });
            self.mats[id] = Some(GMat { buf, bind, key });
        }
    }

    fn tex_bind(&self, view: &wgpu::TextureView, nearest: bool) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.bgl_tex,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(if nearest { &self.s_nearest } else { &self.s_linear }) },
            ],
        })
    }

    fn create_texture(&mut self, id: u32, w: u32, h: u32, nearest: bool, target: bool, version: u32) {
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if target {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        }
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("texture"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RT_FORMAT,
            usage,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let depth = if target { Some(self.depth_view((w, h), 1)) } else { None };
        let bind = self.tex_bind(&view, nearest);
        self.gen += 1;
        self.textures[id as usize] = Some(GTex { tex, view, bind, depth, version, gen: self.gen, w, h });
    }

    fn depth_view(&self, size: (u32, u32), samples: u32) -> wgpu::TextureView {
        self.device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    fn color_tex(&self, size: (u32, u32), fmt: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("color"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage,
            view_formats: &[],
        })
    }

    /// The screen's attachments: (re)created when the size or the virtual resolution changes.
    fn ensure_main(&mut self, virt: Option<(u32, u32)>, nearest: bool) {
        let final_fmt = if self.surface.is_some() { self.surface_fmt } else { RT_FORMAT };
        let (size, fmt) = match virt {
            Some(v) => (v, RT_FORMAT),
            None => (self.phys, final_fmt),
        };
        if let Some(m) = &self.main {
            if m.size == size && m.fmt == fmt && m.virt.is_some() == virt.is_some() && m.nearest == nearest {
                return;
            }
        }
        let msaa = if self.msaa > 1 { Some(self.color_tex(size, fmt, self.msaa, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default())) } else { None };
        let depth = self.depth_view(size, self.msaa);
        let vt = virt.map(|v| {
            let t = self.color_tex(v, RT_FORMAT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
            let view = t.create_view(&Default::default());
            let bind = self.tex_bind(&view, nearest);
            (t, view, bind)
        });
        self.main = Some(Main { size, fmt, msaa, depth, virt: vt, nearest });
    }

    fn pipeline(&mut self, k: PipeKey, shaders: &[String]) -> Result<(), String> {
        if self.pipes.contains_key(&k) {
            return Ok(());
        }
        let blend = match k.blend {
            1 => Some(wgpu::BlendState {
                color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
                alpha: wgpu::BlendComponent::OVER,
            }),
            2 => Some(wgpu::BlendState {
                color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Zero, operation: wgpu::BlendOperation::Add },
                alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            }),
            3 => None,
            _ => Some(wgpu::BlendState::ALPHA_BLENDING),
        };
        let depth = |write: bool, cmp: wgpu::CompareFunction| Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: write, depth_compare: cmp, stencil: Default::default(), bias: Default::default() });
        let user_shader = match k.kind {
            PK::Mesh(s, _, _) | PK::Skinned(s, _, _) if s != 0 => {
                if !self.sm_mesh.contains_key(&s) {
                    let src = shaders.get(s as usize).cloned().unwrap_or_default();
                    self.device.push_error_scope(wgpu::ErrorFilter::Validation);
                    let m = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("user shader"), source: wgpu::ShaderSource::Wgsl(format!("{MESH_WGSL}\n{src}\n").into()) });
                    if let Some(e) = block_on(self.device.pop_error_scope()) {
                        return Err(format!("shader error: {e}"));
                    }
                    self.sm_mesh.insert(s, m);
                }
                s
            }
            _ => 0,
        };
        let mesh_mod = &self.sm_mesh[&user_shader];
        let (module, layout, vs, fs, buffers, topo, cull, ds): (&wgpu::ShaderModule, &wgpu::PipelineLayout, &str, &str, Vec<wgpu::VertexBufferLayout>, wgpu::PrimitiveTopology, Option<wgpu::Face>, Option<wgpu::DepthStencilState>) = match k.kind {
            PK::Quad => (&self.sm_sprite, &self.pl_2d, "vs_quad", "fs_main", vec![quad_layout()], wgpu::PrimitiveTopology::TriangleList, None, depth(false, wgpu::CompareFunction::Always)),
            PK::Tri => (&self.sm_sprite, &self.pl_2d, "vs_tri", "fs_main", vec![vert2_layout()], wgpu::PrimitiveTopology::TriangleList, None, depth(false, wgpu::CompareFunction::Always)),
            PK::Mesh(_, double, transparent) => (
                mesh_mod,
                &self.pl_3d,
                "vs_main",
                "fs_main",
                vec![mesh_layout(), inst_layout()],
                wgpu::PrimitiveTopology::TriangleList,
                if double { None } else { Some(wgpu::Face::Back) },
                depth(!transparent, wgpu::CompareFunction::Less),
            ),
            PK::Skinned(_, double, transparent) => (
                mesh_mod,
                &self.pl_skin,
                "vs_skinned",
                "fs_main",
                vec![mesh_layout(), inst_layout(), skin_layout()],
                wgpu::PrimitiveTopology::TriangleList,
                if double { None } else { Some(wgpu::Face::Back) },
                depth(!transparent, wgpu::CompareFunction::Less),
            ),
            PK::Wire => (mesh_mod, &self.pl_3d, "vs_wire", "fs_wire", vec![mesh_layout(), inst_layout()], wgpu::PrimitiveTopology::LineList, None, depth(false, wgpu::CompareFunction::LessEqual)),
            PK::Line => (mesh_mod, &self.pl_line, "vs_line", "fs_line", vec![line_layout()], wgpu::PrimitiveTopology::LineList, None, depth(true, wgpu::CompareFunction::Less)),
            PK::Sky => (mesh_mod, &self.pl_line, "vs_sky", "fs_sky", vec![], wgpu::PrimitiveTopology::TriangleList, None, depth(false, wgpu::CompareFunction::Always)),
        };
        self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let p = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pipeline"),
            layout: Some(layout),
            vertex: wgpu::VertexState { module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &buffers },
            primitive: wgpu::PrimitiveState { topology: topo, front_face: wgpu::FrontFace::Ccw, cull_mode: cull, ..Default::default() },
            depth_stencil: ds,
            multisample: wgpu::MultisampleState { count: k.samples, mask: !0, alpha_to_coverage_enabled: false },
            fragment: Some(wgpu::FragmentState { module, entry_point: Some(fs), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: k.fmt, blend, write_mask: wgpu::ColorWrites::ALL })] }),
            multiview: None,
            cache: None,
        });
        if let Some(e) = block_on(self.device.pop_error_scope()) {
            return Err(format!("cannot build a render pipeline: {e}"));
        }
        self.pipes.insert(k, p);
        Ok(())
    }

    fn edges(&mut self, mesh: u32, res: &Res) {
        let Some(Some(gm)) = self.meshes.get(mesh as usize) else { return };
        if gm.eb.is_some() {
            return;
        }
        use wgpu::util::DeviceExt;
        let e = res.meshes[mesh as usize].data.edges();
        let e = if e.is_empty() { vec![0, 0] } else { e };
        let n = e.len() as u32;
        let b = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("edges"), contents: bytemuck::cast_slice(&e), usage: wgpu::BufferUsages::INDEX });
        self.meshes[mesh as usize].as_mut().unwrap().eb = Some((b, n));
    }

    // ------------------------------------------------------------ frame

    pub fn render(&mut self, frame: &Frame, res: &mut Res, p: &FrameParams) -> Result<(Stats, Option<(u32, u32, Vec<u8>)>), String> {
        if self.surface.is_none() {
            // offscreen: at most one frame in flight (a window's swap chain does this for us)
            let _ = crate::thread::blocking(|| self.device.poll(wgpu::PollType::Wait));
        }
        self.sync(res);
        let nearest_blit = p.pixel_art;
        self.ensure_main(p.virt, nearest_blit);
        let main_fmt = self.main.as_ref().unwrap().fmt;
        let main_size = self.main.as_ref().unwrap().size;
        let mut stats = Stats::default();

        // ---- order commands: by target (render targets first), then layer, then call order
        let rank = |t: u32| -> usize {
            if t == 0 {
                usize::MAX
            } else {
                frame.targets.iter().position(|x| *x == t).unwrap_or(usize::MAX - 1)
            }
        };
        let mut order: Vec<usize> = (0..frame.cmds.len()).collect();
        order.sort_by_key(|&i| (rank(frame.cmds[i].target), frame.cmds[i].layer, i));
        let mut targets: Vec<u32> = frame.targets.iter().copied().filter(|t| *t != 0).collect();
        targets.sort_by_key(|t| rank(*t));
        targets.push(0);

        let target_size = |t: u32| -> (f32, f32) {
            if t == 0 {
                p.game_size
            } else {
                let ti = &res.textures[t as usize];
                (ti.w as f32, ti.h as f32)
            }
        };

        // ---- uniform slots: (2D camera, target) and (3D camera, target)
        let mut cam_slots: HashMap<(u32, u32), u32> = HashMap::new();
        let mut cam_data: Vec<(M4, [f32; 4])> = Vec::new();
        let mut scene_slots: HashMap<(u32, u32), u32> = HashMap::new();
        let mut scene_keys: Vec<(u32, u32)> = Vec::new();

        // shadow light (first directional light with shadows), fitted around the first 3D camera's target
        let shadow_light = frame.dirs.iter().find(|d| d.shadows).copied();
        let mut light_vp = math::IDENTITY;
        let shadows = shadow_light.is_some() && !frame.cams3.is_empty();
        if let (Some(l), Some(c)) = (shadow_light, frame.cams3.first()) {
            let ext = if frame.shadow_extent > 0.0 { frame.shadow_extent } else { 15.0 };
            let f = c.target;
            let d = l.dir;
            let eye = [f[0] - d[0] * ext * 2.0, f[1] - d[1] * ext * 2.0, f[2] - d[2] * ext * 2.0];
            let up = if d[1].abs() > 0.95 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] };
            let view = math::look_at(eye, f, up);
            // snap to shadow-map texels so shadows do not shimmer when the camera moves
            let proj = math::ortho(-ext, ext, -ext, ext, 0.05, ext * 4.0);
            let mut vp = math::mul(&proj, &view);
            let o = math::transform_point(&vp, [0.0, 0.0, 0.0]);
            let texel = 2.0 / SHADOW_SIZE as f32;
            vp[12] -= o[0] - (o[0] / texel).round() * texel;
            vp[13] -= o[1] - (o[1] / texel).round() * texel;
            light_vp = vp;
        }

        // ---- build pass op lists
        let mut inst: Vec<MeshInst> = Vec::new();
        let mut passes: Vec<PassOps> = Vec::new();
        let mut shadow_ops: Vec<(u32, u32, u32)> = Vec::new(); // mesh, start, end
        let mut skin_shadow: Vec<(u32, u32, u32)> = Vec::new(); // mesh, instance, joint slot
        let mut joint_slots: Vec<(u32, u32)> = Vec::new(); // first joint, count
        let main_samples = self.msaa;
        for &t in &targets {
            let (fmt, samples) = if t == 0 { (main_fmt, main_samples) } else { (RT_FORMAT, 1) };
            let tsize = target_size(t);
            let clear = frame.clears.iter().find(|(x, _)| *x == t).map(|(_, c)| *c);
            let cmds: Vec<&super::frame::Cmd> = order.iter().map(|&i| &frame.cmds[i]).filter(|c| c.target == t).collect();
            let mut ops: Vec<(PipeKey, Op)> = Vec::new();
            let pk = |kind: PK, blend: u8| PipeKey { kind, fmt, samples, blend };
            let mut i = 0;
            while i < cmds.len() {
                let c = cmds[i];
                match c.kind {
                    Kind::Quads(tex) | Kind::Tris(tex) => {
                        let key = (c.cam, t);
                        let slot = *cam_slots.entry(key).or_insert_with(|| {
                            let px = if t == 0 { (main_size.0 as f32, main_size.1 as f32) } else { tsize };
                            cam_data.push((cam2_matrix(&frame.cams2[c.cam as usize], tsize.0, tsize.1, p.pixel_art), [px.0, px.1, 0.0, 0.0]));
                            (cam_data.len() - 1) as u32
                        });
                        let tex = if self.textures.get(tex as usize).is_some_and(|x| x.is_some()) { tex } else { TEX_WHITE };
                        let quads = matches!(c.kind, Kind::Quads(_));
                        let k = pk(if quads { PK::Quad } else { PK::Tri }, c.blend);
                        // merge with the previous op when possible (after sorting by layer)
                        if let Some((pk0, op)) = ops.last_mut() {
                            if *pk0 == k {
                                match op {
                                    Op::Quads { tex: t0, cam, end, .. } | Op::Tris { tex: t0, cam, end, .. } if *t0 == tex && *cam == slot && *end == c.start => {
                                        *end = c.end;
                                        i += 1;
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        let op = if quads { Op::Quads { tex, cam: slot, start: c.start, end: c.end } } else { Op::Tris { tex, cam: slot, start: c.start, end: c.end } };
                        ops.push((k, op));
                        i += 1;
                    }
                    Kind::Mesh(..) | Kind::Skinned(..) | Kind::Lines | Kind::Sky => {
                        // a run of 3D commands with the same layer
                        let mut j = i;
                        while j < cmds.len() && cmds[j].layer == c.layer && matches!(cmds[j].kind, Kind::Mesh(..) | Kind::Skinned(..) | Kind::Lines | Kind::Sky) {
                            j += 1;
                        }
                        let run = &cmds[i..j];
                        let mut scene_of = |cam: u32| -> u32 {
                            *scene_slots.entry((cam, t)).or_insert_with(|| {
                                scene_keys.push((cam, t));
                                (scene_keys.len() - 1) as u32
                            })
                        };
                        // sky
                        for c in run.iter().filter(|c| matches!(c.kind, Kind::Sky)) {
                            let s = scene_of(c.cam);
                            ops.push((pk(PK::Sky, 3), Op::Sky { scene: s }));
                        }
                        // opaque meshes, grouped
                        let mut opaque: Vec<(u32, u32, u32, u32, &super::frame::Cmd)> = Vec::new();
                        let mut transparent: Vec<(f32, u32, u32, u32, usize)> = Vec::new();
                        for c in run.iter() {
                            if let Kind::Mesh(mesh, mat) = c.kind {
                                if self.meshes.get(mesh as usize).is_none_or(|m| m.is_none()) || self.mats.get(mat as usize).is_none_or(|m| m.is_none()) {
                                    continue;
                                }
                                let mi = &res.materials[mat as usize];
                                if mi.color[3] < 0.999 || c.blend == 1 || c.blend == 2 {
                                    let eye = frame.cams3[c.cam as usize].eye;
                                    for k in c.start..c.end {
                                        let m = &frame.models[k as usize].0;
                                        let d = [m[12] - eye[0], m[13] - eye[1], m[14] - eye[2]];
                                        transparent.push((math::dot(d, d), mesh, mat, c.cam, k as usize));
                                    }
                                } else {
                                    opaque.push((mi.shader, mat, mesh, c.cam, c));
                                }
                            }
                        }
                        opaque.sort_by_key(|o| (o.0, o.1, o.2, o.3));
                        let mut wires: Vec<(u32, u32, u32, u32, u32)> = Vec::new();
                        for (shader, mat, mesh, cam, c) in opaque {
                            let mi = &res.materials[mat as usize];
                            let s = scene_of(cam);
                            let start = inst.len() as u32;
                            for k in c.start..c.end {
                                let (m, tint) = frame.models[k as usize];
                                inst.push(MeshInst { model: m, nrm: math::normal_matrix(&m), tint });
                            }
                            let end = inst.len() as u32;
                            if mi.wireframe {
                                wires.push((mesh, mat, s, start, end));
                                continue;
                            }
                            if mi.cast_shadows {
                                match shadow_ops.last_mut() {
                                    Some(l) if l.0 == mesh && l.2 == start => l.2 = end,
                                    _ => shadow_ops.push((mesh, start, end)),
                                }
                            }
                            let k = pk(PK::Mesh(shader, mi.double_sided, false), 3);
                            if let Some((k0, Op::Mesh { mesh: m0, mat: t0, scene: s0, end: e0, .. })) = ops.last_mut() {
                                if *k0 == k && *m0 == mesh && *t0 == mat && *s0 == s && *e0 == start {
                                    *e0 = end;
                                    continue;
                                }
                            }
                            ops.push((k, Op::Mesh { mesh, mat, scene: s, start, end }));
                        }
                        // skinned meshes (one draw each: every one has its own joint palette)
                        let mut skin_late: Vec<(PipeKey, Op)> = Vec::new();
                        for c in run.iter() {
                            let Kind::Skinned(mesh, mat) = c.kind else { continue };
                            let ok = self.meshes.get(mesh as usize).is_some_and(|m| m.as_ref().is_some_and(|m| m.sb.is_some())) && self.mats.get(mat as usize).is_some_and(|m| m.is_some());
                            if !ok {
                                continue;
                            }
                            let mi = &res.materials[mat as usize];
                            let s = scene_of(c.cam);
                            for k in c.start..c.end {
                                let (m, tint, js, jn) = frame.skinned[k as usize];
                                let at = inst.len() as u32;
                                inst.push(MeshInst { model: m, nrm: math::normal_matrix(&m), tint });
                                let slot = joint_slots.len() as u32;
                                joint_slots.push((js, jn));
                                let transparent = mi.color[3] < 0.999;
                                let op = (pk(PK::Skinned(mi.shader, mi.double_sided, transparent), if transparent { 0 } else { 3 }), Op::Skinned { mesh, mat, scene: s, inst: at, slot });
                                if transparent {
                                    skin_late.push(op);
                                } else {
                                    ops.push(op);
                                    if mi.cast_shadows {
                                        skin_shadow.push((mesh, at, slot));
                                    }
                                }
                            }
                        }
                        // lines
                        for c in run.iter().filter(|c| matches!(c.kind, Kind::Lines)) {
                            let s = scene_of(c.cam);
                            if let Some((k0, Op::Lines { scene, end, .. })) = ops.last_mut() {
                                if k0.kind == PK::Line && *scene == s && *end == c.start {
                                    *end = c.end;
                                    continue;
                                }
                            }
                            ops.push((pk(PK::Line, 3), Op::Lines { scene: s, start: c.start, end: c.end }));
                        }
                        for (mesh, mat, s, start, end) in wires {
                            ops.push((pk(PK::Wire, 0), Op::Wire { mesh, mat, scene: s, start, end }));
                        }
                        ops.extend(skin_late);
                        // transparent, back to front
                        transparent.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                        for (_, mesh, mat, cam, k) in transparent {
                            let mi = &res.materials[mat as usize];
                            let s = scene_of(cam);
                            let (m, tint) = frame.models[k];
                            let start = inst.len() as u32;
                            inst.push(MeshInst { model: m, nrm: math::normal_matrix(&m), tint });
                            let blend = run.iter().find(|c| matches!(c.kind, Kind::Mesh(a, b) if a == mesh && b == mat)).map(|c| c.blend).unwrap_or(0);
                            ops.push((pk(PK::Mesh(mi.shader, mi.double_sided, true), if blend == 3 { 0 } else { blend }), Op::Mesh { mesh, mat, scene: s, start, end: start + 1 }));
                        }
                        i = j;
                    }
                }
            }
            passes.push(PassOps { target: t, clear, ops });
        }

        // ---- pipelines and wireframe edges
        for pass in &passes {
            for (k, op) in &pass.ops {
                self.pipeline(*k, &res.shaders)?;
                if let Op::Wire { mesh, .. } = op {
                    self.edges(*mesh, res);
                }
            }
        }
        if !self.p_blit.contains_key(&self.final_format()) {
            let f = self.final_format();
            let p = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("blit"),
                layout: Some(&self.pl_blit),
                vertex: wgpu::VertexState { module: &self.sm_blit, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &self.sm_blit, entry_point: Some("fs_main"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: f, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
                multiview: None,
                cache: None,
            });
            self.p_blit.insert(f, p);
        }

        // ---- uniforms
        let stride = align_up(80, self.align) as usize;
        let mut cam_bytes = vec![0u8; stride * cam_data.len().max(1)];
        for (i, (m, vp)) in cam_data.iter().enumerate() {
            cam_bytes[i * stride..i * stride + 64].copy_from_slice(bytemuck::cast_slice(m));
            cam_bytes[i * stride + 64..i * stride + 80].copy_from_slice(bytemuck::cast_slice(vp));
        }
        if self.b_cam.write(&self.device, &self.queue, &cam_bytes) {
            self.bind_cam = Self::make_cam_bind(&self.device, &self.bgl_cam, &self.b_cam.buf);
        }
        let sstride = align_up((SCENE_FLOATS * 4) as u64, self.align) as usize;
        let mut scene_bytes = vec![0u8; sstride * scene_keys.len().max(1)];
        for (i, &(cam, t)) in scene_keys.iter().enumerate() {
            let c = &frame.cams3[cam as usize];
            let (w, h) = target_size(t);
            let vp = cam3_view_proj(c, w / h);
            let mut f = Vec::with_capacity(SCENE_FLOATS);
            f.extend_from_slice(&vp);
            f.extend_from_slice(&math::inverse(&vp));
            f.extend_from_slice(&light_vp);
            f.extend_from_slice(&[c.eye[0], c.eye[1], c.eye[2], p.time as f32]);
            f.extend_from_slice(&[frame.ambient[0], frame.ambient[1], frame.ambient[2], 0.0]);
            f.extend_from_slice(&[frame.dirs.len() as f32, frame.points.len() as f32, if shadows { 1.0 } else { 0.0 }, 1.0 / SHADOW_SIZE as f32]);
            for s in c.sky {
                f.extend_from_slice(&s);
            }
            for i in 0..4 {
                match frame.dirs.get(i) {
                    Some(d) => f.extend_from_slice(&[d.dir[0], d.dir[1], d.dir[2], if d.shadows { 1.0 } else { 0.0 }]),
                    None => f.extend_from_slice(&[0.0, -1.0, 0.0, 0.0]),
                }
            }
            for i in 0..4 {
                match frame.dirs.get(i) {
                    Some(d) => f.extend_from_slice(&[d.color[0], d.color[1], d.color[2], 0.0]),
                    None => f.extend_from_slice(&[0.0; 4]),
                }
            }
            for i in 0..16 {
                match frame.points.get(i) {
                    Some(pl) => f.extend_from_slice(&[pl.pos[0], pl.pos[1], pl.pos[2], pl.range]),
                    None => f.extend_from_slice(&[0.0, 0.0, 0.0, 1.0]),
                }
            }
            for i in 0..16 {
                match frame.points.get(i) {
                    Some(pl) => f.extend_from_slice(&[pl.color[0], pl.color[1], pl.color[2], 0.0]),
                    None => f.extend_from_slice(&[0.0; 4]),
                }
            }
            debug_assert_eq!(f.len(), SCENE_FLOATS);
            scene_bytes[i * sstride..i * sstride + SCENE_FLOATS * 4].copy_from_slice(bytemuck::cast_slice(&f));
        }
        if self.b_scene.write(&self.device, &self.queue, &scene_bytes) {
            self.bind_scene = Self::make_scene_bind(&self.device, &self.bgl_scene, &self.b_scene.buf, &self.shadow_view, &self.s_shadow);
        }
        self.queue.write_buffer(&self.b_light, 0, bytemuck::cast_slice(&light_vp));
        self.b_quads.write(&self.device, &self.queue, bytemuck::cast_slice::<QuadInst, u8>(&frame.quads));
        self.b_tris.write(&self.device, &self.queue, bytemuck::cast_slice::<Vert2, u8>(&frame.tris));
        self.b_lines.write(&self.device, &self.queue, bytemuck::cast_slice::<LineVert, u8>(&frame.lines));
        self.b_inst.write(&self.device, &self.queue, bytemuck::cast_slice::<MeshInst, u8>(&inst));
        if !joint_slots.is_empty() {
            let mut jb = vec![0u8; JOINT_SLOT as usize * joint_slots.len()];
            for (i, &(js, jn)) in joint_slots.iter().enumerate() {
                let src: &[u8] = bytemuck::cast_slice(&frame.joints[js as usize..(js + jn) as usize]);
                jb[i * JOINT_SLOT as usize..i * JOINT_SLOT as usize + src.len()].copy_from_slice(src);
            }
            if self.b_joints.write(&self.device, &self.queue, &jb) {
                self.bind_joints = Self::make_joint_bind(&self.device, &self.bgl_joints, &self.b_joints.buf);
            }
        }

        // ---- the output image
        let surface_tex = match self.surface.as_ref() {
            Some((s, cfg)) => match crate::thread::blocking(|| s.get_current_texture()) {
                Ok(t) => Some(t),
                Err(wgpu::SurfaceError::Outdated) | Err(wgpu::SurfaceError::Lost) => {
                    s.configure(&self.device, cfg);
                    return Ok((stats, None));
                }
                Err(wgpu::SurfaceError::Timeout) => return Ok((stats, None)),
                Err(e) => return Err(format!("cannot get the next window image: {e}")),
            },
            None => None,
        };
        let out_view = match &surface_tex {
            Some(t) => t.texture.create_view(&Default::default()),
            None => {
                if self.headless_out.as_ref().is_none_or(|h| h.2 != self.phys) {
                    let t = self.color_tex(self.phys, RT_FORMAT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
                    let v = t.create_view(&Default::default());
                    self.headless_out = Some((t, v, self.phys));
                }
                self.headless_out.as_ref().unwrap().1.clone()
            }
        };

        // ---- encode
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        if shadows && (!shadow_ops.is_empty() || !skin_shadow.is_empty()) {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rp.set_pipeline(&self.p_shadow);
            rp.set_bind_group(0, &self.bind_light, &[]);
            rp.set_vertex_buffer(1, self.b_inst.buf.slice(..));
            for &(mesh, start, end) in &shadow_ops {
                let gm = self.meshes[mesh as usize].as_ref().unwrap();
                rp.set_vertex_buffer(0, gm.vb.slice(..));
                rp.set_index_buffer(gm.ib.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..gm.n_idx, 0, start..end);
                stats.draw_calls += 1;
                stats.triangles += (gm.n_idx / 3) as u64 * (end - start) as u64;
            }
            if !skin_shadow.is_empty() {
                rp.set_pipeline(&self.p_shadow_skin);
                for &(mesh, at, slot) in &skin_shadow {
                    let gm = self.meshes[mesh as usize].as_ref().unwrap();
                    rp.set_bind_group(1, &self.bind_joints, &[(slot as u64 * JOINT_SLOT) as u32]);
                    rp.set_vertex_buffer(0, gm.vb.slice(..));
                    rp.set_vertex_buffer(2, gm.sb.as_ref().unwrap().slice(..));
                    rp.set_index_buffer(gm.ib.slice(..), wgpu::IndexFormat::Uint32);
                    rp.draw_indexed(0..gm.n_idx, 0, at..at + 1);
                    stats.draw_calls += 1;
                }
            }
            stats.passes += 1;
        }
        let main = self.main.as_ref().unwrap();
        for pass in &passes {
            let (color, resolve, depth): (&wgpu::TextureView, Option<&wgpu::TextureView>, &wgpu::TextureView) = if pass.target == 0 {
                let fin = match &main.virt {
                    Some((_, v, _)) => v,
                    None => &out_view,
                };
                match &main.msaa {
                    Some(m) => (m, Some(fin), &main.depth),
                    None => (fin, None, &main.depth),
                }
            } else {
                let Some(gt) = self.textures.get(pass.target as usize).and_then(|t| t.as_ref()) else { continue };
                (&gt.view, None, gt.depth.as_ref().unwrap())
            };
            let load = match (pass.clear, pass.target) {
                (Some(c), _) => wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: c[3] as f64 }),
                (None, 0) => wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                (None, _) => wgpu::LoadOp::Load,
            };
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: color, resolve_target: resolve, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            stats.passes += 1;
            let _ = main_size;
            for (k, op) in &pass.ops {
                rp.set_pipeline(&self.pipes[k]);
                match *op {
                    Op::Quads { tex, cam, start, end } => {
                        rp.set_bind_group(0, &self.bind_cam, &[(cam as usize * stride) as u32]);
                        rp.set_bind_group(1, &self.textures[tex as usize].as_ref().unwrap().bind, &[]);
                        rp.set_vertex_buffer(0, self.b_quads.buf.slice(..));
                        rp.draw(0..6, start..end);
                        stats.triangles += 2 * (end - start) as u64;
                    }
                    Op::Tris { tex, cam, start, end } => {
                        rp.set_bind_group(0, &self.bind_cam, &[(cam as usize * stride) as u32]);
                        rp.set_bind_group(1, &self.textures[tex as usize].as_ref().unwrap().bind, &[]);
                        rp.set_vertex_buffer(0, self.b_tris.buf.slice(..));
                        rp.draw(start..end, 0..1);
                        stats.triangles += ((end - start) / 3) as u64;
                    }
                    Op::Mesh { mesh, mat, scene, start, end } => {
                        let gm = self.meshes[mesh as usize].as_ref().unwrap();
                        rp.set_bind_group(0, &self.bind_scene, &[(scene as usize * sstride) as u32]);
                        rp.set_bind_group(1, &self.mats[mat as usize].as_ref().unwrap().bind, &[]);
                        rp.set_vertex_buffer(0, gm.vb.slice(..));
                        rp.set_vertex_buffer(1, self.b_inst.buf.slice(..));
                        rp.set_index_buffer(gm.ib.slice(..), wgpu::IndexFormat::Uint32);
                        rp.draw_indexed(0..gm.n_idx, 0, start..end);
                        stats.triangles += (gm.n_idx / 3) as u64 * (end - start) as u64;
                    }
                    Op::Skinned { mesh, mat, scene, inst: at, slot } => {
                        let gm = self.meshes[mesh as usize].as_ref().unwrap();
                        rp.set_bind_group(0, &self.bind_scene, &[(scene as usize * sstride) as u32]);
                        rp.set_bind_group(1, &self.mats[mat as usize].as_ref().unwrap().bind, &[]);
                        rp.set_bind_group(2, &self.bind_joints, &[(slot as u64 * JOINT_SLOT) as u32]);
                        rp.set_vertex_buffer(0, gm.vb.slice(..));
                        rp.set_vertex_buffer(1, self.b_inst.buf.slice(..));
                        rp.set_vertex_buffer(2, gm.sb.as_ref().unwrap().slice(..));
                        rp.set_index_buffer(gm.ib.slice(..), wgpu::IndexFormat::Uint32);
                        rp.draw_indexed(0..gm.n_idx, 0, at..at + 1);
                        stats.triangles += (gm.n_idx / 3) as u64;
                    }
                    Op::Wire { mesh, mat, scene, start, end } => {
                        let gm = self.meshes[mesh as usize].as_ref().unwrap();
                        let Some((eb, n)) = gm.eb.as_ref() else { continue };
                        rp.set_bind_group(0, &self.bind_scene, &[(scene as usize * sstride) as u32]);
                        rp.set_bind_group(1, &self.mats[mat as usize].as_ref().unwrap().bind, &[]);
                        rp.set_vertex_buffer(0, gm.vb.slice(..));
                        rp.set_vertex_buffer(1, self.b_inst.buf.slice(..));
                        rp.set_index_buffer(eb.slice(..), wgpu::IndexFormat::Uint32);
                        rp.draw_indexed(0..*n, 0, start..end);
                    }
                    Op::Lines { scene, start, end } => {
                        rp.set_bind_group(0, &self.bind_scene, &[(scene as usize * sstride) as u32]);
                        rp.set_vertex_buffer(0, self.b_lines.buf.slice(..));
                        rp.draw(start..end, 0..1);
                    }
                    Op::Sky { scene } => {
                        rp.set_bind_group(0, &self.bind_scene, &[(scene as usize * sstride) as u32]);
                        rp.draw(0..3, 0..1);
                    }
                }
                stats.draw_calls += 1;
            }
        }
        if let Some((_, _, bind)) = &main.virt {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &out_view, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let (ox, oy, s) = p.letterbox;
            let k = p.scale;
            let (vw, vh) = main_size;
            let (x, y) = ((ox * k).max(0.0), (oy * k).max(0.0));
            let (w, h) = ((vw as f32 * s * k).min(self.phys.0 as f32 - x), (vh as f32 * s * k).min(self.phys.1 as f32 - y));
            if w >= 1.0 && h >= 1.0 {
                rp.set_viewport(x, y, w, h, 0.0, 1.0);
                rp.set_pipeline(&self.p_blit[&self.final_format()]);
                rp.set_bind_group(0, bind, &[]);
                rp.draw(0..3, 0..1);
                stats.draw_calls += 1;
            }
            stats.passes += 1;
        }
        // ---- snapshot read-back
        let mut readback = None;
        if p.capture {
            if let Some((tex, _, (w, h))) = &self.headless_out {
                let bpr = align_up(*w as u64 * 4, 256);
                let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: bpr * *h as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr as u32), rows_per_image: Some(*h) } },
                    wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
                );
                readback = Some((buf, bpr, *w, *h));
            }
        }
        self.queue.submit([enc.finish()]);
        let mut image = None;
        if let Some((buf, bpr, w, h)) = readback {
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            let _ = crate::thread::blocking(|| self.device.poll(wgpu::PollType::Wait));
            let data = slice.get_mapped_range();
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for row in 0..h as u64 {
                let o = (row * bpr) as usize;
                px.extend_from_slice(&data[o..o + (w * 4) as usize]);
            }
            drop(data);
            buf.unmap();
            image = Some((w, h, px));
        }
        if let Some(t) = surface_tex {
            crate::thread::blocking(|| t.present());
        }
        self.check_error()?;
        Ok((stats, image))
    }

    fn final_format(&self) -> wgpu::TextureFormat {
        if self.surface.is_some() {
            self.surface_fmt
        } else {
            RT_FORMAT
        }
    }
}


const fn attr(format: wgpu::VertexFormat, offset: u64, loc: u32) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute { format, offset, shader_location: loc }
}

fn quad_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 7] = [attr(Float32x2, 0, 0), attr(Float32x2, 8, 1), attr(Float32x2, 16, 2), attr(Float32x2, 24, 3), attr(Float32x4, 32, 4), attr(Unorm8x4, 48, 5), attr(Float32, 52, 6)];
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<QuadInst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &A }
}

fn vert2_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 3] = [attr(Float32x2, 0, 0), attr(Float32x2, 8, 1), attr(Unorm8x4, 16, 2)];
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<Vert2>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &A }
}

fn line_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 2] = [attr(Float32x3, 0, 0), attr(Unorm8x4, 12, 1)];
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<LineVert>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &A }
}

fn mesh_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 3] = [attr(Float32x3, 0, 0), attr(Float32x3, 12, 1), attr(Float32x2, 24, 2)];
    wgpu::VertexBufferLayout { array_stride: 32, step_mode: wgpu::VertexStepMode::Vertex, attributes: &A }
}

fn inst_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 8] = [
        attr(Float32x4, 0, 3),
        attr(Float32x4, 16, 4),
        attr(Float32x4, 32, 5),
        attr(Float32x4, 48, 6),
        attr(Float32x4, 64, 7),
        attr(Float32x4, 80, 8),
        attr(Float32x4, 96, 9),
        attr(Float32x4, 112, 10),
    ];
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<MeshInst>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &A }
}

fn skin_layout() -> wgpu::VertexBufferLayout<'static> {
    use wgpu::VertexFormat::*;
    const A: [wgpu::VertexAttribute; 2] = [attr(Float32x4, 0, 11), attr(Float32x4, 16, 12)];
    wgpu::VertexBufferLayout { array_stride: 32, step_mode: wgpu::VertexStepMode::Vertex, attributes: &A }
}
