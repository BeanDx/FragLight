// The transitions without pieces: light, tiles, rings and cubes. Every frame is drawn in many passes,
// each with its own moment and camera; fx.wgsl says what happens to the world in them.
use crate::drift::{self, Shape};
use crate::gpu::{GCam, Gpu, jitter};
use crate::io::{Cam, FPS, Frame, SKY_Z};
use crate::style::Style;
use crate::{BATCH, Put, Window, blur::Exposure, halt, hud, prep, seg};
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::sync_channel;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

/// passes of a frame with and without motion blur
const PASSES: usize = 56;
const SHARP: usize = 16;
const STRIDE: u64 = 256;
const PICTURE: TextureFormat = TextureFormat::Rgba8Unorm;
const HDR: TextureFormat = TextureFormat::Rgba16Float;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    side: [GCam; 2],
    eye: [f32; 4],
    focus: [f32; 4],
    size: [f32; 4],
    spot: [f32; 4],
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Sub {
    jitter: [f32; 2],
    t: f32,
    pad: f32,
    drift: [f32; 4],
    cam: GCam,
}

fn number(s: Style) -> f32 {
    match s {
        Style::Build | Style::Raise => 0.0,
        Style::Scan => 1.0,
        Style::Tiles => 2.0,
        Style::Gyro => 3.0,
        Style::Cubes => 4.0,
    }
}

fn tint(s: Style) -> [f32; 4] {
    match s {
        Style::Scan => [0.02, 0.55, 1.0, 0.0],
        Style::Gyro => [1.0, 0.45, 0.1, 0.0],
        _ => [1.0, 0.26, 0.02, 0.0],
    }
}

/// a frame of one side for the graphics card
struct Half {
    cam: Cam,
    color: Vec<u8>,
    /// 1/depth, below zero for the weapon, and the direction of the surface
    pix: Vec<[u32; 2]>,
    weapon: Shape,
}

/// a direction in 32 bits
fn pack(n: Vec3) -> u32 {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs()).max(1e-6);
    let mut e = Vec2::new(n.x, n.y);
    if n.z < 0.0 {
        e = (Vec2::ONE - Vec2::new(n.y.abs(), n.x.abs())) * Vec2::new(1f32.copysign(n.x), 1f32.copysign(n.y));
    }
    let q = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16 as u32;
    q(e.x) | q(e.y) << 16
}

impl Half {
    fn new(mut f: Frame) -> Half {
        let own = if f.weapon_z > 0.0 { seg::weapon_mask(&f) } else { vec![false; f.z.len()] };
        // gaps that belong to the weapon lie at its depth
        let mut z: Vec<f32> = (0..own.len()).step_by(5).filter(|i| own[*i] && f.z[*i] < f.weapon_z).map(|i| f.z[i]).collect();
        z.sort_by(f32::total_cmp);
        if let Some(m) = z.get(z.len() / 2) {
            for (z, _) in f.z.iter_mut().zip(&own).filter(|(z, o)| **o && **z >= f.weapon_z) {
                *z = *m
            }
        }
        let n = seg::normals(&f);
        let one = |i: usize| [(if own[i] { -1.0 } else { 1.0 } / f.z[i]).to_bits(), pack(n[i])];
        let pix = (0..own.len()).into_par_iter().map(one).collect();
        Half { cam: f.cam, weapon: prep::shape(&f, &|i| own[i]), color: f.color, pix }
    }
}

/// where the kill was, as far as it can be seen, and how big the scene around it is
struct Focus {
    at: Vec3,
    size: f32,
    /// on the picture, 0..1
    spot: (f32, f32),
}

