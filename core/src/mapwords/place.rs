// Finds a place for a block of words in the map: flat surfaces come from the recorded depth, and every surface that
// is seen while the words are on is tried with several sizes
use crate::cinecam::{V3, add, cross, dot, len, mul, sub};

/// Units of the game per step of the recorded depth
pub const STEP: f64 = 8.0;
/// Farther than this the depth isn't known
pub const FAR: f64 = 2030.0;

#[derive(Debug, Clone, Copy)]
pub struct Cam {
    pub at: V3,
    pub fwd: V3,
    pub right: V3,
    pub up: V3,
    /// distance to the picture in its widths
    pub focal: f64,
}

impl Cam {
    /// A row of the camera file: x y z, roll pitch yaw, horizontal field of view
    pub fn new(v: [f64; 7]) -> Cam {
        let ((sr, cr), (sp, cp), (sy, cy)) = (v[3].to_radians().sin_cos(), v[4].to_radians().sin_cos(), v[5].to_radians().sin_cos());
        Cam {
            at: [v[0], v[1], v[2]],
            fwd: [cp * cy, cp * sy, -sp],
            right: [-sr * sp * cy + cr * sy, -sr * sp * sy - cr * cy, -sr * cp],
            up: [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp],
            focal: 0.5 / (v[6].to_radians() / 2.0).tan(),
        }
    }

    /// Point on a picture `w` x `h` and how far it is
    pub fn see(&self, p: V3, w: f64, h: f64) -> (f64, f64, f64) {
        let d = sub(p, self.at);
        let z = dot(d, self.fwd);
        let zz = if z.abs() < 1e-3 { 1e-3 } else { z };
        let f = self.focal * w;
        (w / 2.0 + f * dot(d, self.right) / zz, h / 2.0 - f * dot(d, self.up) / zz, z)
    }
}

/// A block of words in the map: its middle, where it faces, right and up along it, its height
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub p: V3,
    pub n: V3,
    pub u: V3,
    pub v: V3,
    pub h: f64,
    pub score: f64,
    /// hangs in the air
    pub loose: bool,
}

/// What the camera saw at some moment: the depth in steps
pub struct View<'a> {
    /// second of the song
    pub at: f64,
    pub cam: Cam,
    pub depth: &'a [u8],
    pub w: usize,
    pub h: usize,
    /// The radar is on the screen: it covers the words
    pub radar: bool,
}

impl View<'_> {
    fn covered(&self, x: f64, y: f64) -> bool {
        let (x, y) = (x / self.w as f64, y / self.h as f64);
        self.radar && x < 0.24 && (0.1..0.42).contains(&y)
    }

    fn z(&self, x: usize, y: usize) -> f64 {
        self.depth[y * self.w + x] as f64 * STEP
    }
}

/// Words that are already somewhere and until when they are seen
pub struct Taken {
    pub place: Place,
    pub wide: f64,
    pub till: f64,
}

/// The rectangle of the picture a block takes: left, top, right, bottom; None when it's partly behind the camera
fn frame(v: &View, p: V3, u: V3, up: V3, w: f64, h: f64) -> Option<[f64; 4]> {
    let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (a, b) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
        let (x, y, z) = v.cam.see(add(add(p, mul(u, a * w)), mul(up, b * h)), v.w as f64, v.h as f64);
        if z < 6.0 {
            return None;
        }
        r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
    }
    Some(r)
}

fn norm(a: V3) -> V3 {
    mul(a, 1.0 / len(a).max(1e-9))
}

/// Inverse of a symmetric 3x3
fn inverse(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let c = [cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1])];
    let det = dot(m[0], c[0]);
    c.map(|r| mul(r, 1.0 / det))
}

