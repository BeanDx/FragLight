// Cutting the visible world into pieces. A piece is defined in world space: a real surface
// (wall, floor, roof) cut by straight lines in its plane, or a small object (crate), or a
// player, the sky by azimuth, the weapon in the hands. The same rule labels both sides.
use crate::io::{Body, Frame, Replay, SKY_Z, px};
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

pub const NONE: u16 = 0xffff;
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Sky,
    Weapon,
    Player,
    Plane,
    Object,
}
#[derive(Clone, Debug)]
pub struct Piece {
    pub kind: Kind,
    pub n: Vec3,
    pub top: f32,
    pub area: f32,
    pub leaf: Option<(usize, usize)>,
    pub who: usize,
}

/// largest and smallest piece as a share of the picture
const MAX_AREA: f32 = 0.075;
const MIN_AREA: f32 = 0.012;
/// longest side of a small object in world units
const OBJECT: f32 = 260.0;

struct Leaf {
    piece: u16,
    occ: Vec<bool>,
    ox: i32,
    oy: i32,
    ow: i32,
    oh: i32,
}
enum Node {
    Split(Vec2, f32, usize, usize),
    Leaf(usize),
}
struct Patch {
    n: Vec3,
    d: f32,
    u: Vec3,
    v: Vec3,
    cells: HashSet<(i32, i32)>,
    nodes: Vec<Node>,
    leaves: Vec<Leaf>,
    rep: usize,
}
const CELL: f32 = 48.0;
const FINE: f32 = 12.0;
const VOX: f32 = 20.0;

impl Patch {
    #[inline]
    fn uv(&self, p: Vec3) -> Vec2 {
        Vec2::new(p.dot(self.u), p.dot(self.v))
    }
    fn leaf(&self, q: Vec2) -> usize {
        let mut i = 0;
        loop {
            match &self.nodes[i] {
                Node::Leaf(l) => return *l,
                Node::Split(dir, at, a, b) => i = if q.dot(*dir) < *at { *a } else { *b },
            }
        }
    }
    fn near(&self, q: Vec2) -> bool {
        let (i, j) = ((q.x / CELL).floor() as i32, (q.y / CELL).floor() as i32);
        self.cells.contains(&(i, j)) || (-1..=1).any(|a| (-1..=1).any(|b| self.cells.contains(&(i + a, j + b))))
    }
}

pub struct Seg {
    pub pieces: Vec<Piece>,
    patches: Vec<Patch>,
    vox: HashMap<(i32, i32, i32), u16>,
    sky0: f32,
    sky: Vec<u16>,
    pub weapon: u16,
    players: HashMap<usize, u16>,
}

/// world normals (towards the camera) out of the depth; 1/z is linear on a plane
pub fn normals(f: &Frame) -> Vec<Vec3> {
    let (w, h) = (f.w as i32, f.h as i32);
    let (kx, ky) = (f.w as f32 / (2.0 * f.cam.tx), -(f.h as f32) / (2.0 * f.cam.ty));
    let iz = |x: i32, y: i32| 1.0 / f.z[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
    let st = px(f.h, 1) as i32;
    (0..f.w * f.h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let c = iz(x, y);
            let pick = |dx: i32, dy: i32| {
                let mut best = (f32::MAX, 0.0);
                for s in [-3 * st, -st, 0] {
                    // windows of 3 px: left, middle, right; the straightest wins
                    let (a, b, m) = (
                        iz(x + dx * s, y + dy * s),
                        iz(x + dx * (s + 3 * st), y + dy * (s + 3 * st)),
                        iz(x + dx * (s + st), y + dy * (s + st)),
                    );
                    let e = ((a * 2.0 + b) / 3.0 - m).abs() + (b - a).abs() * 0.05;
                    if e < best.0 {
                        best = (e, (b - a) / (3 * st) as f32)
                    }
                }
                best.1
            };
            let (a, b) = (pick(1, 0) * kx, pick(0, 1) * ky);
            let u = ((x as f32 + 0.5) / w as f32 * 2.0 - 1.0) * f.cam.tx;
            let v = (1.0 - (y as f32 + 0.5) / h as f32 * 2.0) * f.cam.ty;
            -(f.cam.fwd * (c - a * u - b * v) + f.cam.right * a + f.cam.up * b).normalize_or_zero()
        })
        .collect()
}