impl Focus {
    fn find(w: &Window) -> Result<Focus, String> {
        let f = w.sides[0].load_small(w.start)?;
        let start = w.start as f32;
        let one = w.a.fps / FPS;
        let victim = w.rep.kills.iter().rev().find(|k| k.0 < start + 3.0 * one && k.0 > start - 12.0 * one).and_then(|k| {
            let b = w.rep.at(k.0).into_iter().find(|b| b.who == k.1)?;
            let p = b.feet + Vec3::Z * 42.0;
            let (x, y) = f.cam.project(p);
            let ahead = (p - f.cam.pos).dot(f.cam.fwd) > 20.0;
            (ahead && (0.1..0.9).contains(&x) && (0.15..0.85).contains(&y)).then_some(p)
        });
        let mid = f.h / 2 * f.w + f.w / 2;
        let at = victim.unwrap_or_else(|| f.cam.pos + f.cam.fwd * f.z[mid].clamp(80.0, 2500.0));
        let mut far: Vec<f32> = (0..f.z.len()).step_by(37).filter(|i| f.z[*i] < SKY_Z * 0.9).map(|i| f.pos(i).distance(at)).collect();
        far.sort_by(f32::total_cmp);
        let size = far.get(far.len() * 9 / 10).copied().unwrap_or(1000.0).clamp(250.0, 4000.0);
        Ok(Focus { at, size, spot: f.cam.project(at) })
    }
}

pub struct Ready {
    focus: Focus,
}

impl Ready {
    pub fn new(w: &Window) -> Result<Ready, String> {
        Ok(Ready { focus: Focus::find(w)? })
    }
}

/// recorded frames of both sides on the graphics card
struct Source {
    bind: BindGroup,
    cams: [Cam; 2],
}

/// the graphics card with everything for these transitions
pub struct Fx {
    size: Extent3d,
    layouts: [BindGroupLayout; 5],
    pipes: HashMap<&'static str, RenderPipeline>,
    sums: HashMap<&'static str, ComputePipeline>,
    /// pictures of both games, light of the world, the finished pass and its light
    views: [TextureView; 5],
    depth: TextureView,
    samplers: [Sampler; 2],
    sub: Buffer,
    picture: Buffer,
    glow: Buffer,
    small: Buffer,
}

