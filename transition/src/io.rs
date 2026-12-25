// Reading the recorded frames and the exported demo data.
use crate::clock::Clock;
use glam::Vec3;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// the usual frame rate, numbers of frames in the settings and plans are meant for it. The real one is in the clock
pub const FPS: f32 = 60.0;
const TICKRATE: f32 = 64.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Cam {
    pub pos: Vec3,
    pub fwd: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// tangents of half the field of view, across and up
    pub tx: f32,
    pub ty: f32,
    /// pitch, yaw, roll in degrees
    pub ang: [f32; 3],
}

impl Cam {
    pub fn new(pos: Vec3, ang: [f32; 3], fov_h: f32, aspect: f32) -> Cam {
        let (sp, cp) = ang[0].to_radians().sin_cos();
        let (sy, cy) = ang[1].to_radians().sin_cos();
        let (sr, cr) = ang[2].to_radians().sin_cos();
        let tx = (fov_h.to_radians() * 0.5).tan();
        Cam {
            pos,
            tx,
            ty: tx / aspect,
            ang,
            fwd: Vec3::new(cp * cy, cp * sy, -sp),
            right: Vec3::new(-sr * sp * cy + cr * sy, -sr * sp * sy - cr * cy, -sr * cp),
            up: Vec3::new(cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp),
        }
    }

    pub fn lerp(a: &Cam, b: &Cam, k: f32, aspect: f32) -> Cam {
        if k <= 0.0 {
            return *a;
        }
        if k >= 1.0 {
            return *b;
        }
        let turn = |x: f32, y: f32| {
            let mut e = (y - x) % 360.0;
            if e > 180.0 {
                e -= 360.0
            }
            if e < -180.0 {
                e += 360.0
            }
            x + e * k
        };
        let tx = a.tx + (b.tx - a.tx) * k;
        let ang = std::array::from_fn(|i| turn(a.ang[i], b.ang[i]));
        Cam::new(a.pos.lerp(b.pos, k), ang, 2.0 * tx.atan().to_degrees(), aspect)
    }

    /// The camera goes in a small bow around what it looks at and is back at the end, `t` from 0 to 1
    pub fn around(&self, t: f32, aspect: f32) -> Cam {
        use std::f32::consts::PI;
        /// how far away the middle of the bow is, and how far the camera goes to the side, units
        const FAR: f32 = 400.0;
        const SIDE: f32 = 9.0;
        let k = (PI * t.clamp(0.0, 1.0)).sin().powi(2);
        let side = SIDE * k * (2.0 * PI * t).cos().mul_add(0.25, 1.0);
        let [pitch, yaw, roll] = self.ang;
        let pos = self.pos + self.right * side + self.up * (2.0 * k);
        let turn = (side / FAR).atan().to_degrees();
        Cam::new(pos, [pitch + 0.25 * k, yaw + turn, roll], 2.0 * self.tx.atan().to_degrees(), aspect)
    }

    /// direction of a point on the picture (0..1), scaled so that the depth along the view axis is 1
    #[inline]
    pub fn ray(&self, x: f32, y: f32) -> Vec3 {
        self.fwd + self.right * ((x * 2.0 - 1.0) * self.tx) + self.up * ((1.0 - y * 2.0) * self.ty)
    }

    /// (x, y) on the picture, 0..1
    pub fn project(&self, p: Vec3) -> (f32, f32) {
        let r = p - self.pos;
        let z = r.dot(self.fwd).max(1.0);
        (0.5 + 0.5 * r.dot(self.right) / (self.tx * z), 0.5 - 0.5 * r.dot(self.up) / (self.ty * z))
    }

    /// the zoom jumps between these two frames
    pub fn cut(&self, next: &Cam) -> bool {
        !(0.8..1.25).contains(&(next.tx / self.tx))
    }

    /// clearly not the same view
    pub fn differs(&self, o: &Cam) -> bool {
        self.pos.distance(o.pos) > 0.004 || self.fwd.distance(o.fwd) > 2e-5 || (self.tx - o.tx).abs() > 1e-5
    }
}

/// packed pixel numbers have 22 bits (2560x1600 fits)
pub const PIX: u32 = 0x3fffff;

