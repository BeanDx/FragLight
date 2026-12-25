// One frame of one side made ready for the graphics card: every pixel becomes a small quad in the world, the slabs
// are completed behind the things that stand in front of them, borders are marked.
use crate::drift::{CELL, Shape};
use crate::io::{Frame, PIX, Replay, SKY_Z, Side, px};
use crate::seg::{Kind, Seg};
use glam::Vec3;
use rayon::prelude::*;
use std::ops::Range;

pub struct Prep {
    pub f: Frame,
    /// piece of every pixel
    lab: Vec<u16>,
    /// 1/depth at the corners of every pixel
    pub corners: Vec<[f32; 4]>,
    thin: Vec<bool>,
    /// planes of the flat pieces: 1/depth = x*u + y*v + z
    pub fit: Vec<[f32; 4]>,
    /// (packed pixel, piece) of the whole picture, piece after piece
    pub quads: Vec<[u32; 2]>,
    /// where each piece stands in `quads`
    pub parts: Vec<Range<usize>>,
    /// hidden pixels of the slabs: packed pixel, piece, colour
    pub fills: Vec<[u32; 4]>,
    /// middle of the weapon in view space
    pub weapon_c: Vec3,
    pub weapon: Shape,
}

/// piece numbers of the second side come after those of the first one
fn first(sid: u32, seg: &Seg) -> u32 {
    sid * seg.pieces.len() as u32
}

