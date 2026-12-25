// One picture that two games run in at the same time: a line comes in from the right and turns around the middle, on
// one side of it is the first game, on the other side the second one. What crosses the line goes on in the other game: the
// second one is turned by the little that its camera is off.
use crate::blur::Exposure;
use crate::gpu::Gpu;
use crate::{Args, BATCH, Split, clock::Clock, encode, halt, hud, io, sound};
use bytemuck::{Pod, Zeroable, bytes_of};
use glam::{Mat3, Vec2};
use rayon::prelude::*;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

/// moments of a frame
const MOST: usize = 32;
const FEW: usize = 8;
/// the cameras are never further apart than some degrees, everything else is a mistake of the recording
const NEAR: f32 = 0.995;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Info {
    w: u32,
    h: u32,
    n: u32,
    wide: f32,
    linear: [f32; 4],
    /// from a place in the first game to the one in the second, columns
    turn: [[f32; 4]; 3],
    /// direction to the second game, distance of the line from the middle, brightness of the line
    at: [[f32; 4]; MOST],
}

fn ease(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * t * (t * (6.0 * t - 15.0) + 10.0)
}

/// The line at a moment
#[derive(Clone, Copy, Debug, PartialEq)]
struct Line {
    /// direction to the second game, radians against the clock
    turn: f32,
    /// from the middle of the picture
    off: f32,
}

impl Split {
    fn line(&self, t: f32, wide: f32) -> Line {
        let part = |at: usize, len: usize| ease((t - at as f32) / len.max(1) as f32);
        let turn = self.turns.iter().map(|q| q.by * part(q.at, q.len)).sum::<f32>().to_radians();
        let out = turn.cos().abs() * wide * 0.5 + turn.sin().abs() * 0.5 + 0.08;
        Line { turn, off: out * (1.0 - part(self.enter.0, self.enter.1) - part(self.leave.0, self.leave.1)) }
    }
}

impl Line {
    fn dir(&self) -> Vec2 {
        Vec2::from_angle(self.turn)
    }

    /// the weapon is on the side of the second game
    fn armed(&self, wide: f32) -> bool {
        Vec2::new(0.25 * wide, 0.25).dot(self.dir()) > self.off
    }

    /// how much of the picture is the first game
    #[cfg(test)]
    fn share(&self, wide: f32) -> f32 {
        let (x, y, d) = (wide * 0.5, 0.5, self.dir());
        let all = [Vec2::new(-x, -y), Vec2::new(x, -y), Vec2::new(x, y), Vec2::new(-x, y)];
        let far = |p: Vec2| self.off - p.dot(d);
        let mut part = vec![];
        for i in 0..4 {
            let (a, b) = (all[i], all[(i + 1) % 4]);
            if far(a) >= 0.0 {
                part.push(a)
            }
            if (far(a) > 0.0) != (far(b) > 0.0) && far(a) != far(b) {
                part.push(a + (b - a) * (far(a) / (far(a) - far(b))))
            }
        }
        (0..part.len()).map(|i| part[i].perp_dot(part[(i + 1) % part.len()]) * 0.5).sum::<f32>() / wide
    }
}

/// How much of the first game is heard in every frame. Both at once would double every shot, so it is only the game that
/// has the weapon, with a short fade when the line goes over it
fn heard(s: &Split, frames: usize, wide: f32, fps: f32) -> Vec<f64> {
    let fade = (fps / 20.0) as i32;
    let first = |k: i32| !s.line(k as f32, wide).armed(wide) as i32 as f64;
    (0..frames as i32).map(|k| (k - fade..=k + fade).map(first).sum::<f64>() / (2 * fade + 1) as f64).collect()
}

/// Where a direction that is seen at a place of the picture of `a` is in the picture of `b`. Places go from -1 to 1
fn turned(a: &io::Cam, b: &io::Cam) -> Mat3 {
    let world = Mat3::from_cols(a.right * a.tx, a.up * a.ty, a.fwd);
    Mat3::from_cols(b.right / b.tx, b.up / b.ty, b.fwd).transpose() * world
}

struct Card {
    gpu: Gpu,
    pipe: ComputePipeline,
    sampler: Sampler,
    size: Extent3d,
}

/// a frame of a game: the picture without the HUD, the HUD, the scope
type Layers = (Vec<u8>, Vec<u8>, Vec<u8>, bool);