impl Fx {
    pub fn new(g: &Gpu, w: u32, h: u32) -> Fx {
        let dev = &g.dev;
        let module = |s: &'static str| dev.create_shader_module(ShaderModuleDescriptor { label: None, source: ShaderSource::Wgsl(s.into()) });
        let (draw, sum) = (module(include_str!("fx.wgsl")), module(include_str!("fxsum.wgsl")));
        let layout = |stage: ShaderStages, types: &[BindingType]| {
            let entries: Vec<_> = types
                .iter()
                .enumerate()
                .map(|(i, ty)| BindGroupLayoutEntry { binding: i as u32, visibility: stage, ty: *ty, count: None })
                .collect();
            dev.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries: &entries })
        };
        let buffer = |ty, dynamic| BindingType::Buffer { ty, has_dynamic_offset: dynamic, min_binding_size: None };
        let texture = |view_dimension| BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension,
            multisampled: false,
        };
        use TextureViewDimension::{D2, D2Array};
        let (uniform, read, write) =
            (BufferBindingType::Uniform, BufferBindingType::Storage { read_only: true }, BufferBindingType::Storage { read_only: false });
        let linear = BindingType::Sampler(SamplerBindingType::Filtering);
        let both = ShaderStages::VERTEX_FRAGMENT;
        let layouts = [
            layout(both, &[buffer(uniform, false), buffer(uniform, true)]),
            layout(both, &[texture(D2Array), linear, buffer(read, false)]),
            layout(both, &[texture(D2), texture(D2), texture(D2), texture(D2Array), linear]),
            layout(
                ShaderStages::COMPUTE,
                &[buffer(uniform, false), buffer(write, false), buffer(write, false), buffer(write, false), buffer(write, false)],
            ),
            layout(ShaderStages::COMPUTE, &[texture(D2), texture(D2)]),
        ];
        let pipe_layout = |l: &[&BindGroupLayout]| {
            dev.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: l, push_constant_ranges: &[] })
        };
        let (world, whole) = (pipe_layout(&[&layouts[0], &layouts[1]]), pipe_layout(&[&layouts[0], &layouts[1], &layouts[2]]));
        let compute = pipe_layout(&[&layouts[3], &layouts[4]]);
        let pipe = |vs: &str, fs: &str, layout: &PipelineLayout, (write, compare): (bool, CompareFunction)| {
            let target = || Some(ColorTargetState { format: HDR, blend: None, write_mask: ColorWrites::ALL });
            dev.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: VertexState {
                    module: &draw,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: write,
                    depth_compare: compare,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &draw,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[target(), target()],
                }),
                multiview: None,
                cache: None,
            })
        };
        use CompareFunction::{Always, Greater};
        let pipes = HashMap::from([
            ("under", pipe("vs_full", "fs_under", &world, (false, Always))),
            ("mesh", pipe("vs_mesh", "fs_mesh", &world, (true, Greater))),
            ("world", pipe("vs_full", "fs_world", &whole, (false, Always))),
            ("gyro", pipe("vs_full", "fs_gyro", &whole, (false, Always))),
        ]);
        let sums = ["add", "shrink", "soften", "resolve"]
            .map(|e| {
                let desc = ComputePipelineDescriptor {
                    label: Some(e),
                    layout: Some(&compute),
                    module: &sum,
                    entry_point: Some(e),
                    compilation_options: Default::default(),
                    cache: None,
                };
                (e, dev.create_compute_pipeline(&desc))
            })
            .into_iter()
            .collect();
        let size = Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let target = |format| {
            let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
            dev.create_texture(&texture_desc(size, format, usage)).create_view(&Default::default())
        };
        let sampler = |address: AddressMode| {
            dev.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                address_mode_u: address,
                address_mode_v: address,
                ..Default::default()
            })
        };
        let buf = |size: u64, usage| dev.create_buffer(&BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let (px, few) = ((w * h) as u64, (w.div_ceil(4) * h.div_ceil(4)) as u64);
        let storage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
        Fx {
            size,
            pipes,
            sums,
            views: std::array::from_fn(|_| target(HDR)),
            depth: target(DEPTH),
            samplers: [sampler(AddressMode::ClampToEdge), sampler(AddressMode::ClampToEdge)],
            sub: buf(STRIDE * PASSES as u64, BufferUsages::UNIFORM | BufferUsages::COPY_DST),
            picture: buf(px * 16, storage),
            glow: buf(px * 16, storage),
            small: buf(few * 32, storage),
            layouts,
        }
    }

    fn buffer(g: &Gpu, b: &[u8], usage: BufferUsages) -> Buffer {
        g.dev.create_buffer_init(&BufferInitDescriptor { label: None, contents: b, usage })
    }

    fn bind(g: &Gpu, layout: &BindGroupLayout, r: &[BindingResource]) -> BindGroup {
        let entries: Vec<_> = r.iter().enumerate().map(|(i, r)| BindGroupEntry { binding: i as u32, resource: r.clone() }).collect();
        g.dev.create_bind_group(&BindGroupDescriptor { label: None, layout, entries: &entries })
    }

    /// two pictures as the layers of a texture
    fn pair(&self, g: &Gpu, p: [&[u8]; 2]) -> TextureView {
        let size = Extent3d { depth_or_array_layers: 2, ..self.size };
        let tex = g.dev.create_texture(&texture_desc(size, PICTURE, TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING));
        for (z, p) in p.into_iter().enumerate() {
            let origin = Origin3d { x: 0, y: 0, z: z as u32 };
            let to = TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin, aspect: TextureAspect::All };
            let rows = TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.width * 4), rows_per_image: Some(size.height) };
            g.q.write_texture(to, p, rows, self.size);
        }
        tex.create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() })
    }

    fn upload(&self, g: &Gpu, p: &[Half; 2]) -> Source {
        let color = self.pair(g, [&p[0].color, &p[1].color]);
        let n = p[0].pix.len() as u64 * 8;
        let usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
        let pix = g.dev.create_buffer(&BufferDescriptor { label: None, size: 2 * n, usage, mapped_at_creation: false });
        g.q.write_buffer(&pix, 0, cast_slice(&p[0].pix));
        g.q.write_buffer(&pix, n, cast_slice(&p[1].pix));
        let r = [BindingResource::TextureView(&color), BindingResource::Sampler(&self.samplers[0]), pix.as_entire_binding()];
        Source { bind: Fx::bind(g, &self.layouts[1], &r), cams: [p[0].cam, p[1].cam] }
    }
}