impl Prep {
    /// `need` = pieces of this side that are on the screen now (others need no completion)
    pub fn new(side: &Side, sid: u32, k: usize, seg: &Seg, rep: &Replay, need: &[bool]) -> Result<Prep, String> {
        let mut f = side.load(k)?;
        let lab = seg.label(k, &f, rep);
        // gaps that belong to the weapon lie at its depth
        let mut wz: Vec<f32> =
            (0..lab.len()).step_by(5).filter(|i| lab[*i] == seg.weapon && f.z[*i] < f.weapon_z).map(|i| f.z[i]).collect();
        if !wz.is_empty() {
            wz.sort_by(f32::total_cmp);
            let m = wz[wz.len() / 2];
            for i in 0..lab.len() {
                if lab[i] == seg.weapon && f.z[i] >= f.weapon_z {
                    f.z[i] = m
                }
            }
        }
        let (w, h) = (f.w, f.h);
        let iz: Vec<f32> = f.z.iter().map(|z| 1.0 / z).collect();
        let corners: Vec<[f32; 4]> = (0..w * h)
            .into_par_iter()
            .map(|i| {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let (z0, l0) = (iz[i], lab[i]);
                let c = |cx: i32, cy: i32| {
                    let (mut s, mut n) = (0.0, 0.0);
                    for (a, b) in [(cx - 1, cy - 1), (cx, cy - 1), (cx - 1, cy), (cx, cy)] {
                        if a < 0 || b < 0 || a >= w as i32 || b >= h as i32 {
                            continue;
                        }
                        let j = b as usize * w + a as usize;
                        if lab[j] == l0 && (iz[j] / z0 - 1.0).abs() < 0.08 {
                            s += iz[j];
                            n += 1.0
                        }
                    }
                    s / n
                };
                [c(x, y), c(x + 1, y), c(x + 1, y + 1), c(x, y + 1)]
            })
            .collect();
        let edge: Vec<bool> =
            (0..w * h).into_par_iter().map(|i| (i % w > 0 && lab[i - 1] != lab[i]) || (i >= w && lab[i - w] != lab[i])).collect();
        // the other side of the same line, used for pictures higher than 720
        let edge2: Vec<bool> = if h > 720 {
            (0..w * h)
                .into_par_iter()
                .map(|i| (i % w + 1 < w && lab[i + 1] != lab[i]) || (i + w < w * h && lab[i + w] != lab[i]))
                .collect()
        } else {
            vec![false; w * h]
        };
        let thin = thin(&lab, w, h);
        // 1/z = a*u + b*v + c for every flat piece, from the pixels seen now
        let np = seg.pieces.len();
        let uv = |i: usize| {
            (
                (((i % w) as f32 + 0.5) / w as f32 * 2.0 - 1.0) * f.cam.tx,
                (1.0 - ((i / w) as f32 + 0.5) / h as f32 * 2.0) * f.cam.ty,
            )
        };
        let mut acc = vec![[0f64; 10]; np];
        let mut wc = (Vec3::ZERO, 0.0f32);
        for i in (0..w * h).step_by(3) {
            let l = lab[i] as usize;
            let (u, v) = uv(i);
            if l == seg.weapon as usize {
                wc.0 += Vec3::new(u, v, 1.0) * f.z[i];
                wc.1 += 1.0;
                continue;
            }
            if seg.pieces[l].kind != Kind::Plane {
                continue;
            }
            let (u, v, z) = (u as f64, v as f64, iz[i] as f64);
            let a = &mut acc[l];
            for (q, x) in a.iter_mut().zip([u * u, u * v, u, v * v, v, 1.0, u * z, v * z, z, 0.0]) {
                *q += x
            }
        }
        let fit: Vec<[f32; 4]> = (0..np)
            .map(|p| {
                // the sky goes on behind the roofs
                if seg.pieces[p].kind == Kind::Sky {
                    return if sid == 0 { [0.0; 4] } else { [0.0, 0.0, 1.0 / SKY_Z, 1.0] };
                }
                let Some(leaf) = seg.pieces[p].leaf else { return [0.0; 4] };
                let (n, d) = seg.plane(leaf);
                let dd = d - n.dot(f.cam.pos);
                let plane = [n.dot(f.cam.right) / dd, n.dot(f.cam.up) / dd, n.dot(f.cam.fwd) / dd, 1.0];
                let a = &acc[p];
                if a[5] < 900.0 {
                    return plane;
                }
                let m = glam::DMat3::from_cols_array(&[a[0], a[1], a[2], a[1], a[3], a[4], a[2], a[4], a[5]]);
                if m.determinant().abs() < 1e-9 * a[5].powi(3) {
                    return plane;
                }
                let r = m.inverse() * glam::DVec3::new(a[6], a[7], a[8]);
                // the fit has to look like the surface, otherwise the known plane is safer
                let nf = (f.cam.fwd * r.z as f32 + f.cam.right * r.x as f32 + f.cam.up * r.y as f32).normalize_or_zero();
                if nf.dot(n).abs() < 0.9 {
                    return plane;
                }
                [r.x as f32, r.y as f32, r.z as f32, 1.0]
            })
            .collect();
        // hidden parts of the slabs
        let act: Vec<usize> = (0..np).filter(|p| need[*p] && fit[*p][3] > 0.0).collect();
        // (only as far around the visible part as they may go on, see `reach` below)
        let far = |p: usize| if seg.pieces[p].kind == Kind::Sky { px(h, 160) } else { px(h, 70) };
        let mut bb = vec![[usize::MAX, usize::MAX, 0, 0]; np];
        for y in 0..h {
            for x in 0..w {
                let b = &mut bb[lab[y * w + x] as usize];
                b[0] = b[0].min(x);
                b[1] = b[1].min(y);
                b[2] = b[2].max(x);
                b[3] = y
            }
        }
        for (p, b) in bb.iter_mut().enumerate() {
            if b[0] == usize::MAX {
                *b = [1, 1, 0, 0];
                continue;
            }
            let r = far(p) + 2;
            *b = [b[0].saturating_sub(r), b[1].saturating_sub(r), b[2] + r, b[3] + r]
        }
        let hid: Vec<(u32, u16)> = (0..h)
            .into_par_iter()
            .flat_map_iter(|y| {
                let mut out = vec![];
                let row: Vec<usize> = act.iter().copied().filter(|p| y >= bb[*p][1] && y <= bb[*p][3]).collect();
                if row.is_empty() {
                    return out;
                }
                for x in 0..w {
                    let i = y * w + x;
                    let (u, v) = uv(i);
                    for p in &row {
                        let p = *p;
                        if x < bb[p][0] || x > bb[p][2] {
                            continue;
                        }
                        if seg.pieces[p].kind == Kind::Sky {
                            if f.z[i] < SKY_Z
                                && lab[i] != seg.weapon
                                && seg.sky_at(f.cam.fwd + f.cam.right * u + f.cam.up * v) as usize == p
                            {
                                out.push((i as u32, p as u16))
                            }
                            continue;
                        }
                        if lab[i] as usize == p {
                            continue;
                        }
                        let q = &fit[p];
                        let z = q[0] * u + q[1] * v + q[2];
                        if z < 1.0 / 5000.0 {
                            continue;
                        }
                        let z = 1.0 / z;
                        if f.z[i] >= SKY_Z || f.z[i] > z * 0.985 - 1.5 || z < 20.0 {
                            continue;
                        }
                        let pos = f.cam.pos + (f.cam.fwd + f.cam.right * u + f.cam.up * v) * z;
                        if (pos - f.cam.pos).normalize().dot(seg.pieces[p].n).abs() > 0.13
                            && seg.covers(seg.pieces[p].leaf.unwrap(), pos)
                        {
                            out.push((i as u32, p as u16))
                        }
                    }
                }
                out
            })
            .collect();
        let mut by: Vec<Vec<u32>> = vec![vec![]; np];
        for (i, p) in hid {
            by[p as usize].push(i)
        }
        // only what continues the visible part, and not far from it
        act.par_iter()
            .map(|p| (*p, reach(&by[*p], &lab, *p as u16, w, h, far(*p))))
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|(p, v)| by[p] = v);
        // where it almost touches another surface only stripes of it get through: keep solid parts only
        act.par_iter()
            .filter(|p| seg.pieces[**p].kind != Kind::Sky)
            .map(|p| (*p, solid(&by[*p], &lab, *p as u16, w, h)))
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|(p, v)| by[p] = v);
        let base = first(sid, seg);
        let fills: Vec<[u32; 4]> = act
            .par_iter()
            .filter(|p| !by[**p].is_empty())
            .flat_map_iter(|p| {
                let col = inpaint(&f, &lab, *p as u16, &by[*p]);
                by[*p].iter().zip(col).map(|(i, c)| [*i | sid << 22, *p as u32 + base, c, 0]).collect::<Vec<_>>()
            })
            .collect();
        let mut n = vec![0usize; np + 1];
        for l in &lab {
            n[*l as usize + 1] += 1
        }
        for p in 0..np {
            n[p + 1] += n[p]
        }
        let parts: Vec<Range<usize>> = (0..np).map(|p| n[p]..n[p + 1]).collect();
        let mut quads = vec![[0u32; 2]; w * h];
        for (i, l) in lab.iter().enumerate() {
            let at = &mut n[*l as usize];
            quads[*at] = [
                i as u32 | sid << 22 | (edge[i] as u32) << 23 | (thin[i] as u32) << 24 | (edge2[i] as u32) << 25,
                *l as u32 + base,
            ];
            *at += 1;
        }
        let weapon_c = if wc.1 > 0.0 { wc.0 / wc.1 } else { Vec3::new(0.0, -3.0, 8.0) };
        Ok(Prep { corners, thin, fit, quads, parts, fills, weapon_c, weapon: shape(&f, &|i| lab[i] == seg.weapon), lab, f })
    }
    /// where the hidden pixels of the pieces stand in `fills`: (piece of this side, range)
    pub fn fill_parts(&self) -> Vec<(usize, Range<usize>)> {
        let mut out = vec![];
        let mut i = 0;
        let np = self.parts.len() as u32;
        while i < self.fills.len() {
            let p = self.fills[i][1];
            let e = i + self.fills[i..].partition_point(|q| q[1] == p);
            out.push(((p % np) as usize, i..e));
            i = e
        }
        out
    }
    /// silhouette edges of the pieces that move: (pixel, side, direction), piece
    pub fn sides(&self, sid: u32, moving: &[bool]) -> Vec<[u32; 2]> {
        let (w, h) = (self.f.w, self.f.h);
        // the hidden parts stand piece by piece, every piece sorted by pixel
        let part: std::collections::HashMap<u16, Range<usize>> =
            self.fill_parts().into_iter().filter(|q| moving[q.0]).map(|(p, r)| (p as u16, r)).collect();
        let inst0 = sid * self.parts.len() as u32;
        let full = |j: usize, l: u16| {
            part.get(&l).is_some_and(|r| self.fills[r.clone()].binary_search_by_key(&(j as u32), |q| q[0] & PIX).is_ok())
        };
        let all: Vec<[u32; 2]> = (0..w * h)
            .into_par_iter()
            .flat_map_iter(|i| {
                let l = self.lab[i];
                let (x, y) = (i % w, i / w);
                let full = &full;
                let ok = moving[l as usize] && !self.thin[i] && self.f.z[i] < SKY_Z;
                [(y > 0, i.wrapping_sub(w)), (x + 1 < w, i + 1), (y + 1 < h, i + w), (x > 0, i.wrapping_sub(1))]
                    .into_iter()
                    .enumerate()
                    .filter_map(move |(d, (c, j))| {
                        (ok && c && (self.lab[j] != l && !full(j, l)))
                            .then_some([i as u32 | sid << 22 | (d as u32) << 23, inst0 + l as u32])
                    })
            })
            .collect();
        // only unbroken edges: a torn one looks like a comb
        let mut m = vec![false; w * h];
        for q in &all {
            m[(q[0] & PIX) as usize] = true
        }
        all.into_par_iter()
            .filter(|q| {
                let p = (q[0] & PIX) as usize;
                let (x, y) = (p % w, p / w);
                let mut n = 0;
                let r = px(h, 6);
                for v in y.saturating_sub(r)..=(y + r).min(h - 1) {
                    for u in x.saturating_sub(r)..=(x + r).min(w - 1) {
                        n += m[v * w + u] as usize
                    }
                }
                n >= px(h, 11)
            })
            .collect()
    }
}

