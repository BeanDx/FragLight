// The graphics card part: every frame is drawn in many passes, each with its own moment, camera and shift of a part of
// a pixel; their average has soft edges and motion blur.
use crate::gizmo::V;
use crate::io::Cam;
use crate::prep::Prep;
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use glam::Vec3;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

/// most passes in one frame, outlines included
pub const MAX_PASSES: usize = 160;
/// distance of the uniforms of two passes
const STRIDE: u64 = 256;

/// a camera for the shader: position relative to the eye, axes, tangents of half the field of view
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GCam {
    pos: [f32; 4],
    fwd: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
}

impl GCam {
    pub fn new(c: &Cam, eye: Vec3) -> GCam {
        GCam {
            pos: (c.pos - eye).extend(0.0).to_array(),
            fwd: c.fwd.extend(c.tx).to_array(),
            right: c.right.extend(c.ty).to_array(),
            up: c.up.extend(0.0).to_array(),
        }
    }
}

/// `opt`: height of the eye over the grid, thickness of a line in pixels
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub eye: [f32; 4],
    pub side: [GCam; 2],
    pub size: [f32; 4],
    pub opt: [f32; 4],
}

/// `ext`: thickness of the slab and a little shift to the front; `a`: visible, moved, weapon, outline;
/// `b`: flash, glass in the hole, lines in the hole, grid step
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GPiece {
    pub model: [[f32; 4]; 4],
    pub fit: [f32; 4],
    pub ext: [f32; 4],
    pub a: [f32; 4],
    pub b: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Sub {
    jitter: [f32; 2],
    /// first piece of this pass
    base: u32,
    pad: u32,
    cam: GCam,
}

/// what a group of passes draws
#[derive(Clone, Copy, PartialEq)]
pub enum Layer {
    /// everything into the picture
    All = 0,
    /// the picture without outlines and arrows
    Picture = 1,
    /// outlines and arrows only, laid over the picture
    Lines = 2,
}

/// passes that take their colours from the same recorded frame
pub struct Group {
    pub src: usize,
    pub layer: Layer,
    pub globals: Globals,
    pub cams: Vec<GCam>,
    /// ranges in the pixels of the recorded frame (`quads`) and in its hidden pixels (`fills`)
    pub quads: Vec<Range<u32>>,
    pub holes: Vec<Range<u32>>,
    pub solid: Vec<Range<u32>>,
    pub fills: Vec<Range<u32>>,
    pub sides: Vec<[u32; 2]>,
    /// the cameras differ: cracks have to be closed
    pub under: bool,
}

pub struct Shot {
    pub groups: Vec<Group>,
    /// `per_pass` pieces for every pass of every group
    pub pieces: Vec<GPiece>,
    pub per_pass: usize,
    /// halo and guide lines, arrows
    pub gizmo: (Vec<V>, Vec<V>),
}

/// a recorded frame of both sides on the graphics card
struct Source {
    bind: BindGroup,
}

pub struct Gpu {
    pub dev: Device,
    pub q: Queue,
    size: Extent3d,
    layouts: [BindGroupLayout; 3],
    pipes: HashMap<&'static str, RenderPipeline>,
    add: ComputePipeline,
    resolve: ComputePipeline,
    color: TextureView,
    ids: TextureView,
    depth: TextureView,
    gizmo_depth: TextureView,
    sampler: Sampler,
    sub: Buffer,
    sub_bind: BindGroup,
    ids_bind: BindGroup,
    /// sums of the picture and of the lines over it
    sums: [Buffer; 2],
    pub out: Buffer,
    pub read: Buffer,
    /// two triangles per quad
    pub index: Buffer,
    index_quads: u32,
    sources: HashMap<usize, Source>,
    lost: Arc<Mutex<Option<String>>>,
}

pub fn jitter(i: usize) -> [f32; 2] {
    let f = |a: f64| ((0.5 + a * (i as f64 + 1.0)).fract() - 0.5) as f32 * 0.98;
    [f(0.7548776662466927), f(0.5698402909980532)]
}

const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

impl Gpu {
    pub fn new(w: u32, h: u32) -> Result<Gpu, String> {
        let inst = Instance::new(&Default::default());
        let want = RequestAdapterOptions { power_preference: PowerPreference::HighPerformance, ..Default::default() };
        let ad = pollster::block_on(inst.request_adapter(&want)).map_err(|e| format!("no graphics card found: {e}"))?;
        let desc = DeviceDescriptor { required_limits: ad.limits(), ..Default::default() };
        let (dev, q) = pollster::block_on(ad.request_device(&desc)).map_err(|e| format!("the graphics card refused: {e}"))?;
        let lost = Arc::new(Mutex::new(None));
        let to = lost.clone();
        dev.on_uncaptured_error(Arc::new(move |e: Error| {
            to.lock().unwrap().get_or_insert(e.to_string());
        }));

        let module = |s: &'static str| {
            dev.create_shader_module(ShaderModuleDescriptor { label: None, source: ShaderSource::Wgsl(s.into()) })
        };
        let (draw, sum) = (module(include_str!("shader.wgsl")), module(include_str!("sum.wgsl")));
        let entry = |binding: u32, ty: BindingType| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let buffer = |b: u32, ty: BufferBindingType, dynamic: bool| {
            entry(b, BindingType::Buffer { ty, has_dynamic_offset: dynamic, min_binding_size: None })
        };
        let storage = |b: u32| buffer(b, BufferBindingType::Storage { read_only: true }, false);
        let texture = |b: u32, sample_type: TextureSampleType, view_dimension: TextureViewDimension| {
            entry(b, BindingType::Texture { sample_type, view_dimension, multisampled: false })
        };
        let layout =
            |entries: &[BindGroupLayoutEntry]| dev.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries });
        let group = layout(&[buffer(0, BufferBindingType::Uniform, false), storage(1), storage(2)]);
        let sub_layout = layout(&[buffer(0, BufferBindingType::Uniform, true)]);
        let source = layout(&[
            texture(0, TextureSampleType::Float { filterable: true }, TextureViewDimension::D2Array),
            entry(1, BindingType::Sampler(SamplerBindingType::Filtering)),
            storage(2),
            storage(3),
            storage(4),
        ]);
        let ids_layout = layout(&[texture(0, TextureSampleType::Uint, TextureViewDimension::D2)]);
        let pipe_layout = |l: &[&BindGroupLayout]| {
            let desc = PipelineLayoutDescriptor { label: None, bind_group_layouts: l, push_constant_ranges: &[] };
            dev.create_pipeline_layout(&desc)
        };
        let common = pipe_layout(&[&group, &sub_layout, &source]);
        let with_ids = pipe_layout(&[&group, &sub_layout, &source, &ids_layout]);

        let pipe = |vs: &str, fs: &str, solid: bool, depth: (bool, CompareFunction)| {
            // solid things also write the number of their piece, the others are blended over them
            let target = |format, blend| Some(ColorTargetState { format, blend, write_mask: ColorWrites::ALL });
            let targets = if solid {
                vec![target(COLOR, None), target(TextureFormat::R32Uint, None)]
            } else {
                vec![target(COLOR, Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING))]
            };
            let arrows = [VertexBufferLayout {
                array_stride: 32,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x4],
            }];
            dev.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(if fs == "fs_outline" { &with_ids } else { &common }),
                vertex: VertexState {
                    module: &draw,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if vs == "vs_giz" { &arrows } else { &[] },
                },
                primitive: Default::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: depth.0,
                    depth_compare: depth.1,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &draw,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &targets,
                }),
                multiview: None,
                cache: None,
            })
        };
        use CompareFunction::{Always, Greater, GreaterEqual};
        let pipes = HashMap::from([
            ("void", pipe("vs_full", "fs_void", true, (false, Always))),
            ("under", pipe("vs_under", "fs_under", true, (true, Greater))),
            ("quad", pipe("vs_quad", "fs_quad", true, (true, Greater))),
            ("fill", pipe("vs_fill", "fs_fill", true, (true, Greater))),
            ("side", pipe("vs_side", "fs_side", true, (true, Greater))),
            ("solid", pipe("vs_solid", "fs_solid", true, (true, Greater))),
            ("hole", pipe("vs_hole", "fs_hole", false, (false, GreaterEqual))),
            ("outline", pipe("vs_full", "fs_outline", false, (false, Always))),
            ("halo", pipe("vs_giz", "fs_giz", false, (false, Always))),
            ("arrow", pipe("vs_giz", "fs_giz", false, (true, Greater))),
        ]);
        let compute = |e: &str| {
            dev.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(e),
                layout: None,
                module: &sum,
                entry_point: Some(e),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (add, resolve) = (compute("add"), compute("resolve"));

        let size = Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let target = |format| {
            let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
            dev.create_texture(&texture_desc(size, format, usage)).create_view(&Default::default())
        };
        let (color, ids) = (target(COLOR), target(TextureFormat::R32Uint));
        let (depth, gizmo_depth) = (target(DEPTH), target(DEPTH));
        let linear = SamplerDescriptor { mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..Default::default() };
        let sampler = dev.create_sampler(&linear);
        let buf = |size: u64, usage| dev.create_buffer(&BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let sub = buf(STRIDE * MAX_PASSES as u64, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let one = BufferBinding { buffer: &sub, offset: 0, size: BufferSize::new(std::mem::size_of::<Sub>() as u64) };
        let bind = |layout, resource| {
            let entries = &[BindGroupEntry { binding: 0, resource }];
            dev.create_bind_group(&BindGroupDescriptor { label: None, layout, entries })
        };
        let sub_bind = bind(&sub_layout, BindingResource::Buffer(one));
        let ids_bind = bind(&ids_layout, BindingResource::TextureView(&ids));
        let px = (w * h) as u64;
        let sum_buf = || buf(px * 16, BufferUsages::STORAGE | BufferUsages::COPY_DST);
        let quads: Vec<u32> = (0..w * h * 2).flat_map(|q| [0, 1, 2, 0, 2, 3].map(|c| q * 4 + c)).collect();
        let index = BufferInitDescriptor { label: None, contents: cast_slice(&quads), usage: BufferUsages::INDEX };
        let gpu = Gpu {
            index: dev.create_buffer_init(&index),
            index_quads: w * h * 2,
            sums: [sum_buf(), sum_buf()],
            out: buf(px * 4, BufferUsages::STORAGE | BufferUsages::COPY_SRC),
            read: buf(px * 4, BufferUsages::MAP_READ | BufferUsages::COPY_DST),
            layouts: [group, sub_layout, source],
            sources: HashMap::new(),
            dev,
            q,
            size,
            pipes,
            add,
            resolve,
            color,
            ids,
            depth,
            gizmo_depth,
            sampler,
            sub,
            sub_bind,
            ids_bind,
            lost,
        };
        gpu.check()?;
        Ok(gpu)
    }

    pub fn check(&self) -> Result<(), String> {
        match self.lost.lock().unwrap().take() {
            Some(e) => Err(format!("the graphics card failed: {e}")),
            None => Ok(()),
        }
    }

    fn buffer(&self, b: &[u8], usage: BufferUsages) -> Buffer {
        let contents = if b.is_empty() { &[0u8; 64] } else { b };
        self.dev.create_buffer_init(&BufferInitDescriptor { label: None, contents, usage })
    }

    fn bind(&self, layout: &BindGroupLayout, r: &[BindingResource]) -> BindGroup {
        let entries: Vec<_> =
            r.iter().enumerate().map(|(i, r)| BindGroupEntry { binding: i as u32, resource: r.clone() }).collect();
        self.dev.create_bind_group(&BindGroupDescriptor { label: None, layout, entries: &entries })
    }

    /// puts a recorded frame on the card, if it is not there yet
    pub fn upload(&mut self, k: usize, p: &[Prep; 2]) {
        if self.sources.contains_key(&k) {
            return;
        }
        let size = Extent3d { depth_or_array_layers: 2, ..self.size };
        let tex = self.dev.create_texture(&texture_desc(size, COLOR, TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING));
        for (z, p) in p.iter().enumerate() {
            let origin = Origin3d { x: 0, y: 0, z: z as u32 };
            let to = TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin, aspect: TextureAspect::All };
            let rows = Some(self.size.height);
            let from = TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.size.width * 4), rows_per_image: rows };
            self.q.write_texture(to, &p.f.color, from, self.size);
        }
        // both sides one after the other
        let both = |parts: [&[u8]; 2]| {
            let size = ((parts[0].len() + parts[1].len()) as u64).max(64);
            let usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
            let b = self.dev.create_buffer(&BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
            self.q.write_buffer(&b, 0, parts[0]);
            self.q.write_buffer(&b, parts[0].len() as u64, parts[1]);
            b
        };
        let corners = both([cast_slice(&p[0].corners), cast_slice(&p[1].corners)]);
        let quads = both([cast_slice(&p[0].quads), cast_slice(&p[1].quads)]);
        let fills = both([cast_slice(&p[0].fills), cast_slice(&p[1].fills)]);
        let view =
            tex.create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() });
        let bind = self.bind(
            &self.layouts[2],
            &[
                BindingResource::TextureView(&view),
                BindingResource::Sampler(&self.sampler),
                corners.as_entire_binding(),
                quads.as_entire_binding(),
                fills.as_entire_binding(),
            ],
        );
        self.sources.insert(k, Source { bind });
    }

    /// the recorded frames of another transition go
    pub fn clear(&mut self) {
        self.sources.clear();
    }

    /// recorded frames before `k` are not needed any more
    pub fn forget(&mut self, k: usize) {
        self.sources.retain(|i, _| *i >= k);
    }

    /// draws a frame and returns it as RGBA
    pub fn render(&self, j: &Shot) -> Result<Vec<u8>, String> {
        let cams: Vec<GCam> = j.groups.iter().flat_map(|g| g.cams.iter().copied()).collect();
        let mut subs = vec![0u8; STRIDE as usize * cams.len()];
        for (g, at) in j.groups.iter().zip(starts(&j.groups)) {
            // the lines have the same shifts of a part of a pixel as a frame of their own
            let first = if g.layer == Layer::Lines { at } else { 0 };
            for i in at..at + g.cams.len() {
                let t = jitter(i - first);
                let jitter = [2.0 * t[0] / self.size.width as f32, 2.0 * t[1] / self.size.height as f32];
                let sub = Sub { jitter, base: (i * j.per_pass) as u32, pad: 0, cam: cams[i] };
                let o = i * STRIDE as usize;
                subs[o..o + std::mem::size_of::<Sub>()].copy_from_slice(bytes_of(&sub));
            }
        }
        self.q.write_buffer(&self.sub, 0, &subs);
        let pieces = self.buffer(cast_slice(&j.pieces), BufferUsages::STORAGE);
        let giz = [&j.gizmo.0, &j.gizmo.1].map(|v| (self.buffer(cast_slice(v), BufferUsages::VERTEX), v.len() as u32));
        let mut enc = self.dev.create_command_encoder(&Default::default());
        for s in &self.sums {
            enc.clear_buffer(s, 0, None);
        }
        for (g, at) in j.groups.iter().zip(starts(&j.groups)) {
            let globals = self.buffer(bytes_of(&g.globals), BufferUsages::UNIFORM);
            let sides = self.buffer(cast_slice(&g.sides), BufferUsages::STORAGE);
            let bind = self
                .bind(&self.layouts[0], &[globals.as_entire_binding(), pieces.as_entire_binding(), sides.as_entire_binding()]);
            let src = self.sources.get(&g.src).ok_or("a recorded frame is missing on the graphics card")?;
            let sum = &self.sums[(g.layer == Layer::Lines) as usize];
            let mode = self.buffer(cast_slice(&[g.layer as u32, 0, 0, 0]), BufferUsages::UNIFORM);
            let add = self.bind(
                &self.add.get_bind_group_layout(0),
                &[BindingResource::TextureView(&self.color), sum.as_entire_binding(), mode.as_entire_binding()],
            );
            for i in at..at + g.cams.len() {
                self.pass(&mut enc, g, i, &bind, &src.bind, &giz);
                let mut c = enc.begin_compute_pass(&Default::default());
                c.set_pipeline(&self.add);
                c.set_bind_group(0, &add, &[]);
                c.dispatch_workgroups(self.size.width.div_ceil(8), self.size.height.div_ceil(8), 1);
            }
        }
        {
            let lines: usize = j.groups.iter().filter(|g| g.layer == Layer::Lines).map(|g| g.cams.len()).sum();
            let blurred = j.groups.iter().any(|g| g.layer == Layer::Picture) as u32;
            let info = [self.size.width, self.size.height, lines as u32, blurred];
            let info = self.buffer(cast_slice(&info), BufferUsages::UNIFORM);
            let bind = self.bind(
                &self.resolve.get_bind_group_layout(0),
                &[
                    self.sums[0].as_entire_binding(),
                    self.sums[1].as_entire_binding(),
                    self.out.as_entire_binding(),
                    info.as_entire_binding(),
                ],
            );
            let mut c = enc.begin_compute_pass(&Default::default());
            c.set_pipeline(&self.resolve);
            c.set_bind_group(0, &bind, &[]);
            c.dispatch_workgroups(self.size.width.div_ceil(8), self.size.height.div_ceil(8), 1);
        }
        enc.copy_buffer_to_buffer(&self.out, 0, &self.read, 0, self.read.size());
        self.q.submit([enc.finish()]);
        self.picture()
    }

    /// what the last commands have copied into `read`
    pub fn picture(&self) -> Result<Vec<u8>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.read.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        self.dev.poll(PollType::wait_indefinitely()).map_err(|e| format!("the graphics card stopped: {e}"))?;
        self.check()?;
        if rx.recv() != Ok(true) {
            return Err("the graphics card gave no picture back".into());
        }
        let v = self.read.slice(..).get_mapped_range().to_vec();
        self.read.unmap();
        Ok(v)
    }

    fn pass(&self, enc: &mut CommandEncoder, g: &Group, i: usize, bind: &BindGroup, src: &BindGroup, giz: &[(Buffer, u32); 2]) {
        let off = [(i as u64 * STRIDE) as u32];
        let color = |view, load| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load, store: StoreOp::Store },
            })
        };
        let depth = |view, load| {
            let depth_ops = Some(Operations { load, store: StoreOp::Store });
            Some(RenderPassDepthStencilAttachment { view, depth_ops, stencil_ops: None })
        };
        let quads = |r: &mut RenderPass, name: &str, list: &[Range<u32>]| {
            if !list.is_empty() {
                r.set_pipeline(&self.pipes[name])
            }
            for q in list {
                let mut a = q.start;
                while a < q.end {
                    let n = (q.end - a).min(self.index_quads);
                    r.draw_indexed(0..n * 6, a as i32 * 4, 0..1);
                    a += n
                }
            }
        };
        let start = |r: &mut RenderPass| {
            r.set_bind_group(0, bind, &[]);
            r.set_bind_group(1, &self.sub_bind, &off);
            r.set_bind_group(2, src, &[]);
            r.set_index_buffer(self.index.slice(..), IndexFormat::Uint32);
        };
        {
            let mut r = enc.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[
                    color(&self.color, LoadOp::Clear(Color::BLACK)),
                    color(&self.ids, LoadOp::Clear(Color::TRANSPARENT)),
                ],
                depth_stencil_attachment: depth(&self.depth, LoadOp::Clear(0.0)),
                ..Default::default()
            });
            start(&mut r);
            r.set_pipeline(&self.pipes["void"]);
            r.draw(0..3, 0..1);
            if g.under {
                quads(&mut r, "under", &g.quads)
            }
            quads(&mut r, "quad", &g.quads);
            quads(&mut r, "fill", &g.fills);
            if !g.sides.is_empty() {
                quads(&mut r, "side", &[0..g.sides.len() as u32])
            }
            quads(&mut r, "solid", &g.solid);
        }
        let lines = g.layer == Layer::Lines;
        {
            let load = if lines { LoadOp::Clear(Color::TRANSPARENT) } else { LoadOp::Load };
            let mut r = enc.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[color(&self.color, load)],
                depth_stencil_attachment: depth(&self.depth, LoadOp::Load),
                ..Default::default()
            });
            start(&mut r);
            if !lines {
                quads(&mut r, "hole", &g.holes);
                quads(&mut r, "hole", &g.solid)
            }
            if g.layer != Layer::Picture {
                r.set_pipeline(&self.pipes["outline"]);
                r.set_bind_group(3, &self.ids_bind, &[]);
                r.draw(0..3, 0..1);
            }
        }
        if g.layer != Layer::Picture && giz[1].1 > 0 {
            let mut r = enc.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[color(&self.color, LoadOp::Load)],
                depth_stencil_attachment: depth(&self.gizmo_depth, LoadOp::Clear(0.0)),
                ..Default::default()
            });
            start(&mut r);
            for (name, (v, n)) in ["halo", "arrow"].into_iter().zip(giz) {
                r.set_pipeline(&self.pipes[name]);
                r.set_vertex_buffer(0, v.slice(..));
                r.draw(0..*n, 0..1);
            }
        }
    }
}

/// number of the first pass of every group
fn starts(g: &[Group]) -> Vec<usize> {
    (0..g.len()).map(|i| g[..i].iter().map(|g| g.cams.len()).sum()).collect()
}

fn texture_desc(size: Extent3d, format: TextureFormat, usage: TextureUsages) -> TextureDescriptor<'static> {
    TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    }
}