impl Card {
    fn new(w: u32, h: u32) -> Result<Card, String> {
        let gpu = Gpu::new(w, h)?;
        let source = ShaderSource::Wgsl(include_str!("split.wgsl").into());
        let module = gpu.dev.create_shader_module(ShaderModuleDescriptor { label: None, source });
        let pipe = gpu.dev.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let desc = SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        };
        let sampler = gpu.dev.create_sampler(&desc);
        gpu.check()?;
        Ok(Card { gpu, pipe, sampler, size: Extent3d { width: w, height: h, depth_or_array_layers: 2 } })
    }

    fn pair(&self, a: &[u8], b: &[u8], format: TextureFormat) -> TextureView {
        let desc = TextureDescriptor {
            label: None,
            size: self.size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        let row = a.len() as u32 / self.size.height;
        let all = [a, b].concat();
        let tex = self.gpu.dev.create_texture(&desc);
        let rows = TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(self.size.height) };
        self.gpu.q.write_texture(tex.as_image_copy(), &all, rows, self.size);
        tex.create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() })
    }

    fn frame(&self, wide: f32, turn: Mat3, l: &[Layers; 2], moments: &[[f32; 4]]) -> Result<Vec<u8>, String> {
        let g = &self.gpu;
        let mut at = [[0.0; 4]; MOST];
        at[..moments.len()].copy_from_slice(moments);
        let linear = [l[0].3 as u32 as f32, l[1].3 as u32 as f32, 0.0, 0.0];
        let info = Info { w: self.size.width, h: self.size.height, n: moments.len() as u32, wide, linear, turn: turn.to_cols_array_2d().map(|c| [c[0], c[1], c[2], 0.0]), at };
        let info = g.dev.create_buffer_init(&BufferInitDescriptor { label: None, contents: bytes_of(&info), usage: BufferUsages::UNIFORM });
        let clean = self.pair(&l[0].0, &l[1].0, TextureFormat::Rgba8Unorm);
        let hud = self.pair(&l[0].1, &l[1].1, TextureFormat::Rgba8Unorm);
        let scope = self.pair(&l[0].2, &l[1].2, TextureFormat::R8Unorm);
        let r = [
            info.as_entire_binding(),
            BindingResource::TextureView(&clean),
            BindingResource::TextureView(&hud),
            BindingResource::TextureView(&scope),
            BindingResource::Sampler(&self.sampler),
            g.out.as_entire_binding(),
        ];
        let entries: Vec<_> = r.into_iter().enumerate().map(|(i, resource)| BindGroupEntry { binding: i as u32, resource }).collect();
        let layout = &self.pipe.get_bind_group_layout(0);
        let bind = g.dev.create_bind_group(&BindGroupDescriptor { label: None, layout, entries: &entries });
        let mut enc = g.dev.create_command_encoder(&Default::default());
        {
            let mut c = enc.begin_compute_pass(&Default::default());
            c.set_pipeline(&self.pipe);
            c.set_bind_group(0, &bind, &[]);
            c.dispatch_workgroups(self.size.width.div_ceil(8), self.size.height.div_ceil(8), 1);
        }
        enc.copy_buffer_to_buffer(&g.out, 0, &g.read, 0, g.read.size());
        g.q.submit([enc.finish()]);
        g.picture()
    }
}

