// What the graphics card has to draw for one frame of the transition.
use crate::blur::Exposure;
use crate::drift;
use crate::gizmo;
use crate::gpu::{GCam, GPiece, Globals, Group, Layer, MAX_PASSES, Shot};
use crate::io::{Body, Cam, Replay, Side};
use crate::prep::Prep;
use crate::sched::{Hole, Move, State, hash};
use crate::seg::{Kind, Seg};
use glam::{Mat4, Vec2, Vec3, Vec4};
use std::ops::Range;
use std::sync::Arc;

/// passes of a frame without motion blur, and of the lines over a blurred one
const PASSES: usize = 16;
/// fewest and most passes of a blurred frame
const BLURRED: (usize, usize) = (24, 128);
/// pixels (of a 720p picture) something may move between two passes
const STEP: f32 = 3.5;
/// smallest piece with arrows, as a share of the picture
const ARROWS: f32 = 0.012;
/// height of the eye over the grid of the empty world
const EYE: f32 = 70.0;

pub struct Scene<'a> {
    pub sides: [&'a Side; 2],
    pub seg: &'a Seg,
    pub rep: &'a Replay,
    pub moves: &'a [Move],
    /// frames in which the area around the crosshair stays calm
    pub quiet: &'a [(f32, f32)],
    pub start: usize,
    /// seconds of the whole transition
    pub total: f32,
    /// duration of a piece compared with the normal one
    pub scale: f32,
    pub squash: f32,
    pub blur: Exposure,
    /// first and last frame for which both games gave clean pictures with depth
    pub range: (usize, usize),
    /// the game stands still: the camera goes a little around the scene and comes back
    pub frozen: bool,
}

/// One pass: the recorded frame it takes, the moment of the camera in frames, the camera, the moment of the pieces in
/// seconds from the beginning of the transition
struct Pass {
    src: usize,
    at: f32,
    cam: Cam,
    t: f32,
}

/// shift of the weapon to the recorded frame before and to the next one
type Drift = [Vec2; 2];
const NO_DRIFT: [Drift; 2] = [[Vec2::ZERO; 2]; 2];

/// what is seen of a side in a group of passes, piece by piece
struct Seen {
    there: Vec<bool>,
    moving: Vec<bool>,
    hole: Vec<bool>,
}