/// Flat spots all over the picture: a point and where the surface faces
fn flats(v: &View) -> Vec<(V3, V3)> {
    let k = v.w as f64 / 1280.0;
    let (r, step) = ((30.0 * k) as i64, (4.0 * k).max(1.0) as i64);
    let f = v.cam.focal * v.w as f64;
    // 1/z of a flat surface is linear over the picture
    let grid: Vec<(i64, i64)> = (-r / step..=r / step).flat_map(|y| (-r / step..=r / step).map(move |x| (x * step, y * step))).collect();
    let rows: Vec<V3> = grid.iter().map(|g| [g.0 as f64 / f, g.1 as f64 / f, 1.0]).collect();
    let mut m = [[0.0; 3]; 3];
    for a in &rows {
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += a[i] * a[j];
            }
        }
    }
    let inv = inverse(m);
    let mut out = Vec::new();
    let mut y = (50.0 * k) as i64;
    while y < v.h as i64 - (60.0 * k) as i64 {
        let mut x = (70.0 * k) as i64;
        while x < v.w as i64 - (60.0 * k) as i64 {
            let here = (x, y);
            x += (45.0 * k) as i64;
            let z = v.z(here.0 as usize, here.1 as usize);
            if !(60.0..=1500.0).contains(&z) {
                continue;
            }
            let q: Vec<f64> = grid.iter().map(|g| 1.0 / v.z((here.0 + g.0).clamp(0, v.w as i64 - 1) as usize, (here.1 + g.1).clamp(0, v.h as i64 - 1) as usize).max(STEP)).collect();
            let mut b = [0.0; 3];
            for (a, q) in rows.iter().zip(&q) {
                b = add(b, mul(*a, *q));
            }
            let s = inv.map(|r| dot(r, b));
            let mean = q.iter().sum::<f64>() / q.len() as f64;
            let off = rows.iter().zip(&q).map(|(a, q)| (dot(*a, s) - q).abs()).fold(0.0, f64::max);
            if off / mean > 0.02 + 7.0 / z || s[2] <= 0.0 {
                continue;
            }
            let (px, py) = ((here.0 as f64 + 0.5 - v.w as f64 / 2.0) / f, (here.1 as f64 + 0.5 - v.h as f64 / 2.0) / f);
            let n = [s[0], -s[1], s[2] - s[0] * px - s[1] * py];
            let mut n = norm(add(add(mul(v.cam.right, n[0]), mul(v.cam.up, n[1])), mul(v.cam.fwd, n[2])));
            let p = add(v.cam.at, mul(sub(add(v.cam.fwd, mul(v.cam.right, px)), mul(v.cam.up, py)), 1.0 / s[2]));
            if dot(n, sub(v.cam.at, p)) < 0.0 {
                n = mul(n, -1.0);
            }
            // most of the map is walls and floors
            if n[2].abs() < 0.2 {
                n[2] = 0.0;
            } else if n[2].abs() > 0.96 {
                n = [0.0, 0.0, n[2].signum()];
            }
            out.push((p, norm(n)));
        }
        y += (40.0 * k) as i64;
    }
    out
}

const TRY: [f64; 6] = [0.16, 0.22, 0.32, 0.45, 0.62, 0.85];
/// Cinema bars and the edge of the picture, part of its height
const EDGE: f64 = 0.117;

/// The best place for a block `wide` times wider than tall with so many rows. `views` go over the time it's seen,
/// `avoid` are the places taken at that time.
pub fn find(wide: f64, rows: usize, views: &[View], avoid: &[Taken]) -> Option<Place> {
    let last = views.len().checked_sub(1)?;
    let mid = &views[last / 2].cam;
    // (middle, facing, right, up, height, hanging in the air)
    let mut tries: Vec<(V3, V3, V3, V3, f64, bool)> = Vec::new();
    let mut from: Vec<usize> = vec![0, last / 4, last / 2, last * 3 / 4];
    from.dedup();
    for &i in &from {
        let cam = &views[i].cam;
        for (p, n) in flats(&views[i]) {
            let (u, v) = if n[2].abs() > 0.9 {
                let v = norm(mul([mid.fwd[0], mid.fwd[1], 0.0], n[2].signum()));
                (cross(v, n), v)
            } else {
                let v = norm(sub([0.0, 0.0, 1.0], mul(n, n[2])));
                (cross(v, n), v)
            };
            let far = len(sub(p, cam.at));
            tries.extend(TRY.map(|k| (p, n, u, v, far * k, false)));
        }
        // nothing flat enough: the words hang in the air and face the camera
        let f = norm([cam.fwd[0], cam.fwd[1], 0.0]);
        for turn in [-14f64, 0.0, 14.0] {
            let (s, c) = turn.to_radians().sin_cos();
            let d = [f[0] * c - f[1] * s, f[0] * s + f[1] * c, 0.0];
            for far in [160.0, 280.0, 450.0] {
                for up in [0.06, 0.22] {
                    let p = add(add(cam.at, mul(d, far)), [0.0, 0.0, up * far]);
                    let n = mul(d, -1.0);
                    tries.extend([0.18, 0.28].map(|k| (p, n, cross([0.0, 0.0, 1.0], n), [0.0, 0.0, 1.0], far * k, true)));
                }
            }
        }
    }
    // where the other words are on the picture while both are seen
    let busy: Vec<(usize, [f64; 4])> = views
        .iter()
        .enumerate()
        .flat_map(|(j, v)| avoid.iter().filter(|t| t.till - 0.15 > v.at).filter_map(move |t| Some((j, frame(v, t.place.p, t.place.u, t.place.v, t.place.h * t.wide, t.place.h)?))))
        .collect();
    let mut best: Option<Place> = None;
    for (p, n, u, v, h, loose) in tries {
        let w = h * wide;
        let over = |(j, b): &(usize, [f64; 4])| {
            frame(&views[*j], p, u, v, w, h).is_none_or(|a| a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3]))
        };
        if w > 900.0 || busy.iter().any(over) {
            continue;
        }
        let mut score = 0.0;
        for (j, view) in views.iter().enumerate() {
            let weight = 1.3 - 0.7 * j as f64 / last.max(1) as f64;
            score += weight * seen(view, p, n, u, v, w, h, rows, loose);
        }
        score *= 9.0 / views.len() as f64;
        if loose {
            score *= 0.4;
        } else if n[2].abs() > 0.9 {
            score *= 0.6;
        }
        if score > best.map_or(0.0, |b| b.score) {
            best = Some(Place { p, n, u, v, h, score, loose });
        }
    }
    best
}