/// weapon and hands: everything under the limit when the limit is safe (< 16), otherwise only what is connected with the bottom edge
pub fn weapon_mask(f: &Frame) -> Vec<bool> {
    let (w, h) = (f.w, f.h);
    let mut m = weapon_raw(f);
    // small gaps closed by the gun, the arms and the border of the picture go with the weapon
    let mut seen = m.clone();
    let mut st = vec![];
    let mut list = vec![];
    for s in 0..w * h {
        if seen[s] {
            continue;
        }
        seen[s] = true;
        st.push(s);
        list.clear();
        while let Some(i) = st.pop() {
            list.push(i);
            let (x, y) = (i % w, i / w);
            for (c, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                if c && !seen[j] {
                    seen[j] = true;
                    st.push(j)
                }
            }
        }
        if list.len() < w * h / 50 {
            for i in &list {
                m[*i] = true
            }
        }
    }
    m
}
fn weapon_raw(f: &Frame) -> Vec<bool> {
    let (w, h, lim) = (f.w, f.h, f.weapon_z);
    if lim <= 16.0 {
        return f.z.iter().map(|z| *z < lim).collect();
    }
    let mut m = vec![false; w * h];
    let mut st: Vec<usize> = (0..w).map(|x| (h - 1) * w + x).filter(|i| f.z[*i] < lim).collect();
    for i in &st {
        m[*i] = true
    }
    while let Some(i) = st.pop() {
        let (x, y) = (i % w, i / w);
        for (c, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
            if c && !m[j] && f.z[j] < lim {
                m[j] = true;
                st.push(j)
            }
        }
    }
    m
}

/// one point of the map seen in a key frame
#[derive(Clone, Copy)]
struct Pt {
    p: Vec3,
    n: Vec3,
    z: f32,
    kf: u16,
    e: f32,
}
/// the same cuts for the same clip
struct Rng(u64);
impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }
    fn f(&mut self) -> f32 {
        self.next(1 << 20) as f32 / (1 << 20) as f32
    }
}

/// the player this point belongs to; `plane` = distance to the closest known surface
fn player_at(v: &[Body], p: Vec3, plane: f32) -> Option<usize> {
    v.iter()
        .find(|b| {
            let q = p - b.feet;
            let r2 = q.x * q.x + q.y * q.y;
            if b.alive {
                r2 < 30.0 * 30.0 && q.z > -3.0 && q.z < 77.0 && plane > 1.5
            } else {
                r2 < 70.0 * 70.0 && q.z > -40.0 && q.z < 74.0 && plane > 4.0
            }
        })
        .map(|b| b.who)
}
/// voxel of a point
fn vk(p: Vec3) -> (i32, i32, i32) {
    ((p.x / VOX).floor() as i32, (p.y / VOX).floor() as i32, (p.z / VOX).floor() as i32)
}

