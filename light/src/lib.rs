//! Lights a finished recording of CS2 anew. The game records the picture without the interface and with it, how far
//! every point is and where the camera was; the map gives the walls, the sun and the lamps, the demo gives fire, blasts,
//! smokes and shots. The result is the same recording in the new light, with the interface back on top.
mod gpu;
mod scene;
mod video;

pub use scene::{Lamp, Map, Sun, lamps};
pub use video::{Input, Made};

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};
use gpu::{Gpu, LIGHTS, PUFFS, SLOTS, SUN};
use scene::{Floor, bright};

/// Numbers of a frame, as light.wgsl has them
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct U {
    vp: Mat4,
    sun_vp: Mat4,
    pos: Vec4,
    fwd: Vec4,
    right: Vec4,
    up: Vec4,
    sun: Vec4,
    sun_col: Vec4,
    size: Vec4,
    a: Vec4,
    b: Vec4,
    c: Vec4,
    d: Vec4,
    e: Vec4,
    mir_vp: Mat4,
    rain_vp: Mat4,
    prev_vp: Mat4,
    f: Vec4,
}

/// How strong everything is
mod look {
    pub const SUN: f32 = 1.16;
    pub const SHADE: f32 = 0.88;
    pub const CORNERS: f32 = 0.90;
    pub const BOUNCE: f32 = 0.90;
    pub const AIR: f32 = 1.50;
    pub const HAZE: f32 = 0.70;
    pub const BLOOM: f32 = 0.08;
    pub const EXPOSURE: f32 = 0.82;
    pub const CLOUDS: f32 = 1.0;
    pub const COLOR: f32 = 1.03;
    pub const CONTRAST: f32 = 0.08;
    pub const LAMPS: f32 = 0.65;
    pub const SMOKE: f32 = 1.0;
    pub const GLOW: f32 = 1.0;
}

/// Something of the demo that gives light or stands in its way. Seconds of the clock of the camera file.
#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub what: What,
    pub from: f64,
    pub till: f64,
    pub at: [f32; 3],
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Smoke,
    Fire,
    He,
    Flash,
    Shot,
}

/// A light that isn't the sun, as it is at this moment
#[derive(Clone, Copy)]
struct Lit {
    id: usize,
    pos: Vec3,
    reach: f32,
    col: Vec3,
    size: f32,
    dir: Vec3,
    outer: f32,
    inner: f32,
    glow: f32,
    hot: f32,
}

/// Where the camera was at a frame
#[derive(Clone, Copy, Debug)]
pub struct Cam {
    pub time: f64,
    pos: Vec3,
    fwd: Vec3,
    right: Vec3,
    up: Vec3,
    /// half of the width of the view at the distance of one
    wide: f32,
}

/// Camera file of HLAE
pub fn cams(text: &str) -> Vec<Cam> {
    let Some((_, rows)) = text.split_once("DATA") else { return Vec::new() };
    rows.lines()
        .filter_map(|l| {
            let v: Vec<f64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            let [time, x, y, z, r, p, w, fov] = *v.first_chunk::<8>()?;
            let ((sr, cr), (sp, cp), (sy, cy)) = ((r as f32).to_radians().sin_cos(), (p as f32).to_radians().sin_cos(), (w as f32).to_radians().sin_cos());
            Some(Cam {
                time,
                pos: Vec3::new(x as f32, y as f32, z as f32),
                fwd: Vec3::new(cp * cy, cp * sy, -sp),
                right: Vec3::new(-sr * sp * cy + cr * sy, -sr * sp * sy - cr * cy, -sr * cp),
                up: Vec3::new(cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp),
                wide: ((fov as f32).to_radians() / 2.0).tan(),
            })
        })
        .collect()
}

fn ramp(x: f64) -> f32 {
    let x = x.clamp(0.0, 1.0) as f32;
    x * x * (3.0 - 2.0 * x)
}

fn tone(r: f32, g: f32, b: f32) -> Vec3 {
    let c = Vec3::new(r, g, b);
    c / bright(c)
}

/// A camera this near to the muzzle looks out of the eyes of who shoots
const OWN: f32 = 75.0;