/// the weapon in cells of a few pixels; a cell belongs to it when most of its pixels do
pub fn shape(f: &Frame, own: &(dyn Fn(usize) -> bool + Sync)) -> Shape {
    let c = px(f.h, CELL);
    let (w, h) = (f.w / c, f.h / c);
    let cell = |i: usize| {
        let (mut sum, mut n) = (0.0, 0);
        for y in 0..c {
            for x in 0..c {
                let j = (i / w * c + y) * f.w + i % w * c + x;
                if own(j) {
                    sum += f.color[j * 4] as f32 * 0.3 + f.color[j * 4 + 1] as f32 * 0.6 + f.color[j * 4 + 2] as f32 * 0.1;
                    n += 1
                }
            }
        }
        (n * 2 > c * c).then(|| sum / n as f32)
    };
    Shape { w, h, cells: (0..w * h).into_par_iter().map(cell).collect() }
}

/// hidden pixels that can be reached from the visible part of the piece in `far` steps
fn reach(hid: &[u32], lab: &[u16], p: u16, w: usize, h: usize, far: usize) -> Vec<u32> {
    let mut m: std::collections::HashMap<u32, bool> = hid.iter().map(|i| (*i, false)).collect();
    let near = |i: u32| {
        let (x, y) = (i as usize % w, i as usize / w);
        [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w as u32)), (y + 1 < h, i + w as u32)]
    };
    let mut front: Vec<u32> = hid.iter().copied().filter(|i| near(*i).iter().any(|(c, j)| *c && lab[*j as usize] == p)).collect();
    for i in &front {
        m.insert(*i, true);
    }
    let mut out = vec![];
    for _ in 0..far {
        let mut nx = vec![];
        for i in &front {
            for (c, j) in near(*i) {
                if c {
                    if let Some(v) = m.get_mut(&j) {
                        if !*v {
                            *v = true;
                            nx.push(j)
                        }
                    }
                }
            }
        }
        out.append(&mut front);
        front = nx;
        if front.is_empty() {
            break;
        }
    }
    out.append(&mut front);
    out.sort_unstable();
    out
}