/// One pass: the recorded frame it takes, the camera, the time from 0 to 1, the shift of the weapon
struct Pass {
    src: usize,
    cam: Cam,
    t: f32,
    drift: [f32; 4],
}

/// draws the frames of the transition one after another
pub fn draw(w: &Window, ready: &Ready, g: &Gpu, fx: &Fx, put: Put, stop: &AtomicBool) -> Result<(), String> {
    let blur = Exposure::new(w.a.blur, w.a.fps);
    let (first, last) = w.margin();
    let (sides, aspect) = (w.sides, w.sides[0].w as f32 / w.sides[0].h as f32);
    let clip = |t: f32| t.clamp(first as f32, last as f32);
    let clock = &sides[0].clock;
    let ends = (clock.frame(first), clock.frame(last));
    // the recorded frames that a frame of the video is made of
    let reach = |k: usize| {
        let r = blur.frames * 0.5;
        (clock.at(clip(k as f32 - r)).floor() as usize).max(ends.0)..(clock.at(clip(k as f32 + r)).ceil() as usize).min(ends.1) + 1
    };
    let (sw, sh) = (sides[0].w, sides[0].h);

    std::thread::scope(|sc| {
        // the recorded frames that are new, and the HUD of the frame of the video
        type Item = (Vec<(usize, [Half; 2])>, [hud::Pic; 2]);
        let (send, read) = sync_channel::<Item>(BATCH);
        let (to_video, done) = sync_channel::<Vec<u8>>(BATCH);
        let reader = sc.spawn(move || -> Result<(), String> {
            let pair = |i: usize| {
                let half = |s: usize| sides[s].load_rec(i).map(Half::new);
                let (a, b) = rayon::join(|| half(0), || half(1));
                Ok::<_, String>((i, [a?, b?]))
            };
            let one = |k: usize| {
                let from = if k == w.start { 0 } else { reach(k - 1).end };
                let layer = |s: usize| w.src[s].load(k, sw, sh, false);
                let new = || (reach(k).start.max(from)..reach(k).end).into_par_iter().map(pair).collect::<Result<Vec<_>, _>>();
                let (new, (a, b)) = rayon::join(new, || rayon::join(|| layer(0), || layer(1)));
                Ok::<_, String>((new?, [a?, b?]))
            };
            for c in (w.start..w.end()).collect::<Vec<_>>().chunks(BATCH) {
                halt(stop)?;
                for q in c.par_iter().map(|k| one(*k)).collect::<Result<Vec<_>, _>>()? {
                    if send.send(q).is_err() {
                        return Ok(());
                    }
                }
            }
            Ok(())
        });
        let writer = sc.spawn(move || done.into_iter().try_for_each(|f| put(&f)));
        let work = || -> Result<(), String> {
            let mut have: HashMap<usize, (Source, [Shape; 2])> = HashMap::new();
            for k in w.start..w.end() {
                halt(stop)?;
                let need = reach(k);
                let Ok((new, layers)) = read.recv() else { return Ok(()) };
                for (i, p) in new {
                    let src = fx.upload(g, &p);
                    have.insert(i, (src, p.map(|p| p.weapon)));
                }
                have.retain(|i, _| *i >= need.start);
                let n = if blur.on() { PASSES } else { SHARP };
                let shares = blur.shares(n);
                let passes: Vec<Pass> = shares
                    .into_iter()
                    .enumerate()
                    .map(|(i, u)| {
                        let at = clip(k as f32 + u * blur.frames);
                        let t = ((k as f32 + u * blur.pieces() - w.start as f32) / w.len as f32).clamp(0.0, 1.0);
                        let at = clock.at(at).clamp(need.start as f32, need.end as f32 - 1.0);
                        // in slow motion one recorded frame goes over into the next one
                        let over = if w.frozen { (i as f32 * 0.618_034 + 0.31).fract() } else { 0.5 };
                        let src = ((at + over).floor() as usize).clamp(need.start, need.end - 1);
                        let m = ((t - 0.2) / 0.6).clamp(0.0, 1.0);
                        let mut cam = Cam::lerp(&sides[0].cam_rec(at), &sides[1].cam_rec(at), m * m * (3.0 - 2.0 * m), aspect);
                        if w.frozen {
                            cam = cam.around(t, aspect)
                        }
                        // the weapon goes on between two recorded frames
                        let off = at - src as f32;
                        let other = if off > 0.0 { src + 1 } else { src.saturating_sub(1) };
                        let mut d = [0.0; 4];
                        if let Some(o) = have.get(&other).filter(|_| off != 0.0) {
                            for s in 0..2 {
                                let c = &have[&src].0.cams[s];
                                let v = drift::between(&have[&src].1[s], &o.1[s]);
                                d[s * 2] = v[0] * 2.0 * c.tx * off.abs();
                                d[s * 2 + 1] = -v[1] * 2.0 * c.ty * off.abs();
                            }
                        }
                        Pass { src, cam, t, drift: d }
                    })
                    .collect();
                let img = fx.frame(g, w, ready, &passes, &|i| &have[&i].0, &layers)?;
                if to_video.send(img).is_err() {
                    break;
                }
            }
            Ok(())
        };
        let drawn = work();
        drop(to_video);
        drop(read);
        let crash = || "the transition could not be calculated for this moment".to_string();
        let loaded = reader.join().map_err(|_| crash()).flatten();
        let written = writer.join().map_err(|_| crash()).flatten();
        loaded.and(drawn).and(written)
    })
}