/// Lights and smokes around the camera at a moment
fn around(events: &[Event], lamps: &[Lamp], c: &Cam) -> (Vec<Lit>, Vec<Vec4>) {
    let t = c.time;
    let (mut l, mut puffs) = (Vec::new(), Vec::new());
    for (id, e) in events.iter().enumerate().filter(|(_, e)| t >= e.from && t < e.till) {
        let (d, left, p) = (t - e.from, e.till - t, Vec3::from_array(e.at));
        let base = Lit { id, pos: p, reach: 500.0, col: Vec3::ONE, size: 10.0, dir: Vec3::ZERO, outer: 180.0, inner: 180.0, glow: 1.0, hot: 110.0 };
        match e.what {
            What::Smoke => puffs.push((p + Vec3::Z * 55.0).extend(150.0 * ramp(d / 1.2) * ramp(left / 2.0) + 0.1)),
            What::Fire => {
                let s = t + id as f64 * 7.3;
                let wave = 1.0 + 0.10 * (s * 23.0).sin() + 0.08 * (s * 37.7 + 1.0).sin() + 0.07 * (s * 11.3 + 2.0).sin();
                l.push(Lit { pos: p + Vec3::Z * 42.0, reach: 620.0, col: tone(1.0, 0.40, 0.09) * 3800.0 * wave as f32 * ramp(d / 0.5) * ramp(left), size: 65.0, glow: 0.16, hot: 330.0, ..base });
            }
            What::He => l.push(Lit { pos: p + Vec3::Z * 20.0, reach: 1100.0, col: tone(1.0, 0.62, 0.30) * 70000.0 * (-d / 0.06).exp() as f32, size: 30.0, hot: 300.0, ..base }),
            What::Flash => l.push(Lit { pos: p + Vec3::Z * 10.0, reach: 1400.0, col: tone(0.97, 1.0, 1.05) * 26000.0 * (-d / 0.045).exp() as f32, size: 12.0, ..base }),
            What::Shot => {
                let own = p.distance(c.pos) < OWN;
                l.push(Lit { reach: 420.0, col: tone(1.0, 0.56, 0.28) * 1700.0 * (1.0 - ramp((d - 0.018) / 0.028)), size: 24.0, glow: if own { 0.0 } else { 0.8 }, ..base })
            }
        }
    }
    // the nearest lamps; far ones go out slowly
    let mut near: Vec<(f32, usize)> = lamps.iter().enumerate().map(|(n, o)| (Vec3::from_array(o.pos).distance(c.pos), n)).filter(|(d, _)| *d < 2200.0).collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (d, n) in near.into_iter().take(SLOTS - 6) {
        let o = &lamps[n];
        l.push(Lit {
            id: 100_000 + n,
            pos: Vec3::from_array(o.pos),
            reach: o.range.clamp(180.0, 560.0),
            col: Vec3::from_array(o.color) * 150.0 * o.power.sqrt() * look::LAMPS * ramp((2200.0 - d as f64) / 500.0),
            size: o.size.max(4.0),
            dir: Vec3::from_array(o.dir),
            outer: o.outer,
            inner: o.inner,
            glow: 1.0,
            hot: 0.0,
        });
    }
    (l, puffs)
}

/// Smoke and dust that no list of smokes knows about may be there
fn dusty(events: &[Event], t: f64) -> bool {
    events.iter().any(|e| match e.what {
        What::He => t >= e.from && t < e.from + 3.0,
        What::Fire => t >= e.from && t < e.till + 2.0,
        _ => false,
    })
}

/// The game leaves out shadows of the sun for this long at most, seconds
const GAP: f32 = 0.045;

/// The camera didn't walk there, the recording goes on somewhere else
fn jumped(a: &Cam, b: &Cam) -> bool {
    !(-1e-3..0.1).contains(&(b.time - a.time)) || a.pos.distance(b.pos) > 60.0
}