/// How well a block is seen: not behind anything, big and not too slanted
#[allow(clippy::too_many_arguments)]
fn seen(view: &View, p: V3, n: V3, u: V3, v: V3, w: f64, h: f64, rows: usize, loose: bool) -> f64 {
    const NX: usize = 11;
    const NY: usize = 6;
    let (vw, vh) = (view.w as f64, view.h as f64);
    if dot(n, sub(view.cam.at, p)) < 4.0 {
        return 0.0;
    }
    let mut at = [[(0.0, 0.0); NX]; NY];
    let (mut inside, mut ok) = (0, 0);
    let edge = EDGE * vh;
    for (y, row) in at.iter_mut().enumerate() {
        for (x, o) in row.iter_mut().enumerate() {
            let q = add(add(add(p, mul(u, (x as f64 / (NX - 1) as f64 - 0.5) * w)), mul(v, (y as f64 / (NY - 1) as f64 - 0.5) * h)), n);
            let (sx, sy, z) = view.cam.see(q, vw, vh);
            *o = (sx, sy);
            if z > 20.0 && sx > 0.012 * vw && sx < 0.988 * vw && sy > edge && sy < vh - edge {
                inside += 1;
                let d = view.z(sx as usize, sy as usize);
                let there = if loose { d > z || d >= FAR } else { (d - z).abs() < 9.0 + 0.03 * z };
                ok += (there && !view.covered(sx, sy)) as usize;
            }
        }
    }
    if inside < 20 {
        return 0.0;
    }
    let dist = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
    let tall: Vec<f64> = (0..NX).map(|x| dist(at[0][x], at[NY - 1][x])).collect();
    let (lo, hi) = tall.iter().fold((f64::MAX, 0f64), |(a, b), &t| (a.min(t), b.max(t)));
    let across = (0..NY).map(|y| dist(at[y][0], at[y][NX - 1])).sum::<f64>() / NY as f64;
    let middle = at.iter().flatten().map(|a| a.0).sum::<f64>() / (NX * NY) as f64;
    let size = (lo / vh * 7.6 / rows as f64).min(1.25) * (across / vw * 2.46).min(1.2);
    let part = ok as f64 / (NX * NY) as f64;
    part.powi(4) * size * (lo / hi.max(1.0)).powf(0.35) * (1.0 - 0.25 * ((middle - vw / 2.0) / (vw / 2.0)).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Depth of a room: a wall in front at 500 and the floor 64 below
    fn room(cam: &Cam, w: usize, h: usize) -> Vec<u8> {
        let f = cam.focal * w as f64;
        (0..w * h)
            .map(|i| {
                let (x, y) = (((i % w) as f64 + 0.5 - w as f64 / 2.0) / f, (h as f64 / 2.0 - (i / w) as f64 - 0.5) / f);
                let d = add(add(cam.fwd, mul(cam.right, x)), mul(cam.up, y));
                let wall = if d[0] > 1e-6 { (500.0 - cam.at[0]) / d[0] } else { f64::MAX };
                let floor = if d[2] < -1e-6 { -cam.at[2] / d[2] } else { f64::MAX };
                (wall.min(floor) / STEP).round().min(255.0) as u8
            })
            .collect()
    }

    #[test]
    fn words_find_the_wall() {
        let (w, h) = (640, 360);
        let cams: Vec<Cam> = (0..9).map(|i| Cam::new([i as f64 * 5.0, 0.0, 64.0, 0.0, 0.0, i as f64, 106.26])).collect();
        let depth: Vec<Vec<u8>> = cams.iter().map(|c| room(c, w, h)).collect();
        let views: Vec<View> = cams.iter().zip(&depth).enumerate().map(|(i, (c, d))| View { at: i as f64 * 0.2, cam: *c, depth: d, w, h, radar: false }).collect();
        let a = find(2.0, 2, &views, &[]).unwrap();
        assert!(!a.loose && (a.p[0] - 500.0).abs() < 12.0 && a.n[0] < -0.99, "{a:?}");
        // it's read from left to right: to the right on the picture is -y
        assert!(a.u[1] < -0.99 && a.v[2] > 0.99, "{a:?}");
        // the next one goes somewhere else
        let b = find(2.0, 2, &views, &[Taken { place: a, wide: 2.0, till: 9.0 }]).unwrap();
        let r = |v: &View, x: &Place| frame(v, x.p, x.u, x.v, x.h * 2.0, x.h).unwrap();
        assert!(views.iter().all(|v| { let (a, b) = (r(v, &a), r(v, &b)); a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1] }), "{b:?}");
    }
}
