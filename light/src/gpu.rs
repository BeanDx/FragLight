//! The graphics card side: everything a frame goes through, from the recording to the finished picture.
use crate::scene::Map;
use crate::{Lit, U};
use bytemuck::{bytes_of, cast_slice};
use glam::{Mat4, Vec4};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, channel};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

/// Size of the shadow map of the sun, of the map seen from the sky and of a side of a lamp's shadow
pub const SUN: u32 = 8192;
const RAIN: u32 = 4096;
const CUBE: u32 = 512;
/// Steps of the glow
const LEVELS: usize = 6;
/// Lights that have a shadow, and all of them
pub const SLOTS: usize = 24;
pub const LIGHTS: usize = 32;
/// Clouds of smoke the shaders know about
pub const PUFFS: usize = 32;
const HF: TextureFormat = TextureFormat::Rgba16Float;
/// Planes of the recording without the interface and with it
const PLANES: [[&str; 3]; 2] = [["py", "pu", "pv"], ["qy", "qu", "qv"]];
/// What a frame leaves behind for the next one
const KEPT: [[&str; 2]; 3] = [["off1", "off0"], ["mem1", "mem0"], ["was1", "was0"]];
/// Frames that are on the card at the same time
const FLYING: usize = 3;

/// Common part of the shaders in front of one of them, and the lights as well
fn sh(s: &str) -> String {
    format!("{}{}", include_str!("light.wgsl").split("// -----").next().unwrap_or_default(), s)
}
fn shl(s: &str) -> String {
    sh(&format!("{}{s}", include_str!("lamp.wgsl")))
}

/// One size of the picture and one map; takes frames one after another.
pub struct Gpu {
    dev: Device,
    q: Queue,
    w: u32,
    h: u32,
    ub: Buffer,
    verts: Buffer,
    idx: Buffer,
    n: u32,
    pcam: RenderPipeline,
    psun: RenderPipeline,
    views: HashMap<&'static str, TextureView>,
    tex: HashMap<&'static str, Texture>,
    passes: Vec<(ComputePipeline, BindGroup, [u32; 2])>,
    wet: bool,
    plamp: RenderPipeline,
    prain: RenderPipeline,
    pmir: RenderPipeline,
    rain_bind: BindGroup,
    mir_bind: BindGroup,
    lb: Buffer,
    sides: Buffer,
    slots: Vec<(usize, u64)>,
    tick: u64,
    cam_bind: BindGroup,
    sun_bind: BindGroup,
    /// the shadow of the sun is there already
    sunned: bool,
    /// the recording in: without the interface and with it
    yin: [(ComputePipeline, BindGroup); 2],
    /// the interface back on the picture
    top: (ComputePipeline, BindGroup),
    /// the picture out, and the one without the interface when it's wanted
    yout: Vec<(ComputePipeline, BindGroup, Buffer)>,
    ring: VecDeque<(Buffer, Receiver<bool>)>,
    free: Vec<Buffer>,
}