/// A map in the new light, ready for recordings of one size
pub struct Light {
    gpu: Gpu,
    w: u32,
    h: u32,
    wet: bool,
    bare: bool,
    sun: Vec4,
    sun_col: Vec4,
    sun_vp: Mat4,
    rain_vp: Mat4,
    floor: Option<Floor>,
    lamps: Vec<Lamp>,
}

impl Light {
    /// `wet`: after rain. `bare`: the lit picture without the interface is needed as well.
    pub fn new(map: &Map, sun: &Sun, lamps: Vec<Lamp>, (w, h): (u32, u32), wet: bool, bare: bool) -> Result<Light, String> {
        if w % 8 != 0 || h % 2 != 0 || w < 64 || h < 64 {
            return Err(format!("no light for a picture of {w}x{h}"));
        }
        let (sun_vp, point, deep) = sun.view(map, SUN);
        let gpu = Gpu::new(w, h, map, wet, bare)?;
        Ok(Light { gpu, w, h, wet, bare, sun: sun.to().extend(point), sun_col: sun.light().extend(deep), sun_vp, rain_vp: scene::rain(map), floor: wet.then(|| Floor::new(map)), lamps })
    }

    /// `n`: number of the frame. `dt`: seconds since the one before, `old`: the camera of that one.
    fn numbers(&self, c: &Cam, start: f64, n: usize, events: &[Event], eye: f32, (dt, old): (f32, Option<Mat4>)) -> (U, Vec<Lit>, Vec<Vec4>) {
        let (w, h) = (self.w as f32, self.h as f32);
        let (l, puffs) = around(events, &self.lamps, c);
        let high = c.wide * h / w;
        let vp = Mat4::perspective_infinite_reverse_rh(2.0 * high.atan(), w / h, 1.0) * Mat4::look_to_rh(c.pos, c.fwd, c.up);
        let floor = self.floor.as_ref().map_or(0.0, |f| f.under(c.pos));
        // the mirrored camera sees more: a puddle shows what is beside the screen too
        let mir_vp = Mat4::from_scale(Vec3::new(1.0 / 1.5, 1.0 / 1.5, 1.0)) * vp * Mat4::from_cols(Vec4::X, Vec4::Y, -Vec4::Z, Vec4::new(0.0, 0.0, 2.0 * floor, 1.0));
        let yes = |b: bool| b as u32 as f32;
        let (prev_vp, fresh) = (old.unwrap_or(vp), old.map_or(0.0, |_| 1.0 - (-dt / 0.25).exp()));
        let u = U {
            vp,
            sun_vp: self.sun_vp,
            pos: c.pos.extend((c.time - start) as f32),
            fwd: c.fwd.extend(c.wide),
            right: c.right.extend(high),
            up: c.up.extend(n as f32),
            sun: self.sun,
            sun_col: self.sun_col,
            size: Vec4::new(w, h, 1.0 / w, 1.0 / h),
            a: Vec4::new(look::SUN, if self.sun_col.y > 0.0 { look::SHADE } else { 1.0 }, look::CORNERS, look::BOUNCE),
            b: Vec4::new(look::AIR, look::HAZE, look::BLOOM, look::EXPOSURE * eye),
            c: Vec4::new(look::CLOUDS, look::COLOR, look::CONTRAST, 0.0),
            d: Vec4::new(l.len().min(LIGHTS) as f32, puffs.len().min(PUFFS) as f32, yes(self.wet), floor),
            e: Vec4::new(look::SMOKE, look::GLOW, yes(l.iter().any(|o| o.hot > 200.0)), fresh),
            mir_vp,
            rain_vp: self.rain_vp,
            prev_vp,
            f: Vec4::new(yes(dusty(events, c.time)), dt, GAP.max(11.5 * dt), 0.0),
        };
        (u, l, puffs)
    }
}

/// The eye gets used to dark places: how much brighter a picture should be
fn want(luma: &[u8]) -> f32 {
    let (mut s, mut n) = (0.0f32, 0.0f32);
    for c in luma.iter().step_by(61) {
        s += (*c as f32 - 16.0) / 219.0;
        n += 1.0;
    }
    (0.50 / (s / n.max(1.0)).max(0.02)).powf(0.7).clamp(0.92, 1.32)
}