impl Fx {
    fn frame<'a>(
        &self,
        g: &Gpu,
        w: &Window,
        ready: &Ready,
        passes: &[Pass],
        src: &dyn Fn(usize) -> &'a Source,
        layers: &[hud::Pic; 2],
    ) -> Result<Vec<u8>, String> {
        let (wide, high) = (self.size.width, self.size.height);
        let eye = passes[passes.len() / 2].cam.pos;
        let mut subs = vec![0u8; STRIDE as usize * passes.len()];
        for (i, p) in passes.iter().enumerate() {
            let j = jitter(i);
            let jitter = [2.0 * j[0] / wide as f32, 2.0 * j[1] / high as f32];
            let sub = Sub { jitter, t: p.t, pad: 0.0, drift: p.drift, cam: GCam::new(&p.cam, eye) };
            subs[i * STRIDE as usize..][..std::mem::size_of::<Sub>()].copy_from_slice(bytes_of(&sub));
        }
        g.q.write_buffer(&self.sub, 0, &subs);
        let hud = self.pair(g, [&layers[0].l, &layers[1].l]);
        let whole = Fx::bind(
            g,
            &self.layouts[2],
            &[
                BindingResource::TextureView(&self.views[0]),
                BindingResource::TextureView(&self.views[1]),
                BindingResource::TextureView(&self.views[2]),
                BindingResource::TextureView(&hud),
                BindingResource::Sampler(&self.samplers[1]),
            ],
        );
        let sums = |step: i32, radius: f32| {
            let info = [wide, high, passes.len() as u32, step as u32, radius.to_bits(), 0, 0, 0];
            let info = Fx::buffer(g, cast_slice(&info), BufferUsages::UNIFORM);
            let r = [&info, &self.picture, &self.glow, &self.small, &g.out].map(|b| b.as_entire_binding());
            Fx::bind(g, &self.layouts[3], &r)
        };
        let drawn = Fx::bind(
            g,
            &self.layouts[4],
            &[BindingResource::TextureView(&self.views[3]), BindingResource::TextureView(&self.views[4])],
        );
        // the finished picture itself gets broken: both games are drawn first
        let flat = w.style == Style::Gyro;
        let unit = high as f32 / 720.0;
        let main = sums(0, 1.0);
        let mut enc = g.dev.create_command_encoder(&Default::default());
        enc.clear_buffer(&self.picture, 0, None);
        enc.clear_buffer(&self.glow, 0, None);
        let mut globals: HashMap<usize, BindGroup> = HashMap::new();
        for p in passes {
            globals.entry(p.src).or_insert_with(|| {
                let c = &src(p.src).cams;
                let f = &ready.focus;
                let data = Globals {
                    side: [GCam::new(&c[0], eye), GCam::new(&c[1], eye)],
                    eye: eye.extend(number(w.style)).to_array(),
                    focus: (f.at - eye).extend(f.size).to_array(),
                    size: [wide as f32, high as f32, unit, w.wide()],
                    spot: [f.spot.0, f.spot.1, layers[0].lin as u32 as f32, layers[1].lin as u32 as f32],
                    tint: tint(w.style),
                };
                let data = Fx::buffer(g, bytes_of(&data), BufferUsages::UNIFORM);
                let one = BufferBinding { buffer: &self.sub, offset: 0, size: BufferSize::new(std::mem::size_of::<Sub>() as u64) };
                Fx::bind(g, &self.layouts[0], &[data.as_entire_binding(), BindingResource::Buffer(one)])
            });
        }
        let color = |view, load| {
            let ops = Operations { load, store: StoreOp::Store };
            Some(RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops })
        };
        let depth = || {
            let depth_ops = Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Discard });
            Some(RenderPassDepthStencilAttachment { view: &self.depth, depth_ops, stencil_ops: None })
        };
        for (i, p) in passes.iter().enumerate() {
            let off = [(i as u64 * STRIDE) as u32];
            // the world, or each of the games by itself
            for s in 0..=flat as usize {
                let targets = [color(&self.views[s], LoadOp::Clear(Color::BLACK)), color(&self.views[2], LoadOp::Clear(Color::TRANSPARENT))];
                let desc = RenderPassDescriptor { color_attachments: &targets, depth_stencil_attachment: depth(), ..Default::default() };
                let mut r = enc.begin_render_pass(&desc);
                r.set_bind_group(0, &globals[&p.src], &off);
                r.set_bind_group(1, &src(p.src).bind, &[]);
                r.set_index_buffer(g.index.slice(..), IndexFormat::Uint32);
                let list = if flat { 2 + s as u32..3 + s as u32 } else { 0..2 };
                r.set_pipeline(&self.pipes["under"]);
                r.draw(0..3, list.start..list.start + 1);
                r.set_pipeline(&self.pipes["mesh"]);
                for i in list {
                    r.draw_indexed(0..wide * high * 6, 0, i..i + 1);
                }
            }
            {
                let targets = [color(&self.views[3], LoadOp::Clear(Color::BLACK)), color(&self.views[4], LoadOp::Clear(Color::TRANSPARENT))];
                let desc = RenderPassDescriptor { color_attachments: &targets, depth_stencil_attachment: depth(), ..Default::default() };
                let mut r = enc.begin_render_pass(&desc);
                r.set_bind_group(0, &globals[&p.src], &off);
                r.set_bind_group(1, &src(p.src).bind, &[]);
                r.set_bind_group(2, &whole, &[]);
                r.set_pipeline(&self.pipes[if flat { "gyro" } else { "world" }]);
                r.draw(0..3, 0..1);
            }
            self.compute(&mut enc, "add", &main, &drawn, (wide, high));
        }
        let few = (wide.div_ceil(4), high.div_ceil(4));
        self.compute(&mut enc, "shrink", &main, &drawn, few);
        for step in 0..2 {
            self.compute(&mut enc, "soften", &sums(step, 9.0 * unit), &drawn, few);
        }
        self.compute(&mut enc, "resolve", &main, &drawn, (wide, high));
        enc.copy_buffer_to_buffer(&g.out, 0, &g.read, 0, g.read.size());
        g.q.submit([enc.finish()]);
        g.picture()
    }

    fn compute(&self, enc: &mut CommandEncoder, name: &str, main: &BindGroup, drawn: &BindGroup, (w, h): (u32, u32)) {
        let mut c = enc.begin_compute_pass(&Default::default());
        c.set_pipeline(&self.sums[name]);
        c.set_bind_group(0, main, &[]);
        c.set_bind_group(1, drawn, &[]);
        c.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }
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
