// When every piece goes and how it moves
use crate::io::Cam;
use crate::seg::{Kind, Piece, Seg};
use glam::{Mat4, Quat, Vec3};

/// what is known about a piece from the labelled frames
#[derive(Clone, Default)]
pub struct Seen {
    pub cuts: Vec<f32>,
    pub s: Vec<Sight>,
}
/// a piece in one frame: seconds, share of the picture, centre in the world and on the picture (0..1)
#[derive(Clone, Copy)]
pub struct Sight {
    pub t: f32,
    pub area: f32,
    pub center: Vec3,
    pub x: f32,
    pub y: f32,
}
impl Seen {
    pub fn at(&self, t: f32) -> Option<&Sight> {
        self.s
            .iter()
            .filter(|q| (q.t - t).abs() < 0.12 && !self.cuts.iter().any(|c| (*c < t) != (*c < q.t)))
            .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
    }
}

/// the plan of one piece; `start` in seconds from the beginning of the transition
#[derive(Clone, Debug)]
pub struct Move {
    pub start: f32,
    pub shown: bool,
    pub center: Vec3,
    pub axis: usize,
    pub sign: f32,
    pub rot: f32,
    pub rot_axis: Vec3,
    pub n: Vec3,
    pub area: f32,
    pub sx: f32,
    pub floor: bool,
    pub kind: Kind,
}

/// a fixed random number 0..1 for a piece
pub fn hash(i: usize, s: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(0x9E3779B1) ^ s.wrapping_mul(0x85EBCA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A2D39);
    h ^= h >> 15;
    (h & 0xffffff) as f32 / 16777216.0
}

/// when the weapon goes if it is the first one
const FIRST: f32 = 0.02;
/// share of walls and boxes that go along X or Y instead of Z, on the way down
const SIDEWAYS: f32 = 0.22;

/// when the last piece goes
pub fn late(total: f32, dur: f32) -> f32 {
    total - dur * 0.66 / 0.62 - 0.02
}

