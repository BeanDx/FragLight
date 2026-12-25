// The X/Y/Z move arrows: cylinders and cones made here, always the same size on the screen
use crate::io::Cam;
use crate::sched::Gizmo;
use glam::{Vec3, Vec4};

/// vertex: clip position, colour
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct V {
    pub p: [f32; 4],
    pub c: [f32; 4],
}
const COL: [Vec3; 3] = [Vec3::new(1.0, 0.20, 0.32), Vec3::new(0.50, 0.85, 0.05), Vec3::new(0.14, 0.52, 1.0)];
const HOT: Vec3 = Vec3::new(1.0, 0.93, 0.45);

struct Out<'a> {
    v: &'a mut Vec<V>,
    cam: &'a Cam,
    sq: (f32, f32),
} // sq: narrower around this x (the picture gets stretched later)
impl Out<'_> {
    fn clip(&self, p: Vec3) -> Vec4 {
        let z = p.dot(self.cam.fwd);
        Vec4::new(
            {
                let x = p.dot(self.cam.right) / self.cam.tx;
                self.sq.0 * z + (x - self.sq.0 * z) * self.sq.1
            },
            p.dot(self.cam.up) / self.cam.ty,
            1.0,
            z,
        )
    }
    fn tri(&mut self, p: [Vec3; 3], c: Vec4) {
        for q in p {
            let k = self.clip(q);
            self.v.push(V { p: k.to_array(), c: c.to_array() })
        }
    }
    /// cone or cylinder between two points
    fn tube(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32, col: Vec3, al: f32, lit: bool) {
        let d = (b - a).normalize_or_zero();
        if d == Vec3::ZERO {
            return;
        }
        let u = d.any_orthonormal_vector();
        let w = d.cross(u);
        const N: usize = 18;
        let l = (self.cam.up * 0.6 - self.cam.fwd * 0.7 - self.cam.right * 0.4).normalize();
        for i in 0..N {
            let f = |i: usize| {
                let t = i as f32 / N as f32 * std::f32::consts::TAU;
                u * t.cos() + w * t.sin()
            };
            let (e0, e1) = (f(i), f(i + 1));
            let k = if lit { 0.78 + 0.30 * ((e0 + e1) * 0.5).dot(l).max(-0.4) } else { 1.0 };
            let c = (col * k).min(Vec3::ONE).extend(al);
            self.tri([a + e0 * ra, a + e1 * ra, b + e1 * rb], c);
            self.tri([a + e0 * ra, b + e1 * rb, b + e0 * rb], c);
            let k = if lit { 0.62 } else { 1.0 };
            self.tri([a, a + e1 * ra, a + e0 * ra], (col * k).extend(al));
            self.tri([b, b + e0 * rb, b + e1 * rb], (col * k).extend(al));
        }
    }
    fn ball(&mut self, c: Vec3, r: f32, col: Vec3, al: f32) {
        const N: usize = 20;
        for i in 0..N {
            let f = |i: usize| {
                let t = i as f32 / N as f32 * std::f32::consts::TAU;
                c + (self.cam.right * t.cos() + self.cam.up * t.sin()) * r
            };
            self.tri([c, f(i), f(i + 1)], col.extend(al))
        }
    }
}

/// length of an arrow in pixels at 720p
const LEN: f32 = 74.0;

/// arrows with their sizes ->
/// (halo and guide lines, arrows); positions are relative to the eye
pub fn build(gs: &[(Gizmo, f32)], cam: &Cam, squash: f32) -> (Vec<V>, Vec<V>) {
    let (mut under, mut over) = (vec![], vec![]);
    for (g, size) in gs {
        let z = g.at.dot(cam.fwd);
        if z < 1.0 {
            continue;
        }
        let unit = 2.0 * cam.ty * z / 720.0; // world units per pixel here
        let s = unit * LEN * size * g.scale;
        if s <= 0.0 {
            continue;
        }
        let e = [Vec3::X, Vec3::Y, Vec3::Z];
        let sq = (g.at.dot(cam.right) / (cam.tx * z), squash);
        // guide line of the axis being dragged, through the whole picture
        if g.line > 0.0 {
            let d = e[g.axis];
            let mut o = Out { v: &mut under, cam, sq };
            // both ends stay in front of the eye
            let slope = d.dot(cam.fwd);
            let mut lim = [-(z * 3.0), z * 3.0];
            if slope.abs() > 1e-4 {
                let t = (z * 0.15 - z) / slope;
                if slope > 0.0 { lim[0] = lim[0].max(t) } else { lim[1] = lim[1].min(t) }
            }
            let r = |t: f32| 0.85 * 2.0 * cam.ty * (z + slope * t) / 720.0;
            o.tube(g.at + d * lim[0], g.at, r(lim[0]), r(0.0), COL[g.axis], 0.75 * g.line, false);
            o.tube(g.at, g.at + d * lim[1], r(0.0), r(lim[1]), COL[g.axis], 0.75 * g.line, false);
        }
        let mut arrows: Vec<(usize, f32)> = (0..3).map(|a| (a, g.at.dot(cam.fwd) + e[a].dot(cam.fwd) * s)).collect();
        arrows.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (a, _) in arrows {
            // an axis that looks straight at the eye fades, as in the editors
            let look = e[a].dot(g.at.normalize()).abs();
            let mut al = g.alpha * (1.0 - ((look - 0.93) / 0.05).clamp(0.0, 1.0));
            let hot = a == g.axis;
            if !hot {
                al *= 1.0 - 0.45 * g.active
            }
            if al <= 0.01 {
                continue;
            }
            let col = if hot { COL[a].lerp(HOT, g.active * 0.96) } else { COL[a] };
            let len = s * if hot { g.stretch } else { 1.0 };
            let (t0, t1, t2) = (g.at + e[a] * s * 0.10, g.at + e[a] * (len - s * 0.27), g.at + e[a] * len);
            let r = unit * if hot { 1.7 + 0.8 * g.active } else { 1.6 } * (0.6 + 0.4 * size);
            let rc = s * 0.092 * if hot { 1.0 + 0.18 * g.active } else { 1.0 };
            let hz = unit * 1.5;
            {
                let mut o = Out { v: &mut under, cam, sq };
                o.tube(t0, t1, r + hz, r + hz, Vec3::ZERO, 0.38 * al, false);
                o.tube(t1 - e[a] * hz, t2 + e[a] * hz * 2.5, rc + hz * 1.4, hz * 0.5, Vec3::ZERO, 0.38 * al, false);
            }
            let mut o = Out { v: &mut over, cam, sq };
            o.tube(t0, t1, r, r, col, al, true);
            o.tube(t1, t2, rc, 0.0, col, al, true);
        }
        Out { v: &mut under, cam, sq }.ball(g.at, unit * 6.2 * g.scale, Vec3::ZERO, 0.4 * g.alpha);
        Out { v: &mut over, cam, sq }.ball(g.at - g.at.normalize() * s * 0.3, unit * 4.4 * g.scale, Vec3::ONE, g.alpha);
    }
    (under, over)
}