/// a length given in pixels of a 720p picture
pub fn px(h: usize, v: usize) -> usize {
    ((v * h) as f32 / 720.0).round().max(1.0) as usize
}

pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub color: Vec<u8>,
    pub z: Vec<f32>,
    pub cam: Cam,
    pub weapon_z: f32,
}

impl Frame {
    #[inline]
    pub fn pos(&self, i: usize) -> Vec3 {
        let (x, y) = (i % self.w, i / self.w);
        let ray = self.cam.ray((x as f32 + 0.5) / self.w as f32, (y as f32 + 0.5) / self.h as f32);
        self.cam.pos + ray * self.z[i]
    }
}

pub const SKY_Z: f32 = 7000.0;

fn open_png(p: &Path) -> Result<image::DynamicImage, String> {
    image::open(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
}

pub fn read_rgba(p: &Path, w: usize, h: usize) -> Result<Vec<u8>, String> {
    let i = open_png(p)?.to_rgba8();
    if (i.width() as usize, i.height() as usize) != (w, h) {
        return Err(format!("{} has another size than the other frames", p.display()));
    }
    Ok(i.into_raw())
}

/// The camera of every recorded frame
pub fn cams(dir: &Path, aspect: f32) -> Result<HashMap<usize, Cam>, String> {
    let p = dir.join("cam.csv");
    let text = fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    let numbers = |l: &str| l.split(',').filter_map(|s| s.trim().parse().ok()).collect::<Vec<f32>>();
    let cam = |v: Vec<f32>| (v[0] as usize, Cam::new(Vec3::new(v[1], v[2], v[3]), [v[4], v[5], v[6]], v[7], aspect));
    Ok(text.lines().map(numbers).filter(|v| v.len() >= 8).map(cam).collect())
}

/// The recording of one game. Its frames are asked for by the frame of the video
pub struct Side {
    pub dir: PathBuf,
    pub clock: Arc<Clock>,
    cams: HashMap<usize, Cam>,
    far: f32,
    sky: f32,
    /// everything closer than this may be the weapon
    weapon_z: f32,
    /// the depth is the distance along the ray, not along the view axis
    pub radial: bool,
    pub w: usize,
    pub h: usize,
}

impl Side {
    pub fn open(dir: &Path, weapon_z: f32, clock: Arc<Clock>) -> Result<Side, String> {
        let bad = |p: &Path, e: &dyn std::fmt::Display| format!("cannot read {}: {e}", p.display());
        let p = dir.join("depth/meta.json");
        let text = fs::read_to_string(&p).map_err(|e| bad(&p, &e))?;
        let meta: serde_json::Value = serde_json::from_str(&text).map_err(|e| bad(&p, &e))?;
        let far = meta["far"].as_f64().ok_or_else(|| bad(&p, &"no far plane"))? as f32;
        let sky = meta["sky"].as_f64().map(|v| v as f32).unwrap_or(far * 0.98);
        // the pictures themselves say how big they are
        let color = dir.join("color");
        let mut files = fs::read_dir(&color).map_err(|e| bad(&color, &e))?.flatten().map(|e| e.path());
        let any = files.find(|p| p.extension().is_some_and(|e| e == "png")).ok_or_else(|| bad(&color, &"no pictures"))?;
        let (w, h) = image::image_dimensions(&any).map_err(|e| bad(&any, &e))?;
        let (w, h) = (w as usize, h as usize);
        if w * h > PIX as usize {
            return Err(format!("the frames are too big for the transition: {w}x{h}"));
        }
        let cams = cams(dir, w as f32 / h as f32)?;
        Ok(Side { w, h, clock, dir: dir.into(), cams, far, sky, weapon_z, radial: meta["distance"] == "ray" })
    }

    pub fn has_cam(&self, k: usize) -> bool {
        self.cams.contains_key(&self.clock.frame(k))
    }

    /// camera of the recorded picture that frame `k` shows
    pub fn cam(&self, k: usize) -> &Cam {
        &self.cams[&self.clock.frame(k)]
    }

    /// The camera between two frames; the frames around `t` have to be there
    pub fn cam_at(&self, t: f32) -> Cam {
        self.cam_rec(self.clock.at(t).max(0.0))
    }

    /// the same for a recorded moment
    pub fn cam_rec(&self, t: f32) -> Cam {
        let a = &self.cams[&(t as usize)];
        match self.cams.get(&(t as usize + 1)) {
            Some(b) if t.fract() > 0.0 => Cam::lerp(a, b, t.fract(), self.w as f32 / self.h as f32),
            _ => *a,
        }
    }

    pub fn load(&self, k: usize) -> Result<Frame, String> {
        self.load_rec(self.clock.frame(k))
    }

    /// a frame by its number in the recording
    pub fn load_rec(&self, k: usize) -> Result<Frame, String> {
        let (w, h) = (self.w, self.h);
        let depth = self.dir.join(format!("depth/{k:05}.png"));
        let (c, d) = rayon::join(
            || read_rgba(&self.dir.join(format!("color/{k:05}.png")), w, h),
            || open_png(&depth).map(|d| d.to_luma16()),
        );
        let (mut color, d) = (c?, d?);
        if (d.width() as usize, d.height() as usize) != (w, h) {
            return Err(format!("{} has another size than the picture", depth.display()));
        }
        let l = (1.0 + self.far).ln() / 65535.0;
        let real = |v: u16| {
            let d = (v as f32 * l).exp() - 1.0;
            if d >= self.sky { SKY_Z } else { d.max(1.0) }
        };
        let mut z: Vec<f32> = d.into_raw().into_iter().map(real).collect();
        let cam = *self.cams.get(&k).ok_or_else(|| format!("no camera for frame {k} in {}", self.dir.display()))?;
        if self.radial {
            for (i, d) in z.iter_mut().enumerate().filter(|q| *q.1 < SKY_Z) {
                *d /= ray_len(&cam, i, w, h)
            }
        }
        color.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        // Through a sniper scope (40 degrees and less across a 4:3 picture, a wide one shows more at the sides) the weapon
        // is not drawn, whatever is near is the map
        Ok(Frame { w, h, color, z, weapon_z: if cam.ty < 0.374 * 0.75 { 0.0 } else { self.weapon_z }, cam })
    }

    /// The same frame at 720p: the plan (cuts, order, groups) does not depend on the size of the pictures
    pub fn load_small(&self, k: usize) -> Result<Frame, String> {
        let f = self.load(k)?;
        if f.h <= 720 {
            return Ok(f);
        }
        let (w, h) = ((f.w as f32 * 720.0 / f.h as f32).round() as usize, 720);
        let color = shrink(&f.color, f.w, f.h, w, h);
        let from = |i: usize| ((2 * (i / w) + 1) * f.h / (2 * h)) * f.w + (2 * (i % w) + 1) * f.w / (2 * w);
        let z = (0..w * h).map(|i| f.z[from(i)]).collect();
        Ok(Frame { w, h, color, z, cam: f.cam, weapon_z: f.weapon_z })
    }
}

/// area average of a 4 channel picture
pub fn shrink(c: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Vec<u8> {
    let span = |i: usize, n: usize, m: usize| -> Vec<(usize, f32)> {
        let (a, b) = (i as f32 * m as f32 / n as f32, (i + 1) as f32 * m as f32 / n as f32);
        let part = |j: usize| (j, (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0));
        (a as usize..(b.ceil() as usize).min(m)).map(part).collect()
    };
    let xs: Vec<_> = (0..nw).map(|x| span(x, nw, w)).collect();
    let mut o = vec![0u8; nw * nh * 4];
    o.par_chunks_exact_mut(nw * 4).enumerate().for_each(|(y, row)| {
        let ys = span(y, nh, h);
        for x in 0..nw {
            let (mut q, mut n) = ([0f32; 4], 0.0);
            for (v, ky) in &ys {
                for (u, kx) in &xs[x] {
                    let k = kx * ky;
                    n += k;
                    let i = (v * w + u) * 4;
                    for j in 0..4 {
                        q[j] += c[i + j] as f32 * k
                    }
                }
            }
            for j in 0..4 {
                row[x * 4 + j] = (q[j] / n + 0.5) as u8
            }
        }
    });
    o
}

/// length of the ray through a pixel per unit of depth along the view axis
fn ray_len(cam: &Cam, i: usize, w: usize, h: usize) -> f32 {
    let x = ((i % w) as f32 + 0.5) / w as f32 * 2.0 - 1.0;
    let y = ((i / w) as f32 + 0.5) / h as f32 * 2.0 - 1.0;
    (1.0 + (x * cam.tx).powi(2) + (y * cam.ty).powi(2)).sqrt()
}

/// Some recordings store the distance along the ray instead of the depth along the view axis (flat walls look bent
/// then). Both games show the same map, so the other side tells which one it is.
pub fn looks_radial(a: &Frame, b: &Frame) -> bool {
    let (mut flat, mut ray) = (vec![], vec![]);
    for i in (0..a.z.len()).step_by(7) {
        let r = ray_len(&b.cam, i, a.w, a.h);
        let (p, q) = (a.z[i], b.z[i]);
        if r > 1.2 && p > 60.0 && q > 60.0 && p < 4000.0 && q < 4000.0 {
            flat.push((q / p).ln().abs());
            ray.push((q / p / r).ln().abs())
        }
    }
    if flat.len() < 500 {
        return false;
    }
    let med = |v: &mut Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    med(&mut ray) < 0.5 * med(&mut flat)
}

/// A player at one moment
pub struct Body {
    pub who: usize,
    pub feet: Vec3,
    pub alive: bool,
}

/// The players of the demo: feet position and life per tick
#[derive(Default)]
pub struct Replay {
    clock: Arc<Clock>,
    ticks: usize,
    pub players: usize,
    cells: Vec<(Vec3, bool)>,
    pub pov: usize,
    /// kills of the recorded player, in frames of the video, and who died
    pub kills: Vec<(f32, usize)>,
}

impl Replay {
    pub fn open(dir: &Path, clock: Arc<Clock>) -> Result<Replay, String> {
        let bad = |n: &str| format!("cannot read {}", dir.join(n).display());
        let b = fs::read(dir.join("frames.bin")).map_err(|_| bad("frames.bin"))?;
        let cell = |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        if b.len() < 16 || cell(0) != 0x31524643 {
            return Err(bad("frames.bin"));
        }
        let (ticks, players) = (cell(2) as usize, cell(3) as usize);
        if b.len() < 16 + ticks * players * 48 {
            return Err(bad("frames.bin"));
        }
        let num = |i: usize| f32::from_bits(cell(i));
        let one = |i: usize| (Vec3::new(num(4 + i * 12), num(5 + i * 12), num(6 + i * 12)), cell(12 + i * 12) & 1 == 1);
        let cells = (0..ticks * players).map(one).collect();
        let names = fs::read_to_string(dir.join("players.txt")).map_err(|_| bad("players.txt"))?;
        let pov = names.lines().position(|l| l.split('\t').nth(3) == Some("1")).unwrap_or(usize::MAX);
        let events = fs::read_to_string(dir.join("events.txt")).unwrap_or_default();
        let kill = |l: &str| {
            let v: Vec<&str> = l.split('\t').collect();
            let mine = v.len() > 3 && v[1] == "kill" && v[2].parse() == Ok(pov);
            mine.then(|| Some((v[0].parse::<f32>().ok()?, v[3].parse().ok()?))).flatten()
        };
        let kills = events.lines().filter_map(kill).map(|(t, who)| (clock.video(t * clock.fps / TICKRATE), who)).collect();
        Ok(Replay { clock, ticks, players, cells, pov, kills })
    }

    /// everybody but the recorded player at a moment given in frames
    pub fn at(&self, frame: f32) -> Vec<Body> {
        if self.ticks == 0 {
            return vec![];
        }
        let t = self.clock.at(frame).max(0.0) * TICKRATE / self.clock.fps;
        let (i, k) = ((t as usize).min(self.ticks - 1), t.fract());
        let j = (i + 1).min(self.ticks - 1);
        let body = |p: usize| {
            let ((a, alive), (b, _)) = (self.cells[i * self.players + p], self.cells[j * self.players + p]);
            let feet = if a.distance(b) < 60.0 { a.lerp(b, k) } else { a };
            (a != Vec3::ZERO).then_some(Body { who: p, feet, alive })
        };
        (0..self.players).filter(|p| *p != self.pov).filter_map(body).collect()
    }
}