pub fn render(a: &Args, s: &Split, sound: &Path, progress: &(dyn Fn(u64, u64) + Sync), stop: &AtomicBool) -> Result<(), String> {
    let end = s.turns.iter().map(|t| t.at + t.len).fold(s.enter.0 + s.enter.1, usize::max);
    if !a.switches.is_empty() || end > s.leave.0 || s.leave.0 + s.leave.1 > a.frames || a.frames == 0 {
        return Err("the split screen does not fit into the clip".into());
    }
    let dirs = a.dirs();
    let clock = Arc::new(Clock::new(&[]).with_fps(a.fps));
    let src = dirs.map(|d| hud::source(d, clock.clone()));
    let clean = |side: usize, k: usize| dirs[side].join(format!("clean/{k:05}.png"));
    let mut need = dirs.map(|d| d.join("audio.wav")).to_vec();
    for side in 0..2 {
        need.extend((0..a.frames).map(|k| clean(side, k)));
        need.extend((0..a.frames).filter_map(|k| src[side].layer_file(k)));
    }
    let missing: Vec<_> = need.par_iter().filter(|p| !std::fs::metadata(p).is_ok_and(|m| m.len() > 0)).collect();
    if let Some(p) = missing.first() {
        return Err(format!("{} files are missing or empty, the first one is {}", missing.len(), p.display()));
    }
    let size = |side: usize| image::image_dimensions(clean(side, 0)).map_err(|e| format!("cannot read {}: {e}", clean(side, 0).display()));
    let (w, h) = size(0)?;
    if size(1)? != (w, h) {
        return Err("the two recordings have different sizes".into());
    }
    let cams = [io::cams(dirs[0], w as f32 / h as f32)?, io::cams(dirs[1], w as f32 / h as f32)?];
    halt(stop)?;

    let wide = a.out_size.0 as f32 / a.out_size.1 as f32;
    let line = |t: f32| s.line(t, wide);
    let changes = [s.enter, s.leave].into_iter().chain(s.turns.iter().map(|t| (t.at, t.len))).collect();
    sound::Mix {
        ffmpeg: &a.ffmpeg,
        sides: [&dirs[0].join("audio.wav"), &dirs[1].join("audio.wav")],
        clock: &clock,
        changes: vec![],
        air: changes,
        frames: a.frames,
        music: a.music.as_deref(),
        game: a.game as f64,
        shares: Some(heard(s, a.frames, wide, a.fps)),
    }
    .write(sound)?;
    halt(stop)?;

    let card = Card::new(w, h)?;
    let blur = Exposure::new(a.blur, a.fps);
    let mut video = encode::Encoder::start(&a.ffmpeg, (w as usize, h as usize), a.fps, a.out_size, sound, &a.encoder, &a.out)?;
    let read = |side: usize, k: usize| -> Result<Layers, String> {
        let (w, h) = (w as usize, h as usize);
        let (c, l) = rayon::join(|| io::read_rgba(&clean(side, k), w, h), || src[side].load(k, w, h, false));
        let (l, scope, linear) = l?.apart();
        Ok((c?, l, scope, linear))
    };
    let half = blur.pieces() * 0.5;
    let mut n = 0;
    for c in (0..a.frames).collect::<Vec<_>>().chunks(2 * BATCH) {
        halt(stop)?;
        let both = |k: &usize| {
            let (a, b) = rayon::join(|| read(0, *k), || read(1, *k));
            Ok::<_, String>([a?, b?])
        };
        let loaded = c.par_iter().map(both).collect::<Result<Vec<_>, _>>()?;
        for (k, l) in c.iter().zip(&loaded) {
            let turn = match (cams[0].get(k), cams[1].get(k)) {
                (Some(a), Some(b)) if a.fwd.dot(b.fwd) > NEAR => turned(a, b),
                _ => Mat3::IDENTITY,
            };
            let k = *k as f32;
            let still = line(k - half) == line(k + half);
            let moment = |u: f32| {
                let q = line(k + u * blur.pieces());
                [q.dir().x, q.dir().y, q.off, if still { 0.3 } else { 1.0 }]
            };
            let moments: Vec<_> = blur.shares(if still { FEW } else { MOST }).into_iter().map(moment).collect();
            video.frame(&card.frame(wide, turn, l, &moments)?)?;
            n += 1;
            progress(n, a.frames as u64);
        }
    }
    video.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Turn;
    use glam::Vec3;

    const WIDE: f32 = 16.0 / 9.0;

    fn split() -> Split {
        Split { enter: (10, 40), leave: (300, 40), turns: vec![Turn { at: 100, len: 60, by: 90.0 }, Turn { at: 200, len: 60, by: 90.0 }] }
    }

    #[test]
    fn games_change_sides() {
        let s = split();
        let at = |t: f32| s.line(t, WIDE);
        // which game is seen at a place of the picture
        let second = |t: f32, x: f32, y: f32| Vec2::new(x, y).dot(at(t).dir()) > at(t).off;
        assert!((at(0.0).share(WIDE) - 1.0).abs() < 1e-4 && at(340.0).share(WIDE) < 1e-4);
        assert!([60.0, 130.0, 180.0, 280.0].iter().all(|t| (at(*t).share(WIDE) - 0.5).abs() < 1e-4));
        assert!(!second(60.0, -0.5, 0.0) && second(60.0, 0.5, 0.0));
        assert!(!second(180.0, 0.0, -0.3) && second(180.0, 0.0, 0.3));
        assert!(second(280.0, -0.5, 0.0) && !second(280.0, 0.5, 0.0));
    }

    #[test]
    fn one_game_is_heard() {
        let mut s = split();
        s.turns.iter_mut().for_each(|t| t.by = 180.0);
        let v = heard(&s, 341, WIDE, io::FPS);
        assert_eq!([0, 60, 99, 180, 280, 340].map(|k| v[k]), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        // both together only for a moment at each of the three changes
        assert!(v.iter().filter(|k| **k > 0.0 && **k < 1.0).count() <= 3 * 6);
        // the shot of the kill is still in the game that it was seen in
        assert!(v[100..106].iter().all(|k| *k == 0.0));
    }

    #[test]
    fn the_second_game_is_turned_onto_the_first() {
        let cam = |pitch: f32, yaw: f32| io::Cam::new(Vec3::ZERO, [pitch, yaw, 0.0], 90.0, 4.0 / 3.0);
        let (a, b) = (cam(5.0, 30.0), cam(5.4, 31.2));
        let see = |c: &io::Cam, v: Vec3| Vec2::new(v.dot(c.right) / c.tx, v.dot(c.up) / c.ty) / v.dot(c.fwd);
        for v in [a.fwd, a.fwd + a.right * 0.6 - a.up * 0.4, a.fwd - a.right * 0.9 + a.up * 0.5] {
            let q = turned(&a, &b) * see(&a, v).extend(1.0);
            assert!((q.truncate() / q.z).distance(see(&b, v)) < 1e-5);
        }
        assert!(turned(&a, &a).abs_diff_eq(Mat3::IDENTITY, 1e-6));
    }

    #[test]
    fn nothing_jumps() {
        let s = split();
        for i in 0..3400 {
            let (a, b) = (s.line(i as f32 / 10.0, WIDE), s.line((i + 1) as f32 / 10.0, WIDE));
            assert!(a.dir().distance(b.dir()) < 0.01 && (a.off - b.off).abs() < 0.02, "{i} {a:?} {b:?}");
        }
    }
}