impl Seg {
    /// `open` = radius of the scope in every key frame (picture heights): only what is in it counts, sizes are shares of it
    pub fn build(kfs: &[(usize, Frame)], open: &[Option<f32>], rep: &Replay) -> Seg {
        let h0 = kfs[0].1.h;
        let (st4, e4, e3) = (px(h0, 4), px(h0, 4), px(h0, 3));
        let one = (st4 * st4) as f32 / (kfs[0].1.w * kfs[0].1.h) as f32;
        let px: Vec<f32> = open.iter().map(|o| one / o.map_or(1.0, |r| share(r, &kfs[0].1))).collect();
        let px = &px[..];
        let sky0 = kfs[0].1.cam.ang[1];
        let mut pieces: Vec<Piece> = vec![];
        let mut parea: HashMap<usize, f32> = HashMap::new();
        let per: Vec<(Vec<Pt>, HashMap<usize, f32>)> = kfs
            .par_iter()
            .enumerate()
            .map(|(ki, (k, f))| {
                let ns = normals(f);
                let wm = weapon_mask(f);
                let pl = rep.at(*k as f32);
                let (mut pts, mut pa) = (vec![], HashMap::new());
                let lum =
                    |i: usize| f.color[i * 4] as f32 * 0.3 + f.color[i * 4 + 1] as f32 * 0.6 + f.color[i * 4 + 2] as f32 * 0.1;
                for y in (st4 / 2 + e4..f.h - e4).step_by(st4) {
                    for x in (st4 / 2 + e4..f.w - e4).step_by(st4) {
                        let i = y * f.w + x;
                        if open[ki].is_some_and(|r| outside(r, x, y, f)) {
                            continue;
                        }
                        if f.z[i] >= SKY_Z || wm[i] || ns[i] == Vec3::ZERO {
                            continue;
                        }
                        let p = f.pos(i);
                        if let Some(a) = player_at(&pl, p, 9.0).filter(|a| pl.iter().any(|q| q.who == *a && q.alive)) {
                            *pa.entry(a).or_insert(0.0) += px[ki];
                            continue;
                        }
                        // how much of an edge runs here: relief first, then the picture
                        let e = (1.0 - ns[i - e4].dot(ns[i + e4])).max(1.0 - ns[i - e4 * f.w].dot(ns[i + e4 * f.w])).min(1.0)
                            + (((lum(i - e3) - lum(i + e3)).abs() + (lum(i - e3 * f.w) - lum(i + e3 * f.w)).abs()) / 160.0)
                                .min(0.6);
                        pts.push(Pt { p, n: ns[i], z: f.z[i], kf: ki as u16, e });
                    }
                }
                (pts, pa)
            })
            .collect();
        let mut pts: Vec<Pt> = vec![];
        for (p, a) in per {
            pts.extend(p);
            for (k, v) in a {
                let e = parea.entry(k).or_default();
                *e = e.max(v)
            }
        }
        let nk = kfs.len();
        // surfaces one after another, the biggest first
        let mut rng = Rng(0x9E3779B97F4A7C15);
        let mut rest: Vec<usize> = (0..pts.len()).collect();
        let mut patches: Vec<Patch> = vec![];
        let mut patch_pts: Vec<Vec<usize>> = vec![];
        let tol = |z: f32| 13.0 + 0.004 * z;
        for _ in 0..80 {
            if rest.len() < 400 {
                break;
            }
            let sample: Vec<usize> = (0..5000).map(|_| rest[rng.next(rest.len())]).collect();
            let cand: Vec<usize> = (0..260).map(|_| rest[rng.next(rest.len())]).collect();
            let Some((score, c)) = cand
                .par_iter()
                .map(|c| {
                    let q = pts[*c];
                    (
                        sample
                            .iter()
                            .filter(|s| {
                                let s = pts[**s];
                                s.n.dot(q.n) > 0.85 && (s.p - q.p).dot(q.n).abs() < tol(s.z)
                            })
                            .count(),
                        *c,
                    )
                })
                .max()
            else {
                break;
            };
            if score < 12 {
                break;
            }
            let (mut n, mut d) = (pts[c].n, pts[c].n.dot(pts[c].p));
            for _ in 0..4 {
                let (mut sn, mut sp, mut m) = (Vec3::ZERO, Vec3::ZERO, 0.0);
                for i in &rest {
                    let s = pts[*i];
                    if s.n.dot(n) > 0.85 && (s.p.dot(n) - d).abs() < tol(s.z) {
                        let w = 1.0 / (1.0 + s.z / 600.0);
                        sn += s.n * w;
                        sp += s.p * w;
                        m += w
                    }
                }
                if m == 0.0 {
                    break;
                }
                n = sn.normalize();
                d = n.dot(sp / m);
                for ax in [Vec3::X, Vec3::Y, Vec3::Z] {
                    if n.dot(ax).abs() > 0.995 {
                        n = ax * n.dot(ax).signum();
                        d = n.dot(sp / m)
                    }
                }
            }
            let (u, v) = if n.z.abs() > 0.75 {
                (Vec3::X, Vec3::Y)
            } else {
                let u = Vec3::Z.cross(n).normalize();
                (u, n.cross(u))
            };
            let (inl, out): (Vec<usize>, Vec<usize>) = rest.par_iter().partition(|i| {
                let s = pts[**i];
                s.n.dot(n) > 0.6 && (s.p.dot(n) - d).abs() < tol(s.z) * 1.2
            });
            rest = out;
            if inl.is_empty() {
                continue;
            }
            let mut cells: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
            for i in inl {
                let p = pts[i].p;
                cells.entry(((p.dot(u) / CELL).floor() as i32, (p.dot(v) / CELL).floor() as i32)).or_default().push(i)
            }
            let mut keys: Vec<_> = cells.keys().copied().collect();
            keys.sort();
            let mut seen: HashSet<(i32, i32)> = HashSet::new();
            for k in keys {
                if !seen.insert(k) {
                    continue;
                }
                let mut st = vec![k];
                let mut comp = vec![];
                while let Some(c) = st.pop() {
                    comp.push(c);
                    for a in -2..=2 {
                        for b in -2..=2 {
                            let q = (c.0 + a, c.1 + b);
                            if cells.contains_key(&q) && seen.insert(q) {
                                st.push(q)
                            }
                        }
                    }
                }
                let ids: Vec<usize> = comp.iter().flat_map(|c| cells[c].iter().copied()).collect();
                if max_area(&ids, &pts, nk, px) < 0.0008 {
                    rest.extend(ids);
                    continue;
                }
                patches.push(Patch {
                    n,
                    d,
                    u,
                    v,
                    cells: comp.into_iter().collect(),
                    nodes: vec![],
                    leaves: vec![],
                    rep: patches.len(),
                });
                patch_pts.push(ids);
            }
        }
        // the ground is one surface, however it slopes: all its parts share one plan of straight cuts
        let ground: Vec<usize> = (0..patches.len())
            .filter(|i| {
                let b = patch_pts[*i]
                    .iter()
                    .fold((Vec3::splat(1e9), Vec3::splat(-1e9)), |a, i| (a.0.min(pts[*i].p), a.1.max(pts[*i].p)));
                patches[*i].n.z > 0.75 && (b.1 - b.0).truncate().min_element() > 90.0
            })
            .collect();
        if let Some(r) = ground.iter().copied().max_by_key(|i| patch_pts[*i].len()) {
            for g in &ground {
                if *g != r {
                    patches[*g].rep = r;
                    let v = std::mem::take(&mut patch_pts[*g]);
                    patch_pts[r].extend(v)
                }
            }
        }
        // cut big surfaces with straight lines until every cell is small enough on the screen;
        // the line prefers a visible edge, and is tilted a little where the surface is rough (rock)
        // through a scope a near wall fills the picture with a few units
        let least = if open.iter().any(|o| o.is_some()) { 3.0 } else { 40.0 };
        let mut leaf_pts: Vec<Vec<usize>> = vec![];
        for (pi, ids) in patch_pts.iter().enumerate() {
            let pa = &mut patches[pi];
            if pa.rep != pi {
                continue;
            }
            let is_ground = ground.contains(&pi);
            let big = if is_ground { MAX_AREA * 1.15 } else { MAX_AREA };
            let rough = (ids.iter().map(|i| 1.0 - pts[*i].n.dot(pa.n)).sum::<f32>() / ids.len() as f32 / 0.06).min(1.0)
                * if is_ground { 0.0 } else { 1.0 };
            pa.nodes.push(Node::Leaf(0));
            let mut todo = vec![(0usize, ids.clone(), 0)];
            while let Some((node, ids, depth)) = todo.pop() {
                let kf = best_kf(&ids, &pts, nk);
                let area = max_area(&ids, &pts, nk, px);
                let q: Vec<(Vec2, f32)> =
                    ids.iter().filter(|i| pts[**i].kf == kf).map(|i| (pa.uv(pts[*i].p), pts[*i].e)).collect();
                let ext = |dir: Vec2| {
                    let mut v: Vec<f32> = q.iter().map(|q| q.0.dot(dir)).collect();
                    v.sort_by(f32::total_cmp);
                    v
                };
                let mut cut = None;
                if area > MIN_AREA * 2.0 && depth < 9 && q.len() > 30 {
                    let (a, b) = (ext(Vec2::X), ext(Vec2::Y));
                    let n = a.len();
                    let sp = |v: &Vec<f32>| v[n - 1 - n / 33] - v[n / 33];
                    let (ea, eb) = (sp(&a), sp(&b));
                    let long = ea.max(eb) / ea.min(eb).max(least * 0.6) > 3.0 && area > MAX_AREA * 0.35 && !is_ground;
                    if (area > big || long) && ea.max(eb) > least {
                        let base = if eb > ea { Vec2::Y } else { Vec2::X };
                        let mut best = (f32::MIN, base, 0.0);
                        let tilt0 = (rng.f() - 0.5) * 2.0;
                        for t in 0..5 {
                            let ang = ((t as f32 - 2.0) * 7.0 + tilt0 * 9.0) * rough;
                            let dir = Vec2::from_angle(ang.to_radians()).rotate(base);
                            let s = ext(dir);
                            let wd = (ea.max(eb) * 0.012).max(least / 27.0);
                            for f in 0..13 {
                                let f = 0.32 + 0.03 * f as f32;
                                let at = s[(n as f32 * f) as usize];
                                let (mut m, mut c) = (0.0, 0.0f32);
                                for (p, e) in &q {
                                    if (p.dot(dir) - at).abs() < wd {
                                        m += e;
                                        c += 1.0
                                    }
                                }
                                let sc = m / c.max(4.0) - (f - 0.5).abs() * 0.5;
                                if sc > best.0 {
                                    best = (sc, dir, at)
                                }
                            }
                            if rough < 0.15 {
                                break;
                            }
                        }
                        cut = Some((best.1, best.2));
                    }
                }
                if let Some((dir, at)) = cut {
                    let (l, r): (Vec<usize>, Vec<usize>) = ids.iter().partition(|i| pa.uv(pts[**i].p).dot(dir) < at);
                    if !l.is_empty() && !r.is_empty() {
                        let (a, b) = (pa.nodes.len(), pa.nodes.len() + 1);
                        pa.nodes.push(Node::Leaf(0));
                        pa.nodes.push(Node::Leaf(0));
                        pa.nodes[node] = Node::Split(dir, at, a, b);
                        todo.push((a, l, depth + 1));
                        todo.push((b, r, depth + 1));
                        continue;
                    }
                }
                pa.nodes[node] = Node::Leaf(pa.leaves.len());
                // which parts of the cell were ever seen, small gaps closed: completes the slab behind things in front of it
                let q: Vec<Vec2> = ids.iter().map(|i| pa.uv(pts[*i].p)).collect();
                let a = q.iter().fold(Vec2::splat(1e9), |a, b| a.min(*b));
                let b = q.iter().fold(Vec2::splat(-1e9), |a, b| a.max(*b));
                let (ox, oy) = ((a.x / FINE).floor() as i32 - 1, (a.y / FINE).floor() as i32 - 1);
                let (ow, oh) = (((b.x / FINE) as i32 - ox + 3).min(700), ((b.y / FINE) as i32 - oy + 3).min(700));
                let mut occ = vec![false; (ow * oh) as usize];
                for q in &q {
                    let (x, y) = ((q.x / FINE).floor() as i32 - ox, (q.y / FINE).floor() as i32 - oy);
                    if x >= 0 && y >= 0 && x < ow && y < oh {
                        occ[(y * ow + x) as usize] = true
                    }
                }
                close(&mut occ, ow as usize, oh as usize, 6);
                let id = pieces.len() as u16;
                pa.leaves.push(Leaf { piece: id, occ, ox, oy, ow, oh });
                pieces.push(Piece { kind: Kind::Plane, n: pa.n, top: 0.0, area, leaf: Some((pi, pa.leaves.len() - 1)), who: 0 });
                leaf_pts.push(ids);
            }
        }
        // voxels with a piece, contacts between pieces
        let mut votes: HashMap<(i32, i32, i32), HashMap<u16, u32>> = HashMap::new();
        for (l, ids) in leaf_pts.iter().enumerate() {
            for i in ids {
                *votes.entry(vk(pts[*i].p)).or_default().entry(l as u16).or_default() += 1
            }
        }
        // things left over: big clusters become objects
        let mut lv: HashMap<(i32, i32, i32), Vec<usize>> = HashMap::new();
        for i in &rest {
            lv.entry(vk(pts[*i].p)).or_default().push(*i)
        }
        let mut keys: Vec<_> = lv.keys().copied().collect();
        keys.sort();
        let mut seen = HashSet::new();
        for k in keys {
            if !seen.insert(k) {
                continue;
            }
            let (mut st, mut comp) = (vec![k], vec![]);
            while let Some(c) = st.pop() {
                comp.push(c);
                for a in -1..=1 {
                    for b in -1..=1 {
                        for e in -1..=1 {
                            let q = (c.0 + a, c.1 + b, c.2 + e);
                            if lv.contains_key(&q) && seen.insert(q) {
                                st.push(q)
                            }
                        }
                    }
                }
            }
            let ids: Vec<usize> = comp.iter().flat_map(|c| lv[c].iter().copied()).collect();
            let a = max_area(&ids, &pts, nk, px);
            if a < MIN_AREA {
                continue;
            }
            let id = pieces.len() as u16;
            for i in &ids {
                *votes.entry(vk(pts[*i].p)).or_default().entry(id).or_default() += 1
            }
            pieces.push(Piece { kind: Kind::Object, n: Vec3::ZERO, top: 0.0, area: a, leaf: None, who: 0 });
            leaf_pts.push(ids);
        }
        let np = pieces.len();
        let mut bb: Vec<(Vec3, Vec3)> = leaf_pts
            .iter()
            .map(|ids| ids.iter().fold((Vec3::splat(1e9), Vec3::splat(-1e9)), |a, i| (a.0.min(pts[*i].p), a.1.max(pts[*i].p))))
            .collect();
        let mut contact: HashMap<(u16, u16), u32> = HashMap::new();
        for (k, m) in &votes {
            for a in 0..=1 {
                for b in -1..=1 {
                    for c in -1..=1 {
                        if let Some(m2) = votes.get(&(k.0 + a, k.1 + b, k.2 + c)) {
                            for x in m.keys() {
                                for y in m2.keys() {
                                    if x != y {
                                        *contact.entry((*x.min(y), *x.max(y))).or_default() += 1
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // small touching parts are one thing (a crate), tiny parts go to the neighbour with the longest contact
        let mut root: Vec<u16> = (0..np as u16).collect();
        fn find(r: &mut Vec<u16>, mut i: u16) -> u16 {
            while r[i as usize] != i {
                r[i as usize] = r[r[i as usize] as usize];
                i = r[i as usize]
            }
            i
        }
        let mut cs: Vec<_> = contact.iter().map(|(k, v)| (*v, *k)).collect();
        cs.sort_by(|a, b| b.cmp(a));
        let join = |root: &mut Vec<u16>, bb: &mut Vec<(Vec3, Vec3)>, pieces: &mut Vec<Piece>, a: u16, b: u16, obj: bool| {
            let (big, small) = if pieces[a as usize].area >= pieces[b as usize].area { (a, b) } else { (b, a) };
            root[small as usize] = big;
            bb[big as usize] = (bb[big as usize].0.min(bb[small as usize].0), bb[big as usize].1.max(bb[small as usize].1));
            let s = pieces[small as usize].area;
            let p = &mut pieces[big as usize];
            p.area += s;
            if obj {
                p.kind = Kind::Object
            }
        };
        for (_, (a, b)) in &cs {
            let (a, b) = (find(&mut root, *a), find(&mut root, *b));
            if a == b {
                continue;
            }
            let (na, nb) = (pieces[a as usize].n, pieces[b as usize].n);
            if pieces[a as usize].kind == Kind::Plane && pieces[b as usize].kind == Kind::Plane && na.dot(nb) > 0.8 {
                continue;
            } // two cells of one wall stay two pieces
            let e = bb[a as usize].1.max(bb[b as usize].1) - bb[a as usize].0.min(bb[b as usize].0);
            let floor =
                |i: u16| pieces[i as usize].n.z > 0.75 && (bb[i as usize].1 - bb[i as usize].0).truncate().max_element() > 120.0;
            if e.length() < OBJECT && !floor(a) && !floor(b) && pieces[a as usize].area + pieces[b as usize].area < MAX_AREA {
                join(&mut root, &mut bb, &mut pieces, a, b, true)
            }
        }
        for _ in 0..5 {
            for (_, (a, b)) in &cs {
                let (a, b) = (find(&mut root, *a), find(&mut root, *b));
                let own = |i: u16| pieces[i as usize].kind == Kind::Object && pieces[i as usize].area > MIN_AREA * 0.4; // a small crate is still a thing of its own
                if a != b
                    && !own(a)
                    && !own(b)
                    && pieces[a as usize].area.min(pieces[b as usize].area) < MIN_AREA
                    && pieces[a as usize].area.max(pieces[b as usize].area) < MAX_AREA * 2.6
                {
                    join(&mut root, &mut bb, &mut pieces, a, b, false)
                }
            }
        }
        let mut new_id = vec![NONE; np];
        let mut out: Vec<Piece> = vec![];
        for i in 0..np as u16 {
            if find(&mut root, i) == i {
                new_id[i as usize] = out.len() as u16;
                let mut p = pieces[i as usize].clone();
                p.top = bb[i as usize].1.z;
                if p.kind == Kind::Object {
                    p.n = Vec3::ZERO;
                    p.leaf = None
                }
                out.push(p)
            }
        }
        let map: Vec<u16> = (0..np as u16).map(|i| new_id[find(&mut root, i) as usize]).collect();
        for p in &mut patches {
            for l in &mut p.leaves {
                l.piece = map[l.piece as usize]
            }
        }
        let mut vox: HashMap<(i32, i32, i32), u16> =
            votes.iter().map(|(k, m)| (*k, map[*m.iter().max_by_key(|(a, b)| (**b, **a)).unwrap().0 as usize])).collect();
        let known: Vec<_> = vox.iter().map(|(k, v)| (*k, *v)).collect();
        let add: Vec<_> = lv
            .keys()
            .filter(|k| !vox.contains_key(k))
            .collect::<Vec<_>>()
            .par_iter()
            .map(|k| {
                let m =
                    known.iter().min_by_key(|(q, l)| ((q.0 - k.0).pow(2) + (q.1 - k.1).pow(2) + (q.2 - k.2).pow(2), *l)).unwrap();
                (**k, m.1)
            })
            .collect();
        vox.extend(add);
        let new = |kind, top, area, who| Piece { kind, n: Vec3::ZERO, top, area, leaf: None, who };
        let sky: Vec<u16> = (0..8)
            .map(|i| {
                out.push(new(Kind::Sky, 1e5, 0.0, i));
                out.len() as u16 - 1
            })
            .collect();
        let mut players = HashMap::new();
        for p in 0..rep.players {
            if p == rep.pov {
                continue;
            }
            if let Some(a) = parea.get(&p) {
                players.insert(p, out.len() as u16);
                out.push(new(Kind::Player, 0.0, *a, p))
            }
        }
        let weapon = out.len() as u16;
        out.push(new(Kind::Weapon, -1e5, 0.0, 0));
        Seg { pieces: out, patches, vox, sky0, sky, weapon, players }
    }

    pub fn label(&self, k: usize, f: &Frame, rep: &Replay) -> Vec<u16> {
        let ns = normals(f);
        let wm = weapon_mask(f);
        let pl = rep.at(k as f32);
        // the surfaces that can be met inside of a tile of 16x16 pixels
        const T: usize = 16;
        let tw = f.w.div_ceil(T);
        let near: Vec<Vec<u32>> = (0..tw * f.h.div_ceil(T))
            .into_par_iter()
            .map(|t| {
                let (x0, y0) = (t % tw * T, t / tw * T);
                let (mut a, mut b, mut zm) = (Vec3::splat(1e9), Vec3::splat(-1e9), 0f32);
                for y in y0..(y0 + T).min(f.h) {
                    for x in x0..(x0 + T).min(f.w) {
                        let i = y * f.w + x;
                        if f.z[i] < SKY_Z {
                            let p = f.pos(i);
                            a = a.min(p);
                            b = b.max(p);
                            zm = zm.max(f.z[i])
                        }
                    }
                }
                if zm == 0.0 {
                    return vec![];
                }
                let (c, r, tol) = ((a + b) * 0.5, (b - a) * 0.5, (15.0 + 0.005 * zm) * 2.0 + 0.1);
                (0..self.patches.len() as u32)
                    .filter(|q| {
                        let q = &self.patches[*q as usize];
                        (c.dot(q.n) - q.d).abs() <= tol + r.dot(q.n.abs())
                    })
                    .collect()
            })
            .collect();
        let mut lab: Vec<u16> = (0..f.w * f.h)
            .into_par_iter()
            .map(|i| {
                let p = f.pos(i);
                if wm[i] {
                    // a wall right in front of the eyes is as near as the weapon: what lies on a known surface is no weapon
                    let wall = f.weapon_z > 16.0
                        && f.z[i] > 9.0
                        && self
                            .patches
                            .iter()
                            .any(|a| (p.dot(a.n) - a.d).abs() < 14.0 && ns[i].dot(a.n) > 0.8 && a.near(a.uv(p)));
                    if !wall {
                        return self.weapon;
                    }
                }
                if f.z[i] >= SKY_Z {
                    return self.sky_at(p - f.cam.pos);
                }
                let mut best = (f32::MAX, NONE);
                let mut dmin = 1e9f32;
                let tol = 15.0 + 0.005 * f.z[i];
                for pa in near[i / f.w / T * tw + i % f.w / T].iter().map(|q| &self.patches[*q as usize]) {
                    let d = (p.dot(pa.n) - pa.d).abs();
                    if d > tol * 2.0 {
                        continue;
                    }
                    let c = ns[i].dot(pa.n);
                    let s = d / tol + (1.0 - c).max(0.0) * 1.6;
                    if s < best.0 {
                        let q = pa.uv(p);
                        if pa.near(q) {
                            let r = &self.patches[pa.rep];
                            best = (s, r.leaves[r.leaf(q)].piece);
                        }
                    }
                    if d < dmin && c > 0.6 {
                        dmin = d
                    }
                }
                if let Some(a) = player_at(&pl, p, dmin) {
                    if let Some(l) = self.players.get(&a) {
                        return *l;
                    }
                }
                if best.0 < 1.2 {
                    return best.1;
                }
                // not on a known surface: an object by voxels, else the closest surface
                let v = vk(p);
                if let Some(l) = self.vox.get(&v) {
                    if self.pieces[*l as usize].kind == Kind::Object || best.1 == NONE {
                        return *l;
                    }
                }
                if best.1 != NONE {
                    return best.1;
                }
                for r in 1..=2 {
                    let mut b = (i32::MAX, NONE);
                    for a in -r..=r {
                        for c in -r..=r {
                            for e in -r..=r {
                                let q: i32 = a * a + c * c + e * e;
                                if q < b.0 {
                                    if let Some(l) = self.vox.get(&(v.0 + a, v.1 + c, v.2 + e)) {
                                        b = (q, *l)
                                    }
                                }
                            }
                        }
                    }
                    if b.1 != NONE {
                        return b.1;
                    }
                }
                NONE
            })
            .collect();
        islands(&mut lab, f, 350 * f.h * f.h / (720 * 720));
        self.smooth(&mut lab, f);
        self.smooth(&mut lab, f);
        self.crumbs(&mut lab, f);
        lab
    }

    fn world(&self, l: u16) -> bool {
        l != NONE && matches!(self.pieces[l as usize].kind, Kind::Plane | Kind::Object)
    }
    /// straight borders: near a border a pixel takes the most frequent label around it on the same surface
    fn smooth(&self, lab: &mut Vec<u16>, f: &Frame) {
        let (w, h) = (f.w as i32, f.h as i32);
        let old = lab.clone();
        let s = px(f.h, 1) as i32;
        lab.par_iter_mut().enumerate().for_each(|(i, l)| {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let me = old[i];
            if !self.world(me) || x < 4 * s || y < 4 * s || x + 4 * s >= w || y + 4 * s >= h {
                return;
            }
            if [(-4, -4), (4, -4), (-4, 4), (4, 4), (0, 4), (0, -4), (4, 0), (-4, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .all(|d| old[((y + d.1 * s) * w + x + d.0 * s) as usize] == me)
            {
                return;
            }
            let mut c: [(u16, u32); 6] = [(NONE, 0); 6];
            for a in -4..=4 {
                for b in -4..=4 {
                    let j = ((y + a * s) * w + x + b * s) as usize;
                    let q = old[j];
                    let r = f.z[j] / f.z[i];
                    if r > 1.04 || r < 0.96 || !self.world(q) {
                        continue;
                    }
                    if let Some(e) = c.iter_mut().find(|e| e.0 == q || e.0 == NONE) {
                        e.0 = q;
                        e.1 += 1
                    }
                }
            }
            let mine = c.iter().find(|e| e.0 == me).map_or(0, |e| e.1);
            let b = c.iter().max_by_key(|e| e.1).unwrap();
            if b.1 > mine {
                *l = b.0
            }
        });
    }
    /// loose bits of a piece (not its main part, under 0.5% of the picture) join the piece they lie on
    fn crumbs(&self, lab: &mut [u16], f: &Frame) {
        let (w, h) = (f.w, f.h);
        let lim = w * h / 200;
        let mut comp = vec![u32::MAX; w * h];
        let mut parts: Vec<(u16, usize, HashMap<u16, f32>, f32)> = vec![];
        let mut st = vec![];
        for s in 0..w * h {
            if comp[s] != u32::MAX {
                continue;
            }
            let l = lab[s];
            let id = parts.len() as u32;
            comp[s] = id;
            st.push(s);
            let (mut n, mut near, mut edge) = (0, HashMap::new(), 0.0f32);
            while let Some(i) = st.pop() {
                n += 1;
                let (x, y) = (i % w, i / w);
                for (c, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                    if !c {
                        continue;
                    }
                    if lab[j] == l {
                        if comp[j] == u32::MAX {
                            comp[j] = id;
                            st.push(j)
                        }
                    } else {
                        edge += 1.0;
                        let r = f.z[i] / f.z[j];
                        if r < 1.05 && r > 0.95 && self.world(lab[j]) {
                            *near.entry(lab[j]).or_insert(0.0) += 1.0
                        }
                    }
                }
            }
            parts.push((l, n, near, edge));
        }
        let mut main: HashMap<u16, usize> = HashMap::new();
        for p in &parts {
            let e = main.entry(p.0).or_default();
            *e = (*e).max(p.1)
        }
        let to: Vec<Option<u16>> = parts
            .iter()
            .map(|(l, n, near, edge)| {
                if !self.world(*l) || *n >= lim || *n == main[l] {
                    return None;
                }
                let mut v: Vec<_> = near.iter().collect();
                v.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
                v.first().filter(|b| *b.1 > edge * 0.25).map(|b| *b.0)
            })
            .collect();
        for i in 0..w * h {
            if let Some(l) = to[comp[i] as usize] {
                lab[i] = l
            }
        }
    }
    /// sky piece in a direction
    pub fn sky_at(&self, d: Vec3) -> u16 {
        let a = (d.y.atan2(d.x).to_degrees() - self.sky0).rem_euclid(360.0);
        self.sky[(((a + 22.5) / 45.0) as usize) % 8]
    }

    /// does the slab reach this point of its plane (used behind things that stand in front of it)
    pub fn covers(&self, leaf: (usize, usize), p: Vec3) -> bool {
        let pa = &self.patches[leaf.0];
        let l = &pa.leaves[leaf.1];
        let q = pa.uv(p);
        let (x, y) = ((q.x / FINE).floor() as i32 - l.ox, (q.y / FINE).floor() as i32 - l.oy);
        x >= 0 && y >= 0 && x < l.ow && y < l.oh && l.occ[(y * l.ow + x) as usize] && pa.leaf(q) == leaf.1
    }
    pub fn plane(&self, leaf: (usize, usize)) -> (Vec3, f32) {
        let p = &self.patches[leaf.0];
        (p.n, p.d)
    }
}

fn counts(ids: &[usize], pts: &[Pt], nk: usize) -> Vec<u32> {
    let mut c = vec![0u32; nk];
    for i in ids {
        c[pts[*i].kf as usize] += 1
    }
    c
}
fn max_area(ids: &[usize], pts: &[Pt], nk: usize, px: &[f32]) -> f32 {
    counts(ids, pts, nk).into_iter().zip(px).map(|(c, p)| c as f32 * p).fold(0.0, f32::max)
}
/// the opening of a scope: its share of the picture, and what lies outside
pub fn share(r: f32, f: &Frame) -> f32 {
    (std::f32::consts::PI * r * r * f.h as f32 / f.w as f32).min(1.0)
}
pub fn outside(r: f32, x: usize, y: usize, f: &Frame) -> bool {
    (x as f32 - f.w as f32 * 0.5).hypot(y as f32 - f.h as f32 * 0.5) > r * f.h as f32
}
fn best_kf(ids: &[usize], pts: &[Pt], nk: usize) -> u16 {
    counts(ids, pts, nk).into_iter().enumerate().max_by_key(|x| x.1).unwrap().0 as u16
}

/// closing with a box: dilation, then erosion
fn close(m: &mut Vec<bool>, w: usize, h: usize, r: usize) {
    let pass = |m: &Vec<bool>, grow: bool| -> Vec<bool> {
        let t = |m: &Vec<bool>, hor: bool| -> Vec<bool> {
            (0..w * h)
                .map(|i| {
                    let (x, y) = (i % w, i / w);
                    let (c, n) = if hor { (x, w) } else { (y, h) };
                    let mut it = c.saturating_sub(r)..=(c + r).min(n - 1);
                    let g = |k: usize| m[if hor { y * w + k } else { k * w + x }];
                    if grow { it.any(g) } else { it.all(g) }
                })
                .collect()
        };
        t(&t(m, true), false)
    };
    let d = pass(m, true);
    *m = pass(&d, false);
}

/// unlabelled pixels and small islands take the label of the neighbour they touch most (similar depth first)
fn islands(lab: &mut [u16], f: &Frame, min: usize) {
    let (w, h) = (f.w, f.h);
    for _ in 0..3 {
        let mut comp = vec![false; w * h];
        let mut change = false;
        let mut st = vec![];
        let mut list = vec![];
        for s in 0..w * h {
            if comp[s] {
                continue;
            }
            let l = lab[s];
            comp[s] = true;
            st.push(s);
            list.clear();
            let mut near: Vec<(u16, f32)> = vec![];
            while let Some(i) = st.pop() {
                list.push(i);
                let (x, y) = (i % w, i / w);
                for (c, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                    if !c {
                        continue;
                    }
                    if lab[j] == l {
                        if !comp[j] {
                            comp[j] = true;
                            st.push(j)
                        }
                    } else if lab[j] != NONE && (l == NONE || list.len() < min) {
                        let r = f.z[i] / f.z[j];
                        let wgt = if r < 1.08 && r > 0.92 { 1.0 } else { 0.05 };
                        if let Some(e) = near.iter_mut().find(|e| e.0 == lab[j]) { e.1 += wgt } else { near.push((lab[j], wgt)) }
                    }
                }
            }
            if l == NONE || list.len() < min {
                if let Some(b) = near.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                    for i in &list {
                        lab[*i] = b.0
                    }
                    change = true
                }
            }
        }
        if !change {
            break;
        }
    }
    for l in lab.iter_mut() {
        if *l == NONE {
            *l = 0
        }
    }
}