impl Gpu {
    /// `bare`: the picture without the interface is needed as well
    pub fn new(w: u32, h: u32, map: &Map, wet: bool, bare: bool) -> Result<Gpu, String> {
        let inst = Instance::default();
        let ad = pollster::block_on(inst.request_adapter(&RequestAdapterOptions { power_preference: PowerPreference::HighPerformance, ..Default::default() })).map_err(|e| e.to_string())?;
        let (dev, q) = pollster::block_on(ad.request_device(&DeviceDescriptor { required_limits: ad.limits(), ..Default::default() })).map_err(|e| e.to_string())?;
        if dev.limits().max_texture_dimension_2d < SUN {
            return Err(format!("{}: textures are too small", ad.get_info().name));
        }
        let verts = dev.create_buffer_init(&BufferInitDescriptor { label: None, contents: &map.verts, usage: BufferUsages::VERTEX });
        let idx = dev.create_buffer_init(&BufferInitDescriptor { label: None, contents: cast_slice(&map.idx), usage: BufferUsages::INDEX });
        let ub = dev.create_buffer(&BufferDescriptor {
            label: None,
            size: size_of::<U>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let (mut tex, mut views) = (HashMap::new(), HashMap::new());
        let mut add = |name: &'static str, w: u32, h: u32, f: TextureFormat, us: TextureUsages| {
            let t = dev.create_texture(&TextureDescriptor {
                label: Some(name),
                size: Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: f,
                usage: us | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            views.insert(name, t.create_view(&Default::default()));
            tex.insert(name, t);
        };
        let (st, rt, cp) = (TextureUsages::STORAGE_BINDING, TextureUsages::RENDER_ATTACHMENT, TextureUsages::COPY_DST);
        let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
        add("pic", w, h, TextureFormat::Rgba8Unorm, st);
        add("scr", w, h, TextureFormat::Rgba8Unorm, st);
        add("raw", w, h, TextureFormat::Rgba8Unorm, st);
        add("fin", w, h, TextureFormat::Rgba8Unorm, st);
        for [y, u, v] in PLANES {
            add(y, w, h, TextureFormat::R8Unorm, cp);
            add(u, w / 2, h / 2, TextureFormat::R8Unorm, cp);
            add(v, w / 2, h / 2, TextureFormat::R8Unorm, cp);
        }
        add("rec", w, h, TextureFormat::R8Unorm, cp);
        add("map", w, h, TextureFormat::Rgba32Float, rt);
        add("zb", w, h, TextureFormat::Depth32Float, rt);
        add("shadow", SUN, SUN, TextureFormat::Depth32Float, rt);
        for n in ["nrm", "sunv", "hdr", "mix", "gain"] {
            add(n, w, h, HF, st);
        }
        add("z", w, h, TextureFormat::R32Float, st);
        for n in ["gi", "gi1", "gi2", "air", "air1", "sky", "s0", "s1", "smoke"] {
            add(n, hw, hh, HF, st);
        }
        const D: [&str; LEVELS] = ["d0", "d1", "d2", "d3", "d4", "d5"];
        const Z: [&str; LEVELS] = ["u0", "u1", "u2", "u3", "u4", "u5"];
        for k in 0..LEVELS {
            for n in [D[k], Z[k]] {
                add(n, (w >> (k + 1)).max(1), (h >> (k + 1)).max(1), HF, st);
            }
        }
        for n in ["mix2", "refl", "refl2", "what"] {
            add(n, w, h, HF, st);
        }
        add("off0", w, h, HF, cp);
        add("off1", w, h, HF, st | TextureUsages::COPY_SRC);
        for [now, before] in KEPT.into_iter().skip(1) {
            add(before, w, h, HF, cp);
            add(now, w, h, HF, st | TextureUsages::COPY_SRC);
        }
        add("dome", 384, 384, HF, st);
        add("mir", hw, hh, HF, rt);
        add("mirz", hw, hh, TextureFormat::Depth32Float, rt);
        add("rain", RAIN, RAIN, TextureFormat::Depth32Float, rt);
        add("out", w, h, TextureFormat::Rgba8Unorm, st);
        let n3 = dev.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: 128,
                height: 128,
                depth_or_array_layers: 128,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::Rgba8Unorm,
            usage: st | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        views.insert("noise", n3.create_view(&Default::default()));
        tex.insert("noise", n3);

        let cubes = dev.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: CUBE,
                height: CUBE,
                depth_or_array_layers: 6 * SLOTS as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Depth32Float,
            usage: rt | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        views.insert(
            "cubes",
            cubes.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            }),
        );
        tex.insert("cubes", cubes);
        let lb = dev.create_buffer(&BufferDescriptor {
            label: None,
            size: 16 * (LIGHTS * 4 + PUFFS) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sides = dev.create_buffer(&BufferDescriptor {
            label: None,
            size: 256 * 6 * SLOTS as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let lin = |m| {
            dev.create_sampler(&SamplerDescriptor {
                address_mode_u: m,
                address_mode_v: m,
                address_mode_w: m,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            })
        };
        let (clamp, wrap) = (lin(AddressMode::ClampToEdge), lin(AddressMode::Repeat));
        let cmp = dev.create_sampler(&SamplerDescriptor {
            compare: Some(CompareFunction::LessEqual),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let module = |s: String| {
            dev.create_shader_module(ShaderModuleDescriptor {
                label: None,
                source: ShaderSource::Wgsl(s.into()),
            })
        };
        let pipe = |m: &ShaderModule, entry: &str, consts: &[(&str, f64)]| {
            dev.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: m,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions {
                    constants: consts,
                    ..Default::default()
                },
                cache: None,
            })
        };
        // names in the order of their numbers: "u" the numbers, "~" a sampler, "" nothing, "+" the lights with their shadows
        let bind = |p: &ComputePipeline, names: &[&str]| {
            let mut e: Vec<BindGroupEntry> = Vec::new();
            for (k, n) in names.iter().enumerate() {
                let r = match *n {
                    "" => continue,
                    "u" => ub.as_entire_binding(),
                    "L" => {
                        e.push(BindGroupEntry {
                            binding: 20,
                            resource: lb.as_entire_binding(),
                        });
                        continue;
                    }
                    "+" => {
                        for (b, r) in [
                            (20, lb.as_entire_binding()),
                            (21, BindingResource::TextureView(&views["cubes"])),
                            (22, BindingResource::Sampler(&cmp)),
                        ] {
                            e.push(BindGroupEntry { binding: b, resource: r });
                        }
                        continue;
                    }
                    "~" => BindingResource::Sampler(&clamp),
                    "~wrap" => BindingResource::Sampler(&wrap),
                    "~cmp" => BindingResource::Sampler(&cmp),
                    n => BindingResource::TextureView(&views[n]),
                };
                e.push(BindGroupEntry { binding: k as u32, resource: r });
            }
            dev.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &p.get_bind_group_layout(0),
                entries: &e,
            })
        };

        // noise, once
        let np = pipe(&module(include_str!("noise.wgsl").into()), "main", &[]);
        let nb = bind(&np, &["noise"]);
        let mut e = dev.create_command_encoder(&Default::default());
        {
            let mut c = e.begin_compute_pass(&Default::default());
            c.set_pipeline(&np);
            c.set_bind_group(0, &nb, &[]);
            c.dispatch_workgroups(32, 32, 32);
        }
        q.submit([e.finish()]);

        let (full, half) = ([w.div_ceil(8), h.div_ceil(8)], [hw.div_ceil(8), hh.div_ceil(8)]);
        let mut passes = Vec::new();
        let mut go = |m: &ShaderModule, entry: &str, consts: &[(&str, f64)], names: &[&str], sz: [u32; 2]| {
            let p = pipe(m, entry, consts);
            let b = bind(&p, names);
            passes.push((p, b, sz));
        };
        go(
            &module(sh(include_str!("geo.wgsl"))),
            "main",
            &[],
            &["u", "map", "rec", "shadow", "~cmp", "nrm", "z", "sunv", "off0", "off1"],
            full,
        );
        let st = module(sh(include_str!("steady.wgsl")));
        go(&st, "main", &[], &["u", "raw", "map", "rec", "", "off0", "mem0", "mem1", "was0", "was1", "~", "gain", "L"], full);
        go(&st, "fill", &[], &["u", "raw", "", "rec", "", "", "", "", "", "", "", "", "gain", "pic"], full);
        let sm = module(sh(include_str!("smoke.wgsl")));
        for (w, r, by) in [
            (1.0, 20.0, 2.0),
            (0.0, 20.0, 4.0),
            (0.0, 20.0, 4.0),
            (0.0, 20.0, 4.0),
            (0.0, 20.0, 2.0),
            (0.0, 16.0, 1.0),
        ] {
            go(
                &sm,
                "find",
                &[("WIDE", w)],
                &["u", "nrm", "pic", if w == 1.0 { "s1" } else { "smoke" }, "s0", "z", "L"],
                half,
            );
            go(&sm, "blur", &[("DX", 1.0), ("DY", 0.0), ("R", r), ("WAY", by)], &["", "", "", "s0", "s1"], half);
            go(&sm, "blur", &[("DX", 0.0), ("DY", 1.0), ("R", r), ("WAY", by)], &["", "", "", "s1", "smoke"], half);
        }
        go(
            &module(shl(include_str!("hdr.wgsl"))),
            "main",
            &[],
            &["u", "pic", "nrm", "sunv", "hdr", "smoke", "~", "z", "+"],
            full,
        );
        go(&module(sh(include_str!("gi.wgsl"))), "main", &[], &["u", "nrm", "z", "hdr", "gi", "~"], half);
        let am = module(shl(include_str!("air.wgsl")));
        go(&am, "main", &[], &["u", "nrm", "z", "shadow", "~cmp", "noise", "~wrap", "air", "sky", "+"], half);
        let soft = module(sh(include_str!("soft.wgsl")));
        go(&soft, "main", &[("STEP", 1.0)], &["", "gi", "nrm", "z", "gi1"], half);
        go(&soft, "main", &[("STEP", 2.0)], &["", "gi1", "nrm", "z", "gi2"], half);
        go(&soft, "main", &[("STEP", 4.0)], &["", "gi2", "nrm", "z", "gi1"], half);
        go(&soft, "main", &[("STEP", 2.0), ("FLAT", 1.0)], &["", "air", "nrm", "z", "air1"], half);
        go(
            &module(sh(include_str!("mix.wgsl"))),
            "main",
            &[],
            &["u", "nrm", "z", "hdr", "gi1", "air1", "sky", "pic", "mix", "~", "smoke", "sunv", "L"],
            full,
        );
        if wet {
            go(&am, "dome", &[], &["u", "", "", "", "", "noise", "~wrap", "", "dome"], [48, 48]);
            go(
                &module(sh(include_str!("wet.wgsl"))),
                "main",
                &[],
                &[
                    "u", "nrm", "z", "mix", "pic", "~", "smoke", "sunv", "rain", "~cmp", "noise", "~wrap", "mir", "dome", "refl", "what", "off1",
                ],
                full,
            );
            let wm = module(sh(include_str!("wetmix.wgsl")));
            go(&wm, "soften", &[], &["u", "", "refl", "what", "z", "refl2"], full);
            go(&wm, "main", &[], &["u", "mix", "refl2", "what", "z", "mix2"], full);
        }
        let lit = if wet { "mix2" } else { "mix" };
        let bl = module(sh(include_str!("bloom.wgsl")));
        let size = |k: usize| [(w >> (k + 1)).div_ceil(8), (h >> (k + 1)).div_ceil(8)];
        for k in 0..LEVELS {
            go(
                &bl,
                "down",
                &[("FIRST", (k == 0) as u32 as f64)],
                &["", if k == 0 { lit } else { D[k - 1] }, "pic", D[k], "~"],
                size(k),
            );
        }
        for k in (0..LEVELS - 1).rev() {
            go(
                &bl,
                "upw",
                &[],
                &["", if k == LEVELS - 2 { D[LEVELS - 1] } else { Z[k + 1] }, D[k], Z[k], "~"],
                size(k),
            );
        }
        go(
            &module(sh(include_str!("screen.wgsl"))),
            "main",
            &[],
            &["u", lit, "u0", "~", "out"],
            full,
        );

        let rm = module(include_str!("light.wgsl").into());
        let vb0 = VertexBufferLayout {
            array_stride: 20,
            step_mode: VertexStepMode::Vertex,
            attributes: &vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4],
        };
        let rp = |vs: &str, fs: Option<&str>, cmpf, fmt: TextureFormat| {
            let tg = [Some(ColorTargetState {
                format: fmt,
                blend: None,
                write_mask: ColorWrites::ALL,
            })];
            dev.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(vs),
                layout: None,
                vertex: VertexState {
                    module: &rm,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: std::slice::from_ref(&vb0),
                },
                primitive: PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: TextureFormat::Depth32Float,
                    depth_write_enabled: true,
                    depth_compare: cmpf,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: fs.map(|f| FragmentState {
                    module: &rm,
                    entry_point: Some(f),
                    compilation_options: Default::default(),
                    targets: &tg,
                }),
                multiview: None,
                cache: None,
            })
        };
        let pcam = rp("vs_cam", Some("fs_cam"), CompareFunction::Greater, TextureFormat::Rgba32Float);
        let pmir = rp("vs_mir", Some("fs_mir"), CompareFunction::Greater, HF);
        let [psun, prain, plamp] = ["vs_sun", "vs_rain", "vs_lamp"].map(|n| rp(n, None, CompareFunction::Less, HF));
        let rb = |p: &RenderPipeline| {
            dev.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &p.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: ub.as_entire_binding(),
                }],
            })
        };
        let cam_bind = dev.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pcam.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: ub.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&views["rec"]),
                },
            ],
        });
        let sun_bind = rb(&psun);
        let rain_bind = rb(&prain);
        let mir_bind = dev.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pmir.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: ub.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&views["shadow"]),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(&cmp),
                },
            ],
        });
        let ym = module(include_str!("yuv_in.wgsl").into());
        let yin = [(PLANES[0], "raw"), (PLANES[1], "scr")].map(|([y, u, v], to)| {
            let p = pipe(&ym, "main", &[]);
            let b = bind(&p, &[y, u, v, "~", to]);
            (p, b)
        });
        let tp = pipe(&module(include_str!("top.wgsl").into()), "main", &[]);
        let tb = bind(&tp, &["raw", "scr", "out", "fin"]);
        let size = (w * h * 3 / 2) as u64;
        let om = module(include_str!("yuv_out.wgsl").into());
        let bufs: Vec<(&str, Buffer)> = ["fin", "out"][..1 + bare as usize]
            .iter()
            .map(|n| (*n, dev.create_buffer(&BufferDescriptor { label: None, size, usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC, mapped_at_creation: false })))
            .collect();
        let yout = bufs
            .into_iter()
            .flat_map(|(n, b)| ["light", "colour"].map(|e| (n, b.clone(), e)))
            .map(|(n, b, e)| {
                let p = pipe(&om, e, &[]);
                let g = dev.create_bind_group(&BindGroupDescriptor {
                    label: None,
                    layout: &p.get_bind_group_layout(0),
                    entries: &[
                        BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&views[n]) },
                        BindGroupEntry { binding: 1, resource: b.as_entire_binding() },
                    ],
                });
                (p, g, b)
            })
            .collect::<Vec<_>>();
        let free = (0..FLYING)
            .map(|_| dev.create_buffer(&BufferDescriptor { label: None, size: size * (1 + bare as u64), usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ, mapped_at_creation: false }))
            .collect();
        Ok(Gpu {
            wet,
            plamp,
            prain,
            pmir,
            rain_bind,
            mir_bind,
            lb,
            sides,
            slots: vec![(usize::MAX, 0); SLOTS],
            tick: 0,
            yin,
            top: (tp, tb),
            yout,
            free,
            ring: Default::default(),
            w,
            h,
            ub,
            verts,
            idx,
            n: map.idx.len() as u32,
            pcam,
            psun,
            views,
            tex,
            passes,
            cam_bind,
            sun_bind,
            sunned: false,
            dev,
            q,
        })
    }

    /// Gives a frame to the card: the recording without the interface and with it, and the depth. Some earlier frame
    /// comes back once enough of them are on the way.
    pub fn frame(&mut self, u: &U, lights: &[Lit], puffs: &[Vec4], clean: &[u8], screen: &[u8], rec: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let (w, h) = (self.w, self.h);
        self.q.write_buffer(&self.ub, 0, bytes_of(u));
        // every light keeps its shadow for as long as it is there: the map doesn't move
        self.tick += 1;
        let (mut l, mut fresh) = (vec![Vec4::ZERO; LIGHTS * 4 + PUFFS], Vec::new());
        for (k, o) in lights.iter().take(LIGHTS).enumerate() {
            let slot = self.slots.iter().position(|s| s.0 == o.id).or_else(|| {
                let (n, s) = self.slots.iter().enumerate().min_by_key(|(_, s)| s.1)?;
                if s.1 == self.tick {
                    return None;
                }
                fresh.push((n, o.pos));
                Some(n)
            });
            if let Some(n) = slot {
                self.slots[n] = (o.id, self.tick);
            }
            l[k * 4] = o.pos.extend(o.reach);
            l[k * 4 + 1] = o.col.extend(o.size);
            l[k * 4 + 2] = o.dir.extend(if o.outer >= 179.0 { -2.0 } else { o.outer.to_radians().cos() });
            l[k * 4 + 3] = Vec4::new(slot.map_or(-1.0, |n| n as f32), o.inner.to_radians().cos(), o.glow, o.hot);
        }
        for (k, p) in puffs.iter().take(PUFFS).enumerate() {
            l[LIGHTS * 4 + k] = *p;
        }
        self.q.write_buffer(&self.lb, 0, cast_slice(&l));
        for (n, at) in &fresh {
            for f in 0..6 {
                let ax = f / 2;
                let g = if f % 2 == 0 { 1.0 } else { -1.0 };
                let e = |k: usize, v: f32| {
                    let mut r = Vec4::ZERO;
                    r[k] = v;
                    r.w = -at[k] * v;
                    r
                };
                let wr = e(ax, g);
                let (near, far) = (12.0f32, 3000.0f32);
                let a = far / (far - near);
                let m = Mat4::from_cols(e((ax + 1) % 3, 1.0), e((ax + 2) % 3, 1.0), wr * a - Vec4::new(0.0, 0.0, 0.0, a * near), wr).transpose();
                self.q.write_buffer(&self.sides, 256 * (n * 6 + f) as u64, bytes_of(&m));
            }
        }
        let ext = Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let put = |n: &str, d: &[u8], k: u32, w: u32, h: u32| {
            self.q.write_texture(
                self.tex[n].as_image_copy(),
                d,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * k),
                    rows_per_image: None,
                },
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            )
        };
        put("rec", rec, 1, w, h);
        let a = (w * h) as usize;
        for ([y, u, v], pic) in PLANES.into_iter().zip([clean, screen]) {
            put(y, &pic[..a], 1, w, h);
            put(u, &pic[a..a + a / 4], 1, w / 2, h / 2);
            put(v, &pic[a + a / 4..], 1, w / 2, h / 2);
        }
        let mut e = self.dev.create_command_encoder(&Default::default());
        for (p, b) in &self.yin {
            run(&mut e, p, b, [w.div_ceil(8), h.div_ceil(8)]);
        }
        let depth = |v, c| {
            Some(RenderPassDepthStencilAttachment {
                view: v,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(c),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            })
        };
        if !self.sunned {
            self.sunned = true;
            let mut p = e.begin_render_pass(&RenderPassDescriptor {
                depth_stencil_attachment: depth(&self.views["shadow"], 1.0),
                ..Default::default()
            });
            p.set_pipeline(&self.psun);
            p.set_bind_group(0, &self.sun_bind, &[]);
            p.set_vertex_buffer(0, self.verts.slice(..));
            p.set_index_buffer(self.idx.slice(..), IndexFormat::Uint32);
            p.draw_indexed(0..self.n, 0, 0..1);
            drop(p);
            if self.wet {
                let mut p = e.begin_render_pass(&RenderPassDescriptor {
                    depth_stencil_attachment: depth(&self.views["rain"], 1.0),
                    ..Default::default()
                });
                p.set_pipeline(&self.prain);
                p.set_bind_group(0, &self.rain_bind, &[]);
                p.set_vertex_buffer(0, self.verts.slice(..));
                p.set_index_buffer(self.idx.slice(..), IndexFormat::Uint32);
                p.draw_indexed(0..self.n, 0, 0..1);
            }
        }
        for (n, _) in &fresh {
            for f in 0..6 {
                let v = self.tex["cubes"].create_view(&TextureViewDescriptor {
                    dimension: Some(TextureViewDimension::D2),
                    base_array_layer: (n * 6 + f) as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let b = self.dev.create_bind_group(&BindGroupDescriptor {
                    label: None,
                    layout: &self.plamp.get_bind_group_layout(0),
                    entries: &[BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: &self.sides,
                            offset: 256 * (n * 6 + f) as u64,
                            size: std::num::NonZeroU64::new(64),
                        }),
                    }],
                });
                let mut p = e.begin_render_pass(&RenderPassDescriptor {
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &v,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(1.0),
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                p.set_pipeline(&self.plamp);
                p.set_bind_group(0, &b, &[]);
                p.set_vertex_buffer(0, self.verts.slice(..));
                p.set_index_buffer(self.idx.slice(..), IndexFormat::Uint32);
                p.draw_indexed(0..self.n, 0, 0..1);
            }
        }
        if self.wet {
            let mut p = e.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.views["mir"],
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth(&self.views["mirz"], 0.0),
                ..Default::default()
            });
            p.set_pipeline(&self.pmir);
            p.set_bind_group(0, &self.mir_bind, &[]);
            p.set_vertex_buffer(0, self.verts.slice(..));
            p.set_index_buffer(self.idx.slice(..), IndexFormat::Uint32);
            p.draw_indexed(0..self.n, 0, 0..1);
        }
        {
            let mut p = e.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.views["map"],
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth(&self.views["zb"], 0.0),
                ..Default::default()
            });
            p.set_pipeline(&self.pcam);
            p.set_bind_group(0, &self.cam_bind, &[]);
            p.set_vertex_buffer(0, self.verts.slice(..));
            p.set_index_buffer(self.idx.slice(..), IndexFormat::Uint32);
            p.draw_indexed(0..self.n, 0, 0..1);
        }
        for (p, b, s) in &self.passes {
            run(&mut e, p, b, *s);
        }
        for [now, before] in KEPT {
            e.copy_texture_to_texture(self.tex[now].as_image_copy(), self.tex[before].as_image_copy(), ext);
        }
        run(&mut e, &self.top.0, &self.top.1, [w.div_ceil(8), h.div_ceil(8)]);
        for (k, (p, b, _)) in self.yout.iter().enumerate() {
            run(&mut e, p, b, [(w / (4 << (k % 2))).div_ceil(16), (h >> (k % 2)).div_ceil(8)]);
        }
        let to = self.free.pop().ok_or("no free buffer")?;
        for (k, (_, _, b)) in self.yout.iter().step_by(2).enumerate() {
            e.copy_buffer_to_buffer(b, 0, &to, b.size() * k as u64, b.size());
        }
        self.q.submit([e.finish()]);
        let (tx, rx) = channel();
        to.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        self.ring.push_back((to, rx));
        if self.free.is_empty() { self.done() } else { Ok(None) }
    }

    /// The oldest frame that is still on the card, None when there is none
    pub fn done(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some((b, rx)) = self.ring.pop_front() else { return Ok(None) };
        loop {
            self.dev.poll(PollType::Poll).map_err(|e| e.to_string())?;
            match rx.try_recv() {
                Ok(true) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => std::thread::sleep(std::time::Duration::from_micros(100)),
                _ => return Err("the graphics card gave no picture back".into()),
            }
        }
        let v = b.slice(..).get_mapped_range().to_vec();
        b.unmap();
        self.free.push(b);
        Ok(Some(v))
    }
}

fn run(e: &mut CommandEncoder, p: &ComputePipeline, b: &BindGroup, size: [u32; 2]) {
    let mut c = e.begin_compute_pass(&Default::default());
    c.set_pipeline(p);
    c.set_bind_group(0, b, &[]);
    c.dispatch_workgroups(size[0], size[1], 1);
}