impl Scene<'_> {
    fn fps(&self) -> f32 {
        self.sides[0].clock.fps
    }

    fn time(&self, k: usize) -> f32 {
        (k as f32 - self.start as f32) / self.fps()
    }

    /// the camera goes over from the first side to the second one, they are never exactly the same
    fn mix(&self, a: &Cam, b: &Cam, t: f32) -> Cam {
        let q = ((t / self.total - 0.1) / 0.8).clamp(0.0, 1.0);
        let s = self.sides[0];
        let aspect = s.w as f32 / s.h as f32;
        let cam = Cam::lerp(a, b, q * q * (3.0 - 2.0 * q), aspect);
        if self.frozen { cam.around(t / self.total, aspect) } else { cam }
    }

    /// how many frames before and after `k` belong to the same exposure: it does not go over a jump of the zoom
    fn around(&self, k: usize) -> (usize, usize) {
        let next = |a: usize, b: usize| self.sides.iter().all(|s| s.has_cam(a) && s.has_cam(b) && !s.cam(a).cut(s.cam(b)));
        let most = (self.blur.frames * 0.5).ceil() as usize;
        let back = (0..most).take_while(|i| k > self.range.0 + i && next(k - i - 1, k - i)).count();
        let ahead = (0..most).take_while(|i| k + i < self.range.1 && next(k + i, k + i + 1)).count();
        (back, ahead)
    }

    /// the recorded frames that frame `k` is made of
    pub fn sources(&self, k: usize) -> Range<usize> {
        let r = (self.blur.frames * 0.5).round() as usize;
        let (back, ahead) = self.around(k);
        k - back.min(r)..k + ahead.min(r) + 1
    }

    /// pieces of a side that can be on the screen in a frame that uses the recorded frame `f`
    pub fn needed(&self, side: usize, f: usize) -> Vec<bool> {
        let r = if self.blur.on() { self.blur.frames / self.fps() } else { 0.0 };
        let need = |m: &Move| {
            let x = |t: f32| (t - m.start) / self.scale;
            if side == 0 { x(self.time(f) - r) < 0.46 } else { x(self.time(f) + r) > 0.28 }
        };
        self.moves.iter().map(need).collect()
    }

    /// Eye-relative centre of a piece, height of the screen in units there, view direction. The weapon lives in the
    /// space of its own view.
    fn place(&self, p: usize, cam: &Cam, weapon: Vec3) -> (Vec3, f32, Vec3) {
        let m = &self.moves[p];
        if m.kind == Kind::Weapon {
            return (weapon, 2.0 * cam.ty * weapon.z, Vec3::Z);
        }
        let c = m.center - cam.pos;
        (c, 2.0 * cam.ty * c.dot(cam.fwd).max(c.length() * 0.4).max(20.0), c.normalize_or_zero())
    }

    fn state(&self, p: usize, side: usize, x: f32, at: (Vec3, f32, Vec3)) -> State {
        let m = &self.moves[p];
        if !m.shown {
            return if (x < 0.3) == (side == 0) { State::REST } else { State::GONE };
        }
        if side == 0 { m.old(x, at.0, at.1, at.2) } else { m.new_side(x, at.0, at.1, at.2) }
    }

    /// the longest way anything goes during the exposure, in pixels of a 720p picture
    fn way(&self, t: f32, cam: &Cam, view: &dyn Fn(f32) -> Cam, weapon: Vec3) -> f32 {
        let aspect = self.sides[0].w as f32 / self.sides[0].h as f32;
        let dist = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0) * aspect).hypot(a.1 - b.1) * 720.0;
        let (a, b) = (view(-0.5 * self.blur.frames), view(0.5 * self.blur.frames));
        let spots = [(0.5, 0.5), (0.1, 0.1), (0.9, 0.1), (0.1, 0.9), (0.9, 0.9)];
        let world = spots.into_iter().map(|(x, y)| {
            let p = cam.pos + cam.ray(x, y) * 250.0;
            dist(a.project(p), (x, y)) + dist(b.project(p), (x, y))
        });
        let e = 0.5 * self.blur.pieces() / self.fps();
        let own = (0..self.moves.len()).filter(|p| self.moves[*p].shown).flat_map(|p| {
            let at = self.place(p, cam, weapon);
            [0, 1].map(|s| {
                let v = [-e, 0.0, e].map(|o| self.state(p, s, (t + o - self.moves[p].start) / self.scale, at));
                if v.iter().all(|v| v.alpha == 0.0) {
                    return 0.0;
                }
                let v = v.map(|v| v.model.transform_point3(at.0));
                (v[0].distance(v[1]) + v[1].distance(v[2])) / at.1 * 720.0
            })
        });
        world.chain(own).fold(0.0, f32::max)
    }

    /// how far the weapon goes from the recorded frame `src` to the one before it and to the next one, for both sides,
    /// in the units of its view
    fn drift(&self, src: usize, get: &dyn Fn(usize) -> Arc<[Prep; 2]>, all: &Range<usize>) -> [Drift; 2] {
        let here = get(src);
        [0, 1].map(|s| {
            let c = &here[s].f.cam;
            let to = |i: usize| {
                all.contains(&i).then(|| {
                    let d = drift::between(&here[s].weapon, &get(i)[s].weapon);
                    Vec2::new(d[0] * 2.0 * c.tx, -d[1] * 2.0 * c.ty)
                })
            };
            let (back, ahead) = (src.checked_sub(1).and_then(to), to(src + 1));
            // at the end of the known frames it just goes on
            [back.or(ahead.map(|d| -d)).unwrap_or_default(), ahead.or(back.map(|d| -d)).unwrap_or_default()]
        })
    }

    pub fn shot(&self, k: usize, get: &dyn Fn(usize) -> Arc<[Prep; 2]>) -> Shot {
        let here = get(k);
        let t = self.time(k);
        let cam = self.mix(&here[0].f.cam, &here[1].f.cam, t);
        let gizmo = self.arrows(k, t, &cam, here[0].weapon_c);
        let still = |v: Vec<f32>| v.into_iter().map(|o| Pass { src: k, at: k as f32, cam, t: t + o }).collect::<Vec<_>>();
        let mut shot = Shot { groups: vec![], pieces: vec![], per_pass: self.moves.len() * 2, gizmo };
        if !self.blur.on() {
            self.group(&mut shot, Layer::All, &cam, &still(self.blur.moments(PASSES)), &here, &NO_DRIFT);
            return shot;
        }
        let (back, ahead) = self.around(k);
        let clip = |off: f32| off.clamp(-(back as f32), ahead as f32);
        let view = |off: f32| {
            let [a, b] = self.sides.map(|s| s.cam_at(k as f32 + clip(off)));
            self.mix(&a, &b, t + clip(off) / self.fps())
        };
        let n = self.blur.count(self.way(t, &cam, &view, here[0].weapon_c) / STEP, BLURRED.0, BLURRED.1);
        let moments = self.blur.shares(n).into_iter().zip(self.blur.moments(n));
        let passes: Vec<Pass> = moments
            .map(|(u, o)| {
                let off = clip(u * self.blur.frames);
                Pass { src: (k as f32 + off).round() as usize, at: k as f32 + off, cam: view(off), t: t + o }
            })
            .collect();
        for same in passes.chunk_by(|a, b| a.src == b.src) {
            let src = same[0].src;
            self.group(&mut shot, Layer::Picture, &cam, same, &get(src), &self.drift(src, get, &self.sources(k)));
        }
        // the lines stay readable: they have the short exposure of a frame without motion blur
        let lines = still(self.blur.off().moments(PASSES));
        self.group(&mut shot, Layer::Lines, &cam, &lines, &here, &NO_DRIFT);
        debug_assert!(shot.groups.iter().map(|g| g.cams.len()).sum::<usize>() <= MAX_PASSES);
        shot
    }

    /// adds passes with the same recorded frame
    fn group(&self, shot: &mut Shot, layer: Layer, cam: &Cam, passes: &[Pass], src: &[Prep; 2], drift: &[Drift; 2]) {
        let np = self.moves.len();
        let none = || Seen { there: vec![false; np], moving: vec![false; np], hole: vec![false; np] };
        let mut seen = [none(), none()];
        let first = shot.pieces.len() / shot.per_pass;
        for (i, pass) in passes.iter().enumerate() {
            let i = if layer == Layer::Lines { i } else { first + i };
            // players go on moving between two recorded frames
            let (from, to) =
                if pass.at == pass.src as f32 { (vec![], vec![]) } else { (self.rep.at(pass.src as f32), self.rep.at(pass.at)) };
            for (s, seen) in seen.iter_mut().enumerate() {
                for p in 0..np {
                    let m = &self.moves[p];
                    let x = (pass.t - m.start) / self.scale;
                    let at = self.place(p, cam, src[s].weapon_c);
                    let (_, sh, view) = at;
                    let mut st = self.state(p, s, x, at);
                    // see-through by leaving the piece out of a part of the passes: no noise, and the outline stays clean
                    let cut = (((i as f32 + 1.0) * 0.618034 + hash(p, 11)).fract() * 0.998) + 0.001;
                    st.alpha = (st.alpha > cut) as u32 as f32;
                    let hole = if m.shown { m.hole(x).filter(|q| q.side == s) } else { None };
                    seen.there[p] |= st.alpha > 0.0;
                    seen.moving[p] |= st.moving && st.alpha > 0.0;
                    seen.hole[p] |= hole.is_some();
                    let ext = if m.kind == Kind::Plane { -m.n * 0.04 * sh } else { view * 0.04 * sh };
                    // a piece that slides over its neighbour in the same plane is the one that is seen
                    let over = st.moving && m.kind != Kind::Weapon;
                    let front = if over { 0.002 + 0.002 * p as f32 / np as f32 } else { 0.0 };
                    if m.kind == Kind::Player {
                        let who = self.seg.pieces[p].who;
                        let spot = |v: &[Body]| v.iter().find(|b| b.who == who).map(|b| b.feet);
                        if let Some(d) = spot(&from).zip(spot(&to)).map(|(a, b)| b - a).filter(|d| d.length() > 0.01) {
                            st.model = Mat4::from_translation(d) * st.model;
                            st.moving = true
                        }
                    }
                    let weapon = m.kind == Kind::Weapon;
                    let off = pass.at - pass.src as f32;
                    let d = drift[s][(off > 0.0) as usize] * off.abs();
                    if weapon && d != Vec2::ZERO {
                        // everything goes equally far on the picture, however near it is
                        st.model *= Mat4::from_cols(Vec4::X, Vec4::Y, d.extend(1.0).extend(0.0), Vec4::W);
                        st.moving = true
                    }
                    let hole = hole.unwrap_or(Hole { side: s, fill: 0.0, line: 0.0 });
                    let glass = if weapon { (hole.fill > cut) as u32 as f32 } else { hole.fill };
                    shot.pieces.push(GPiece {
                        model: st.model.to_cols_array_2d(),
                        fit: src[s].fit[p],
                        ext: ext.extend(front).to_array(),
                        a: [st.alpha, st.moving as u32 as f32, weapon as u32 as f32, st.outline * 0.95],
                        b: [st.flash, glass, hole.line, 2f32.powf((22.0 * sh / 720.0).log2().ceil())],
                    });
                }
            }
        }
        let f = &src[0].f;
        let mut g = Group {
            src: passes[0].src,
            layer,
            globals: Globals {
                eye: cam.pos.extend(0.0).to_array(),
                side: [0, 1].map(|s| GCam::new(&src[s].f.cam, cam.pos)),
                size: [f.w as f32, f.h as f32, (f.w * f.h) as f32, np as f32],
                opt: [EYE, f.h as f32 / 720.0, 0.0, 0.0],
            },
            cams: passes.iter().map(|q| GCam::new(&q.cam, cam.pos)).collect(),
            quads: vec![],
            holes: vec![],
            solid: vec![],
            fills: vec![],
            sides: vec![],
            under: passes.iter().any(|q| src.iter().any(|p| p.f.cam.differs(&q.cam))),
        };
        let (mut quads, mut fills) = (0, 0);
        for (s, (p, seen)) in src.iter().zip(&seen).enumerate() {
            for (i, r) in p.parts.iter().enumerate().filter(|q| !q.1.is_empty()) {
                if seen.there[i] {
                    add(&mut g.quads, r, quads)
                }
                if seen.hole[i] {
                    add(if self.moves[i].kind == Kind::Weapon { &mut g.solid } else { &mut g.holes }, r, quads)
                }
            }
            for (_, r) in p.fill_parts().iter().filter(|q| seen.there[q.0]) {
                add(&mut g.fills, r, fills)
            }
            g.sides.extend(p.sides(s as u32, &seen.moving));
            quads += p.quads.len();
            fills += p.fills.len();
        }
        shot.groups.push(g)
    }

    /// arrows and guide lines of the pieces that are being pulled
    fn arrows(&self, k: usize, t: f32, cam: &Cam, weapon: Vec3) -> (Vec<gizmo::V>, Vec<gizmo::V>) {
        let mut list = vec![];
        for (p, m) in self.moves.iter().enumerate() {
            if m.area < ARROWS && m.kind != Kind::Player && m.kind != Kind::Weapon {
                continue;
            }
            let (c, sh, _) = self.place(p, cam, weapon);
            let Some(mut q) = m.gizmo((t - m.start) / self.scale, c, sh) else { continue };
            if m.kind == Kind::Weapon {
                q.at = cam.right * q.at.x + cam.up * q.at.y + cam.fwd * q.at.z
            }
            // no guide lines across the crosshair at the moment of a kill
            let k = k as f32;
            let calm = self.quiet.iter().map(|q| ((q.0 - k).max(k - q.1) / 5.0).clamp(0.0, 1.0)).fold(1.0, f32::min);
            q.line *= calm * if m.area > 0.02 { 0.8 } else { 0.0 };
            list.push((q, (m.area / 0.02).powf(0.22).clamp(0.62, 1.12)))
        }
        gizmo::build(&list, cam, self.squash)
    }
}

/// adds a range, joined with the last one if it goes on there
fn add(to: &mut Vec<Range<u32>>, r: &Range<usize>, base: usize) {
    let (a, b) = ((r.start + base) as u32, (r.end + base) as u32);
    match to.last_mut() {
        Some(l) if l.end == a => l.end = b,
        _ => to.push(a..b),
    }
}