/// `quiet`: (from, to), `cross`: share of every piece inside the crosshair area at that time, `up`: from the ground to
/// the sky, with the weapon as the first one instead of the last
pub fn plan(
    seg: &Seg,
    seen: &[Seen],
    total: f32,
    dur: f32,
    quiet: &[(f32, f32)],
    cross: &[f32],
    cam0: &Cam,
    up: bool,
) -> Vec<Move> {
    let np = seg.pieces.len();
    let wpn = seg.weapon as usize;
    let amax: Vec<f32> =
        seen.iter().map(|s| s.s.iter().filter(|q| q.t >= -0.05 && q.t <= total).map(|q| q.area).fold(0.0, f32::max)).collect();
    let show: Vec<usize> = (0..np).filter(|i| *i != wpn && amax[*i] > 0.0015).collect();
    let mean = show.iter().map(|i| amax[*i].sqrt()).sum::<f32>() / show.len().max(1) as f32;
    // without a weapon at its end of the transition (scope) there is nothing to wait for
    let armed = seen[wpn].at(if up { FIRST } else { total - dur }).is_some_and(|q| q.area > 0.0015);
    let begin = if up && armed { FIRST + 0.11 } else { 0.035 };
    let end = if armed && !up { total - dur - 0.17 } else { total - dur - 0.03 };
    // a jump of the zoom: what is much bigger after it waits for it, what is gone after it may leave with it
    let cuts = &seen[0].cuts;
    let next = |t: f32| cuts.iter().copied().find(|c| *c > t);
    let first: Vec<f32> = seen.iter().map(|s| s.s.iter().filter(|q| q.area > 0.0015).map(|q| q.t).fold(1e9, f32::min)).collect();
    // the piece at the top (or at the bottom) that can be seen now goes next; what is about to leave the view hurries
    let sim = |step: f32| -> (f32, Vec<Option<f32>>) {
        let mut st: Vec<Option<f32>> = vec![None; np];
        let mut late = vec![false; np];
        let mut idle = false;
        let mut t = begin;
        let mut left = show.clone();
        while !left.is_empty() && t < total * 2.0 {
            let mut vis: Vec<(usize, f32, f32)> = left
                .iter()
                .filter_map(|i| {
                    let a = seen[*i].at(t + 0.12)?;
                    let c = next(t).filter(|c| *c - t > 0.17 && *c - t < 0.38);
                    let b = seen[*i]
                        .at(c.map_or(t + 0.36, |c| c - 0.02))
                        .or_else(|| (!cuts.is_empty()).then(|| seen[*i].at(t + 0.2)).flatten())?;
                    // what the zoom is about to bring close starts with the zoom, not before it
                    if let Some(c) = next(t) {
                        if c - t < 0.125
                            && c - t > 0.012
                            && seen[*i].s.iter().filter(|q| q.t <= t + 0.02 && q.t > t - 0.12).map(|q| q.area).fold(0.0, f32::max)
                                * 3.0
                                < a.area
                        {
                            return None;
                        }
                    }
                    if let Some(c) = next(t) {
                        if seen[*i].s.iter().filter(|q| q.t > c).map(|q| q.area).fold(0.0, f32::max) > a.area * 3.0 {
                            return None;
                        }
                    }
                    (a.area.min(b.area) > 0.001).then_some((
                        *i,
                        if seg.pieces[*i].kind == Kind::Sky { 1e5 } else { a.center.z },
                        a.y,
                    ))
                })
                .collect();
            vis.retain(|(i, ..)| !(cross[*i] > 0.0 && quiet.iter().any(|q| t + dur > q.0 && t < q.1)));
            vis.sort_by(|a, b| a.1.total_cmp(&b.1));
            let n = vis.len().max(2) as f32 - 1.0;
            let pick = vis
                .iter()
                .enumerate()
                .map(|(r, (i, z, y))| {
                    let last = seen[*i].s.iter().filter(|q| q.area > 0.0015).map(|q| q.t).fold(0.0, f32::max);
                    // what stands around the crosshair has to be through before the calm begins
                    let last = if cross[*i] > 0.0 {
                        quiet.iter().map(|q| q.0 - dur).filter(|d| *d >= t).fold(last, f32::min)
                    } else {
                        last
                    };
                    let (r, y) = if up { (n - r as f32, 1.0 - y) } else { (r as f32, *y) };
                    let mut k = 0.55 * r / n
                        + 0.45 * (1.0 - y)
                        + 0.10 * hash(*i, 7)
                        + 0.7
                            * (1.0 - (last - t) / if cross[*i] > 0.0 { 0.25 } else { 0.7 }).clamp(0.0, 1.0)
                            * (last < total - 0.1) as i32 as f32;
                    if *z >= 1e5 {
                        k += if up { -1.0 } else { 1.0 }
                    }
                    (k, *i)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, i)) = pick {
                st[i] = Some(t);
                late[i] = idle;
                idle = false;
                left.retain(|j| *j != i);
                t += step * (0.45 + 0.55 * amax[i].sqrt() / mean)
            } else if left.iter().any(|i| seen[*i].s.iter().any(|q| q.t > t + 0.12 && q.area > 0.001)) {
                t += 0.01;
                idle = true
            } else {
                break;
            }
        }
        // what comes into view late or waits for the calm to end does not set the pace of the others
        (
            st.iter()
                .zip(&first)
                .enumerate()
                .filter(|(i, (s, f))| {
                    (**f < end * 0.72 || !cuts.is_empty())
                        && !late[*i]
                        && !(cross[*i] > 0.0 && quiet.iter().any(|q| s.is_some_and(|s| s >= q.1) && **f + dur + 0.1 > q.0))
                })
                .filter_map(|(_, (s, _))| *s)
                .fold(0.0, f32::max),
            st,
        )
    };
    let (mut lo, mut hi) = (0.001f32, 0.2f32);
    for _ in 0..24 {
        let m = (lo + hi) * 0.5;
        if sim(m).0 > end { hi = m } else { lo = m }
    }
    let slack = if armed { 0.02 } else { 0.0 };
    // in a short window a slow wave would simply skip pieces: the slowest one that still takes (nearly) all of them
    if !armed {
        let tr: Vec<(f32, usize)> = (0..40)
            .map(|i| 0.004 * 1.1f32.powi(i))
            .map(|s| (s, sim(s).1.iter().filter(|q| q.is_some_and(|q| q <= end + slack)).count()))
            .collect();
        let m = tr.iter().map(|q| q.1).max().unwrap_or(0);
        lo = tr.iter().filter(|q| q.1 * 100 >= m * 95).map(|q| q.0).fold(0.004, f32::max)
    }
    let mut st = sim(lo).1;
    for s in &mut st {
        if s.is_some_and(|s| s > end + slack) {
            *s = None
        }
    }
    (0..np)
        .map(|i| {
            let p: &Piece = &seg.pieces[i];
            let shown = if i == wpn { armed } else { st[i].is_some() };
            let start = if i == wpn {
                if up { FIRST } else { late(total, dur) }
            } else {
                st[i].unwrap_or_else(|| {
                    // the zoom takes it out of the picture before its turn comes: it stays what it is
                    let last = seen[i].s.iter().filter(|q| q.area > 0.0015).map(|q| q.t).fold(0.0, f32::max);
                    if amax[i] > 0.0015 && cuts.iter().any(|c| *c > last && *c - last < 0.06) {
                        return last + 0.1;
                    }
                    // comes into view after the wave: already new
                    if first[i] > 0.2 && amax[i] > 0.0015 {
                        return -1.0;
                    }
                    // slivers and things nobody sees change together with the closest height
                    show.iter()
                        .filter(|j| st[**j].is_some())
                        .min_by(|a, b| (seg.pieces[**a].top - p.top).abs().total_cmp(&(seg.pieces[**b].top - p.top).abs()))
                        .and_then(|j| st[*j])
                        .unwrap_or(0.0)
                })
            };
            let q = seen[i].at(start + 0.1).or(seen[i].s.first()).copied().unwrap_or(Sight {
                t: 0.0,
                area: 0.0,
                center: cam0.pos + cam0.fwd * 500.0,
                x: 0.5,
                y: 0.5,
            });
            let floor = p.kind == Kind::Plane && p.n.z > 0.75;
            let (mut axis, mut sign) = (2, if up { 1.0 } else { -1.0 });
            if !up && (p.kind == Kind::Plane && !floor || p.kind == Kind::Object) && hash(i, 3) < SIDEWAYS {
                let a = if p.n.x.abs() < p.n.y.abs() { 0 } else { 1 };
                axis = a;
                let e = [Vec3::X, Vec3::Y][a];
                // out through the closer side of the picture
                sign = if (e.dot(cam0.right) > 0.0) == (q.x > 0.5) { 1.0 } else { -1.0 };
            }
            let u = if p.n.z.abs() < 0.75 && p.n != Vec3::ZERO { Vec3::Z.cross(p.n).normalize() } else { cam0.right };
            Move {
                start,
                shown,
                center: q.center,
                axis,
                sign,
                rot: (0.18 + 0.30 * hash(i, 5)) * if hash(i, 6) < 0.3 { -1.0 } else { 1.0 },
                rot_axis: if i == wpn { Vec3::Z } else { (u + Vec3::Z * (hash(i, 8) - 0.5) * 0.5).normalize() },
                n: p.n,
                area: q.area,
                sx: q.x,
                floor,
                kind: p.kind,
            }
        })
        .collect()
}