/// the pixels of `hid` that lie in full square blocks of the piece (visible and hidden parts together)
fn solid(hid: &[u32], lab: &[u16], p: u16, w: usize, h: usize) -> Vec<u32> {
    if hid.is_empty() {
        return vec![];
    }
    let c = px(h, 7);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for i in hid {
        let (x, y) = (*i as usize % w, *i as usize / w);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y)
    }
    let (x0, y0, x1, y1) = (x0.saturating_sub(c), y0.saturating_sub(c), (x1 + c).min(w - 1), (y1 + c).min(h - 1));
    let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut sq = vec![0u16; bw * bh];
    for i in hid {
        sq[(*i as usize / w - y0) * bw + *i as usize % w - x0] = 1
    }
    for y in 0..bh {
        for x in 0..bw {
            let i = y * bw + x;
            if sq[i] == 0 && lab[(y + y0) * w + x + x0] != p {
                continue;
            }
            sq[i] = if x > 0 && y > 0 { 1 + sq[i - 1].min(sq[i - bw]).min(sq[i - bw - 1]) } else { 1 }
        }
    }
    // a block ends in its lower right corner: mark its rows, then its columns
    let mut row = vec![false; bw * bh];
    for y in 0..bh {
        let mut n = 0;
        for x in (0..bw).rev() {
            if sq[y * bw + x] as usize >= c {
                n = c
            }
            if n > 0 {
                row[y * bw + x] = true;
                n -= 1
            }
        }
    }
    let mut ok = vec![false; bw * bh];
    for x in 0..bw {
        let mut n = 0;
        for y in (0..bh).rev() {
            if row[y * bw + x] {
                n = c
            }
            if n > 0 {
                ok[y * bw + x] = true;
                n -= 1
            }
        }
    }
    hid.iter().copied().filter(|i| ok[(*i as usize / w - y0) * bw + *i as usize % w - x0]).collect()
}