/// where a piece is and how it looks at one moment
pub struct State {
    pub model: Mat4,
    pub alpha: f32,
    pub moving: bool,
    pub outline: f32,
    pub flash: f32,
}
/// the empty place of a piece: how dark the glass is, how bright the lines
pub struct Hole {
    pub side: usize,
    pub fill: f32,
    pub line: f32,
}
/// the three arrows on a piece
pub struct Gizmo {
    pub at: Vec3,
    pub scale: f32,
    pub alpha: f32,
    pub active: f32,
    pub axis: usize,
    pub stretch: f32,
    pub line: f32,
}

pub fn ramp(x: f32, a: f32, b: f32) -> f32 {
    let k = ((x - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}
fn pulse(x: f32, a: f32, b: f32) -> f32 {
    if x <= a || x >= b { 0.0 } else { ((x - a) / (b - a) * std::f32::consts::PI).sin() }
}

pub const LAND: f32 = 0.475; // local time of the snap, for the sound
pub const TUG: f32 = 0.16;
impl State {
    /// the piece lies in its place
    pub const REST: State = State { model: Mat4::IDENTITY, alpha: 1.0, moving: false, outline: 0.0, flash: 0.0 };
    pub const GONE: State = State { alpha: 0.0, ..State::REST };
}

impl Move {
    /// the weapon lives in view space (x right, y up, z depth)
    pub fn dir(&self) -> Vec3 {
        if self.kind == Kind::Weapon { Vec3::Y } else { [Vec3::X, Vec3::Y, Vec3::Z][self.axis] }
    }
    /// how far the old piece is along its axis (share of the travel)
    fn drop(x: f32) -> f32 {
        let y = ((x - TUG) / 0.27).clamp(0.0, 1.0);
        -0.022 * pulse(x, 0.07, 0.175) + 0.045 * ramp(x, TUG, 0.20) + 0.955 * y.powf(2.3)
    }
    /// eye-relative centre `c`, screen height in world units at the piece `sh`
    pub fn old(&self, x: f32, c: Vec3, sh: f32, view: Vec3) -> State {
        if x <= 0.0 {
            return State::REST;
        }
        let y = ((x - TUG) / 0.27).clamp(0.0, 1.0);
        let alpha = 1.0 - ramp(y, 0.72, 1.0);
        let lift = ramp(x, 0.06, 0.17) * 0.035 * sh;
        let up = if self.n != Vec3::ZERO && self.kind == Kind::Plane { self.n * 0.7 - view * 0.5 } else { -view };
        let off = self.dir() * self.sign * Self::drop(x) * 1.35 * sh + up * lift;
        let r = Quat::from_axis_angle(self.rot_axis, self.rot * y.powf(1.6) * 1.4 + self.rot * 0.10 * ramp(x, 0.06, 0.17));
        State {
            model: Mat4::from_translation(c + off) * Mat4::from_quat(r) * Mat4::from_translation(-c),
            alpha,
            moving: x > 0.05,
            outline: ramp(x, 0.0, 0.05) * alpha,
            flash: 0.06 * ramp(x, 0.0, 0.05),
        }
    }
    pub fn new_side(&self, x: f32, c: Vec3, sh: f32, view: Vec3) -> State {
        let (a, b) = (0.31, 0.56);
        if x >= 0.62 {
            return State::REST;
        }
        let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
        // fast in, over the place by a little, settle
        let k = if u < 0.62 {
            let v = u / 0.62;
            1.0 - (1.0 - (1.0 - v).powi(3)) * 1.022
        } else {
            let v = (u - 0.62) / 0.38;
            -0.022 * (1.0 - ramp(v, 0.0, 1.0))
        };
        let travel = if self.floor {
            0.30
        } else if self.axis == 2 {
            0.62
        } else {
            0.8
        } * sh;
        // walls follow the old ones, from above or out of the ground; floors and the weapon always rise from below
        let from = if self.floor || self.kind == Kind::Weapon {
            -[Vec3::Z, Vec3::Y][(self.kind == Kind::Weapon) as usize]
        } else {
            self.dir() * -self.sign
        };
        let up = if self.n != Vec3::ZERO && self.kind == Kind::Plane { self.n * 0.7 - view * 0.5 } else { -view };
        let off = from * k * travel + up * 0.05 * sh * k.max(0.0) * if self.floor { 0.0 } else { 1.0 };
        let r = Quat::from_axis_angle(self.rot_axis, -self.rot * 0.9 * k.max(0.0));
        State {
            model: Mat4::from_translation(c + off) * Mat4::from_quat(r) * Mat4::from_translation(-c),
            alpha: ramp(x, a, a + 0.05),
            moving: u < 1.0,
            outline: ramp(x, a, a + 0.02) * (1.0 - ramp(x, 0.50, 0.62)),
            flash: 0.18 * ramp(x, 0.43, LAND) * (1.0 - ramp(x, LAND, 0.62)),
        }
    }
    pub fn hole(&self, x: f32) -> Option<Hole> {
        if x <= 0.08 || x >= 0.66 {
            return None;
        }
        Some(Hole {
            side: (x > 0.45) as usize,
            fill: if x > 0.45 { 0.0 } else { ramp(x, 0.10, 0.17) * (1.0 - 0.6 * ramp(x, 0.38, 0.45)) },
            line: ramp(x, 0.08, 0.16) * (1.0 - ramp(x, 0.48, 0.66)),
        })
    }
    pub fn gizmo(&self, x: f32, c: Vec3, sh: f32) -> Option<Gizmo> {
        if !self.shown || x < -0.03 || x > 0.34 {
            return None;
        }
        let p = ((x + 0.03) / 0.10).clamp(0.0, 1.0);
        let q = p - 1.0;
        let pop = 1.0 + 2.4 * q * q * q + 1.4 * q * q; // back ease
        let off = Self::drop(x) * 1.35 * sh;
        Some(Gizmo {
            at: c + self.dir() * self.sign * off,
            scale: pop.max(0.0),
            alpha: ramp(x, -0.03, 0.03) * (1.0 - ramp(x, 0.24, 0.31)),
            active: ramp(x, 0.05, 0.08),
            axis: self.axis,
            stretch: 1.0 + 0.30 * pulse(x, 0.07, 0.175) - 0.35 * pulse(x, TUG, 0.29),
            line: ramp(x, 0.05, 0.09) * (1.0 - ramp(x, 0.25, 0.33)),
        })
    }
}