/// colours for the hidden pixels of one piece: push-pull over its own pixels at half size
fn inpaint(f: &Frame, lab: &[u16], p: u16, hid: &[u32]) -> Vec<u32> {
    let w = f.w;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    let mut grow = |i: usize| {
        let (x, y) = (i % w, i / w);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y)
    };
    for i in hid {
        grow(*i as usize)
    }
    let any = lab.iter().enumerate().filter(|q| *q.1 == p).fold(0, |n, q| {
        grow(q.0);
        n + 1
    });
    if any == 0 {
        return vec![0xff808080; hid.len()];
    }
    let (bw, bh) = ((x1 - x0) / 2 + 1, (y1 - y0) / 2 + 1);
    let mut lv = vec![(bw, bh, vec![[0f32; 4]; bw * bh])];
    // a pixel next to a foreign one can be mixed with it: skip those
    for y in y0..=y1 {
        for x in x0..=x1 {
            let i = y * w + x;
            if lab[i] != p {
                continue;
            }
            if x > 1
                && x + 2 < w
                && y > 1
                && y + 2 < f.h
                && (lab[i - 2] != p || lab[i + 2] != p || lab[i - 2 * w] != p || lab[i + 2 * w] != p)
            {
                let c = &mut lv[0].2[(y - y0) / 2 * bw + (x - x0) / 2];
                for j in 0..3 {
                    c[j] += f.color[i * 4 + j] as f32 * 0.02
                }
                c[3] += 0.02;
                continue;
            }
            let c = &mut lv[0].2[(y - y0) / 2 * bw + (x - x0) / 2];
            for j in 0..3 {
                c[j] += f.color[i * 4 + j] as f32
            }
            c[3] += 1.0
        }
    }
    for c in &mut lv[0].2 {
        if c[3] > 1.0 {
            let k = 1.0 / c[3];
            for v in c.iter_mut() {
                *v *= k
            }
        }
    }
    while lv.last().unwrap().0 > 1 || lv.last().unwrap().1 > 1 {
        let (a, b, s) = lv.last().unwrap();
        let (na, nb) = (a.div_ceil(2), b.div_ceil(2));
        let mut d = vec![[0f32; 4]; na * nb];
        for y in 0..*b {
            for x in 0..*a {
                for j in 0..4 {
                    d[y / 2 * na + x / 2][j] += s[y * a + x][j]
                }
            }
        }
        for c in &mut d {
            if c[3] > 1.0 {
                let k = 1.0 / c[3];
                for v in c.iter_mut() {
                    *v *= k
                }
            }
        }
        lv.push((na, nb, d));
    }
    for l in (0..lv.len() - 1).rev() {
        let (lo, hi) = lv.split_at_mut(l + 1);
        let (a, b, s) = &mut lo[l];
        let (na, nb, u) = &hi[0];
        for y in 0..*b {
            for x in 0..*a {
                let c = &mut s[y * *a + x];
                if c[3] >= 0.999 {
                    continue;
                }
                // smooth (bilinear) value of the coarser level
                let (fx, fy) = (((x as f32 - 0.5) / 2.0).max(0.0), ((y as f32 - 0.5) / 2.0).max(0.0));
                let (ix, iy) = (fx as usize, fy as usize);
                let (tx, ty) = (fx.fract(), fy.fract());
                let g = |a: usize, b: usize| u[b.min(nb - 1) * na + a.min(na - 1)];
                let mut q = [0f32; 4];
                for (v, k) in [
                    (g(ix, iy), (1. - tx) * (1. - ty)),
                    (g(ix + 1, iy), tx * (1. - ty)),
                    (g(ix, iy + 1), (1. - tx) * ty),
                    (g(ix + 1, iy + 1), tx * ty),
                ] {
                    for j in 0..4 {
                        q[j] += v[j] * k
                    }
                }
                if q[3] > 0.0 {
                    let k = (1.0 - c[3]) / q[3];
                    for j in 0..4 {
                        c[j] += q[j] * k
                    }
                }
            }
        }
    }
    let s = &lv[0].2;
    hid.iter()
        .map(|i| {
            let i = *i as usize;
            let c = s[(i / w - y0) / 2 * bw + (i % w - x0) / 2];
            let n = (i.wrapping_mul(2654435761) >> 13 & 7) as f32 - 3.5;
            let q = |v: f32| (v + n).clamp(0.0, 255.0) as u32;
            q(c[0]) | q(c[1]) << 8 | q(c[2]) << 16 | 0xff000000
        })
        .collect()
}

/// cables, railings and the like: pixels away from every 5x5 block of their own piece
fn thin(lab: &[u16], w: usize, h: usize) -> Vec<bool> {
    let c = px(h, 5);
    let (lo, hi) = (c / 2, c + c / 2 - 1);
    let mut sq = vec![1u8; w * h];
    for i in w..w * h {
        if i % w > 0 && lab[i - 1] == lab[i] && lab[i - w] == lab[i] && lab[i - w - 1] == lab[i] {
            sq[i] = (1 + sq[i - 1].min(sq[i - w]).min(sq[i - w - 1])).min(60)
        }
    }
    (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            !(y.saturating_sub(lo)..=(y + hi).min(h - 1)).any(|v| {
                (x.saturating_sub(lo)..=(x + hi).min(w - 1)).any(|u| sq[v * w + u] as usize >= c && lab[v * w + u] == lab[i])
            })
        })
        .collect()
}
