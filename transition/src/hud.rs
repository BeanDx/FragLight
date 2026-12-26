// The HUD: every group (radar, score, kill feed, health, ammo ...) is a flat plate that drops out and gets replaced.
// Groups are found in the alpha of the layer, whatever belongs to no group (dark gradients, names over players) fades over.
// hudlinear/ (rgb + how much of the background shows through, blended as linear light) goes before hudlayer/ (ordinary alpha);
// where the transition has not touched the picture yet, hud/ itself is shown.
use crate::blur::Exposure;
use crate::clock::Clock;
use crate::io::{px, read_rgba};
use crate::sched::ramp;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

const CROSS: u8 = 255; // around the crosshair: always there, changes sides at once
/// one thing of the HUD: left, top, right, bottom
struct Group {
    x: [f32; 4],
}
impl Group {
    fn c(&self) -> (f32, f32) {
        ((self.x[0] + self.x[2]) * 0.5, (self.x[1] + self.x[3]) * 0.5)
    }
}
/// a group of the old side and the one that takes its place
struct Plate {
    old: Option<usize>,
    new: Option<usize>,
    start: f32,
    top: bool,
}
/// where the HUD of a side comes from
#[derive(Clone)]
pub struct Src {
    clock: Arc<Clock>,
    layer: Option<PathBuf>,
    lin: bool,
    full: Option<PathBuf>,
}
/// one frame of it: the layer with ordinary alpha order (3 = opacity), colours as stored, and the finished picture
pub struct Pic {
    pub l: Vec<u8>,
    pub lin: bool,
    full: Option<Vec<u8>>,
    scope: Option<Vec<f32>>,
}
/// `lab` = group of every pixel, `switch` = when the crosshair changes sides, `scale` = duration of a piece compared
/// with the normal one, `squash` = how much narrower things are drawn because the picture is stretched afterwards
pub struct Hud {
    src: [Src; 2],
    w: usize,
    h: usize,
    lab: [Vec<u8>; 2],
    groups: [Vec<Group>; 2],
    plates: Vec<Plate>,
    switch: f32,
    total: f32,
    scale: f32,
    squash: f32,
    up: bool,
}

/// stored value -> linear light
static DEC: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    })
});
/// and back
fn enc(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8
}
/// premultiplied colour (0..1, linear light or as stored) and opacity over a pixel
#[inline]
fn lay(c: &mut [u8], q: [f32; 4], lin: bool) {
    for j in 0..3 {
        c[j] = if lin {
            enc(DEC[c[j] as usize] * (1.0 - q[3]) + q[j])
        } else {
            ((c[j] as f32 / 255.0 * (1.0 - q[3]) + q[j]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        }
    }
}

/// The black of a sniper scope lies over the whole picture and has the same shape for ever: opacity by the distance from the
/// middle plus the two lines of the cross. It is no plate, it stays a mask over everything.
struct Scope {
    ring: Vec<f32>,
    col: Vec<f32>,
    row: Vec<f32>,
    r: f32,
}
impl Scope {
    fn find(l: &[u8], w: usize, h: usize) -> Option<Scope> {
        let (cx, cy, u) = ((w as f32 - 1.0) * 0.5, (h as f32 - 1.0) * 0.5, h as f32 / 720.0);
        let r = |i: usize| ((i % w) as f32 - cx).hypot((i / w) as f32 - cy);
        // both sides of the picture in the middle of its height are solid black, the middle is not
        let (mut black, mut n) = (0, 0);
        for y in (h / 3..h * 2 / 3).step_by(4) {
            for x in (0..w).step_by(4) {
                let i = y * w + x;
                if r(i) > 340.0 * u {
                    let q = &l[i * 4..i * 4 + 4];
                    n += 1;
                    black += (q[3] > 250 && q[0].max(q[1]).max(q[2]) < 12) as usize
                }
            }
        }
        if n == 0 || black * 10 < n * 6 {
            return None;
        }
        let med = |n: &[u32; 256]| {
            let t: u32 = n.iter().sum();
            let mut c = 0;
            for (v, k) in n.iter().enumerate() {
                c += k;
                if c * 2 >= t.max(1) {
                    return v as f32 / 255.0;
                }
            }
            0.0
        };
        let mut ring = vec![[0u32; 256]; (w + h) / 2 + 2];
        for i in 0..w * h {
            ring[r(i) as usize][l[i * 4 + 3] as usize] += 1
        }
        let mut ring: Vec<f32> = ring.iter().map(med).collect();
        if ring[(60.0 * u) as usize] > 0.6 {
            return None;
        }
        // (the crosshair in the middle is no part of the ring)
        let c0 = (60.0 * u) as usize;
        let v0 = ring[c0];
        ring[..c0].fill(v0);
        let edge = ring.iter().position(|v| *v > 0.98).unwrap_or(ring.len());
        for v in &mut ring[edge..] {
            *v = 1.0
        }
        let open = ring.iter().position(|v| *v > 0.6).unwrap_or(edge) as f32;
        // the lines: what is darker than the ring along them, between the crosshair and the rim
        let (a, b) = ((90.0 * u) as usize, (200.0 * u) as usize);
        let line = |hor: bool| -> Vec<f32> {
            let m = (if hor { h } else { w }) as f32 * 0.5;
            (0..if hor { h } else { w })
                .map(|c| {
                    if (c as f32 + 0.5 - m).abs() > 40.0 * u {
                        return 0.0;
                    }
                    let mut n = [0u32; 256];
                    for d in a..b {
                        for s in [-1.0f32, 1.0] {
                            let o = ((if hor { cx } else { cy }) + s * d as f32) as usize;
                            let i = if hor { c * w + o } else { o * w + c };
                            let v = l[i * 4 + 3] as f32 / 255.0 - ring[r(i) as usize];
                            n[(v.max(0.0) * 255.0) as usize] += 1
                        }
                    }
                    med(&n)
                })
                .collect()
        };
        Some(Scope { col: line(false), row: line(true), ring, r: open / h as f32 })
    }
    fn at(&self, x: usize, y: usize, w: usize, h: usize) -> f32 {
        let r = (x as f32 - (w as f32 - 1.0) * 0.5).hypot(y as f32 - (h as f32 - 1.0) * 0.5);
        let k = r as usize;
        let f = r - k as f32;
        let a = self.ring[k] * (1.0 - f) + self.ring[(k + 1).min(self.ring.len() - 1)] * f;
        (a + self.col[x].max(self.row[y])).min(1.0)
    }
    fn map(&self, w: usize, h: usize) -> Vec<f32> {
        (0..w * h).into_par_iter().map(|i| self.at(i % w, i / w, w, h)).collect()
    }
}

pub fn source(side: &Path, clock: Arc<Clock>) -> Src {
    let d = |n: &str| Some(side.join(n)).filter(|d| d.is_dir());
    let (a, b) = (d("hudlinear"), d("hudlayer"));
    let any = a.is_some() || b.is_some();
    Src { clock, lin: a.is_some(), layer: a.or(b), full: if any { d("hud") } else { None } }
}
impl Src {
    pub fn any(&self) -> bool {
        self.layer.is_some()
    }
    /// file of a frame of the video
    fn name(&self, d: &Path, k: usize) -> PathBuf {
        d.join(format!("{:05}.png", self.clock.frame(k)))
    }
    /// files needed for a frame: inside of the transition the layers, outside of it only the finished picture
    pub fn files(&self, side: &Path, k: usize, inside: bool) -> Vec<PathBuf> {
        let color = self.name(&side.join("color"), k);
        let layer = self.layer.as_ref().map(|l| self.name(l, k));
        if inside {
            return [color, self.name(&side.join("depth"), k)].into_iter().chain(layer).collect();
        }
        match &self.full {
            Some(f) => vec![self.name(f, k)],
            None => std::iter::once(color).chain(layer).collect(),
        }
    }
    /// a frame outside of the transition as the player sees it
    pub fn outside(&self, side: &Path, k: usize, w: usize, h: usize) -> Result<Vec<u8>, String> {
        if let Some(f) = &self.full {
            return read_rgba(&self.name(f, k), w, h);
        }
        let mut c = read_rgba(&self.name(&side.join("color"), k), w, h)?;
        if self.any() {
            self.load(k, w, h, false)?.finish(&mut c)
        }
        Ok(c)
    }
    pub fn layer_file(&self, k: usize) -> Option<PathBuf> {
        self.layer.as_ref().map(|l| self.name(l, k))
    }
    fn layer(&self, k: usize, w: usize, h: usize) -> Result<Vec<u8>, String> {
        let Some(d) = &self.layer else { return Ok(vec![0; w * h * 4]) };
        let mut l = read_rgba(&self.name(d, k), w, h)?;
        if self.lin {
            l.chunks_exact_mut(4).for_each(|p| p[3] = 255 - p[3])
        }
        Ok(l)
    }
    /// radius of the opening of the scope in picture heights, if the player looks through one
    pub fn scope(&self, k: usize, w: usize, h: usize) -> Result<Option<f32>, String> {
        if !self.any() {
            return Ok(None);
        }
        Ok(Scope::find(&self.layer(k, w, h)?, w, h).map(|s| s.r))
    }
    /// `full`: also the finished picture, if there is one
    pub fn load(&self, k: usize, w: usize, h: usize, full: bool) -> Result<Pic, String> {
        let done = self.full.as_ref().map(|d| self.name(d, k)).filter(|p| full && p.exists());
        let (l, full) = rayon::join(|| self.layer(k, w, h), || done.map(|p| read_rgba(&p, w, h)).transpose());
        let l = l?;
        let scope = if self.any() { Scope::find(&l, w, h).map(|s| s.map(w, h)) } else { None };
        Ok(Pic { l, lin: self.lin, full: full?, scope })
    }
}
impl Pic {
    /// the pixel as premultiplied colour and opacity
    #[inline]
    fn at(&self, i: usize) -> [f32; 4] {
        let q = &self.l[i * 4..i * 4 + 4];
        let a = q[3] as f32 / 255.0;
        if self.lin {
            [DEC[q[0] as usize], DEC[q[1] as usize], DEC[q[2] as usize], a]
        } else {
            [q[0] as f32 / 255.0 * a, q[1] as f32 / 255.0 * a, q[2] as f32 / 255.0 * a, a]
        }
    }
    #[inline]
    fn empty(&self, i: usize) -> bool {
        let q = &self.l[i * 4..i * 4 + 4];
        q[3] == 0 && (!self.lin || q[0] | q[1] | q[2] == 0)
    }
    /// The HUD without the black of a scope as colour times opacity, the opacity of the scope, and whether the colours are mixed as light
    pub fn apart(self) -> (Vec<u8>, Vec<u8>, bool) {
        let mut l = self.l;
        let black = self.scope.unwrap_or_else(|| vec![0.0; l.len() / 4]);
        l.par_chunks_exact_mut(4).zip(&black).for_each(|(p, s)| {
            let a = p[3] as f32 / 255.0;
            if !self.lin {
                for j in 0..3 {
                    p[j] = (p[j] as f32 * a + 0.5) as u8
                }
            }
            if *s > 0.0 {
                p[3] = ((1.0 - (1.0 - a) / (1.0 - s).max(0.02)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            }
        });
        (l, black.into_iter().map(|s| (s * 255.0 + 0.5) as u8).collect(), self.lin)
    }
    /// the finished picture out of the clean one
    fn finish(&self, c: &mut [u8]) {
        c.par_chunks_exact_mut(4).enumerate().for_each(|(i, c)| {
            if !self.empty(i) {
                lay(c, self.at(i), self.lin)
            }
        })
    }
}

/// clearly more opaque than the emptier part of its row or with a colour of its own (glowing text has hardly any opacity), and not a lonely speck
fn mask(l: &[u8], lin: bool, w: usize, h: usize) -> Vec<bool> {
    let r = px(h, 2);
    let mut sum = vec![0u32; (w + 1) * (h + 1)];
    let mut hot = vec![false; w * h];
    let scope = Scope::find(l, w, h).map(|s| s.map(w, h));
    for y in 0..h {
        let mut n = [0u32; 256];
        for x in 0..w {
            n[l[(y * w + x) * 4 + 3] as usize] += 1
        }
        let (mut m, mut s) = (0, n[0]);
        while s < w as u32 / 4 {
            m += 1;
            s += n[m]
        }
        let mut row = 0;
        for x in 0..w {
            let i = y * w + x;
            let q = &l[i * 4..i * 4 + 4];
            let c = q[0].max(q[1]).max(q[2]) as usize * if lin { 255 } else { q[3] as usize } / 255;
            if let Some(s) = &scope {
                let m = s[i];
                hot[i] = if m > 0.98 {
                    c > 14
                } else {
                    c > 50 || (q[3] as f32 / 255.0 > m + 0.16 && 1.0 - q[3] as f32 / 255.0 <= (1.0 - m) * 0.8)
                };
                row += hot[i] as u32;
                sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row;
                continue;
            }
            hot[i] = (255 - q[3] as usize <= (255 - m) * 86 / 100 && m < 250) || c > 50;
            row += hot[i] as u32;
            sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row
        }
    }
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            if !hot[i] {
                return false;
            }
            let (x0, y0, x1, y1) = (x.saturating_sub(r), y.saturating_sub(r), (x + r + 1).min(w), (y + r + 1).min(h));
            let g = |x: usize, y: usize| sum[y * (w + 1) + x];
            (g(x1, y1) + g(x0, y0) - g(x0, y1) - g(x1, y0)) as f32 >= 0.28 * ((x1 - x0) * (y1 - y0)) as f32
        })
        .collect()
}

/// groups of one side out of the frames in which it is on the screen
fn find(src: &Src, ks: &[usize], fw: usize, fh: usize) -> Result<(Vec<Group>, Vec<u8>), String> {
    let (w, h) = if fh > 720 { ((fw as f32 * 720.0 / fh as f32).round() as usize, 720) } else { (fw, fh) };
    let get = |k: usize| {
        let mut l = src.layer(k, fw, fh)?;
        if h == fh {
            return Ok(l);
        }
        // averages need colour times opacity
        if !src.lin {
            l.par_chunks_exact_mut(4).for_each(|p| {
                for j in 0..3 {
                    p[j] = (p[j] as u32 * p[3] as u32 / 255) as u8
                }
            })
        }
        let mut l = crate::io::shrink(&l, fw, fh, w, h);
        if !src.lin {
            l.par_chunks_exact_mut(4).for_each(|p| {
                for j in 0..3 {
                    p[j] = (p[j] as u32 * 255 / p[3].max(1) as u32).min(255) as u8
                }
            })
        }
        Ok(l)
    };
    let (g, lab) = find_in(src, ks, w, h, get)?;
    if h == fh {
        return Ok((g, lab));
    }
    let k = fh as f32 / h as f32;
    let from = |i: usize| ((2 * (i / fw) + 1) * h / (2 * fh)) * w + (2 * (i % fw) + 1) * w / (2 * fw);
    Ok((
        g.into_iter().map(|g| Group { x: g.x.map(|v| v * k) }).collect(),
        (0..fw * fh).into_par_iter().map(|i| lab[from(i)]).collect(),
    ))
}
fn find_in(
    src: &Src,
    ks: &[usize],
    w: usize,
    h: usize,
    get: impl Fn(usize) -> Result<Vec<u8>, String> + Sync,
) -> Result<(Vec<Group>, Vec<u8>), String> {
    let mut lab = vec![0u8; w * h];
    let u = h as f32 / 720.0;
    let near = |x: f32, y: f32| (x - w as f32 / 2.0).hypot(y - h as f32 / 2.0) < 0.07 * h as f32;
    for i in 0..w * h {
        if near((i % w) as f32, (i / w) as f32) {
            lab[i] = CROSS
        }
    }
    if !src.any() {
        return Ok((vec![], lab));
    }
    let none = || vec![0u16; w * h];
    let n = ks
        .par_iter()
        .try_fold(none, |mut n, k| {
            for (a, b) in n.iter_mut().zip(mask(&get(*k)?, src.lin, w, h)) {
                *a += b as u16
            }
            Ok::<_, String>(n)
        })
        .try_reduce(none, |mut a, b| {
            for (a, b) in a.iter_mut().zip(b) {
                *a += b
            }
            Ok(a)
        })?;
    let core: Vec<bool> = (0..w * h).map(|i| lab[i] != CROSS && n[i] as f32 >= 0.3 * ks.len() as f32).collect();
    // letters and pictures close to each other are one thing
    let (rx, ry) = (px(h, 7), px(h, 5));
    let mut fat = vec![false; w * h];
    for i in 0..w * h {
        if core[i] {
            let (x, y) = (i % w, i / w);
            for v in y.saturating_sub(ry)..=(y + ry).min(h - 1) {
                fat[v * w + x.saturating_sub(rx)..=v * w + (x + rx).min(w - 1)].fill(true)
            }
        }
    }
    let mut comp = vec![0u16; w * h];
    let mut g: Vec<(Vec<u16>, [f32; 4], f32)> = vec![];
    let mut st = vec![];
    for s in 0..w * h {
        if !fat[s] || comp[s] > 0 {
            continue;
        }
        let id = g.len() as u16 + 1;
        comp[s] = id;
        st.push(s);
        let (mut b, mut n) = ([1e9f32, 1e9, 0.0, 0.0], 0.0);
        while let Some(i) = st.pop() {
            let (x, y) = (i % w, i / w);
            if core[i] {
                n += 1.0;
                b = [b[0].min(x as f32), b[1].min(y as f32), b[2].max(x as f32 + 1.0), b[3].max(y as f32 + 1.0)]
            }
            for (c, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                if c && fat[j] && comp[j] == 0 {
                    comp[j] = id;
                    st.push(j)
                }
            }
        }
        g.push((if n >= 40.0 * u * u { vec![id] } else { vec![] }, b, n));
    }
    // the bar at the top is symmetric; what reaches past its mirrored edge or hangs below its right half is the kill feed next to it
    let mid = w as f32 / 2.0;
    let bar = |b: &[f32; 4]| {
        b[1] < 0.14 * h as f32 && b[3] < 0.4 * h as f32 && b[0] > 0.1 * w as f32 && b[0] < mid - 0.05 * w as f32 && b[2] > mid
    };
    for c in 0..g.len() {
        let b = g[c].1;
        if g[c].0.is_empty() || !bar(&b) || b[2] <= 2.0 * mid - b[0] + 0.06 * w as f32 {
            continue;
        }
        let (id, edge) = (c as u16 + 1, 2.0 * mid - b[0] + 3.0 * u);
        let mine = |i: usize| core[i] && comp[i] == id;
        let low = (0..w * h).filter(|i| mine(*i) && ((i % w) as f32) < mid).map(|i| i / w).max().unwrap_or(0);
        // below the bar a row of the feed may reach further left, as long as it is connected (the glow under a player is not)
        let from: Vec<f32> = (0..h)
            .map(|y| {
                let mut x0 = edge;
                if y > low {
                    for x in (mid as usize + 1..=edge as usize).rev() {
                        if mine(y * w + x) {
                            x0 = x as f32 - 0.5
                        } else if x0 - x as f32 > 40.0 * u {
                            break;
                        }
                    }
                }
                x0
            })
            .collect();
        let feed = |i: usize| (i % w) as f32 > from[i / w];
        let mut part = [([1e9f32, 1e9, 0.0, 0.0], 0.0f32); 2];
        for i in 0..w * h {
            if mine(i) {
                let (q, x, y) = (&mut part[feed(i) as usize], (i % w) as f32, (i / w) as f32);
                q.1 += 1.0;
                q.0 = [q.0[0].min(x), q.0[1].min(y), q.0[2].max(x + 1.0), q.0[3].max(y + 1.0)]
            }
        }
        if part.iter().any(|p| p.1 < 40.0 * u * u) {
            continue;
        }
        let new = g.len() as u16 + 1;
        for i in 0..w * h {
            if comp[i] == id && feed(i) {
                comp[i] = new
            }
        }
        g[c] = (vec![id], part[0].0, part[0].1);
        g.push((vec![new], part[1].0, part[1].1));
    }
    g.retain(|g| !g.0.is_empty());
    // a small part goes with its neighbour (an icon with its number, the name of the place with the radar)
    let box_area = |b: &[f32; 4]| (b[2] - b[0]) * (b[3] - b[1]);
    let small = 0.006 * (w * h) as f32;
    loop {
        let mut best = (26.0 * u, 0, 0);
        for i in 0..g.len() {
            for j in 0..i {
                let (a, b) = (&g[i].1, &g[j].1);
                if box_area(a).min(box_area(b)) > small
                    || [(a, b), (b, a)].iter().any(|(p, q)| bar(p) && q[0] > mid && q[2] > 2.0 * mid - p[0] + 0.06 * w as f32)
                {
                    continue;
                }
                let d = (a[0].max(b[0]) - a[2].min(b[2])).max(0.0).hypot((a[1].max(b[1]) - a[3].min(b[3])).max(0.0));
                if d < best.0 {
                    best = (d, i, j)
                }
            }
        }
        if best.1 == best.2 {
            break;
        }
        let a = g.remove(best.1);
        let b = &mut g[best.2];
        b.0.extend(a.0);
        b.1 = [b.1[0].min(a.1[0]), b.1[1].min(a.1[1]), b.1[2].max(a.1[2]), b.1[3].max(a.1[3])];
        b.2 += a.2;
    }
    // names over team mates (in the middle of the picture) and small leftovers are no plates
    g.retain(|g| {
        box_area(&g.1) >= 1200.0 * u * u && g.1[0].min(g.1[1]).min(w as f32 - g.1[2]).min(h as f32 - g.1[3]) < 0.14 * h as f32
    });
    g.truncate(250);
    let mut to = vec![0u8; comp.iter().max().copied().unwrap_or(0) as usize + 1];
    for (i, g) in g.iter().enumerate() {
        for c in &g.0 {
            to[*c as usize] = i as u8 + 1
        }
    }
    for i in 0..w * h {
        if lab[i] != CROSS {
            lab[i] = to[comp[i] as usize]
        }
    }
    Ok((g.into_iter().map(|g| Group { x: g.1 }).collect(), lab))
}

/// what the plan of the HUD needs; `weapon` = when the weapon goes, `late` = when the last piece goes, `up` = from the
/// bottom to the top, `kills` in frames
pub struct Args<'a> {
    pub src: [Src; 2],
    pub w: usize,
    pub h: usize,
    pub start: usize,
    pub len: usize,
    pub scale: f32,
    pub weapon: f32,
    pub late: f32,
    pub up: bool,
    pub kills: &'a [(f32, usize)],
    pub squash: f32,
}
impl Hud {
    pub fn open(q: Args) -> Result<Option<Hud>, String> {
        let d = q.src;
        if d.iter().all(|d| !d.any()) {
            return Ok(None);
        }
        let fps = d[0].clock.fps;
        // some of the frames are enough
        let some = (fps / 30.0) as usize;
        let (w, h, total) = (q.w, q.h, q.len as f32 / fps);
        let e = q.start + q.len;
        let (ka, kb): (Vec<usize>, Vec<usize>) =
            ((q.start..q.start + q.len * 7 / 10).step_by(some).collect(), (q.start + q.len * 3 / 10..e).step_by(some).collect());
        let (a, b) = rayon::join(|| find(&d[0], &ka, w, h), || find(&d[1], &kb, w, h));
        let ((ga, la), (gb, lb)) = (a?, b?);
        // counterpart = the closest group of the other side in the same half of the picture
        let (fw, fh) = (w as f32, h as f32);
        let top = |g: &Group| g.c().1 < 0.42 * fh;
        let mut pairs: Vec<(f32, usize, usize)> = ga
            .iter()
            .enumerate()
            .flat_map(|(i, a)| {
                gb.iter()
                    .enumerate()
                    .filter(|(_, b)| top(a) == top(b))
                    .map(move |(j, b)| (((a.c().0 - b.c().0) / fw).hypot((a.c().1 - b.c().1) / fh), i, j))
            })
            .filter(|p| p.0 < 0.35)
            .collect();
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut ua, mut ub) = (vec![false; ga.len()], vec![false; gb.len()]);
        let mut pl = vec![];
        for (_, i, j) in pairs {
            if !ua[i] && !ub[j] {
                ua[i] = true;
                ub[j] = true;
                pl.push(Plate { old: Some(i), new: Some(j), start: 0.0, top: top(&ga[i]) })
            }
        }
        for i in 0..ga.len() {
            if !ua[i] {
                pl.push(Plate { old: Some(i), new: None, start: 0.0, top: top(&ga[i]) })
            }
        }
        for j in 0..gb.len() {
            if !ub[j] {
                pl.push(Plate { old: None, new: Some(j), start: 0.0, top: top(&gb[j]) })
            }
        }
        let at = |p: &Plate| p.old.map(|i| ga[i].c()).unwrap_or_else(|| gb[p.new.unwrap()].c());
        pl.sort_by(|a, b| b.top.cmp(&a.top).then(at(a).0.total_cmp(&at(b).0)));
        let (nf, mut i0, mut i1) = (pl.iter().filter(|p| p.top != q.up).count(), 0, 0);
        let last = total - 0.63 * q.scale;
        for i in 0..pl.len() {
            let x = at(&pl[i]).0 / fw;
            let p = &mut pl[i];
            if p.top != q.up {
                p.start = 0.08 + (0.14f32).min(0.5 / nf as f32) * i0 as f32;
                i0 += 1
            } else {
                p.start = (q.late - 0.24 + 0.05 * i1 as f32).min(q.late + 0.04);
                i1 += 1
            }
            // upper right: the line of a fresh kill has to be read first
            if p.top && x > 0.55 {
                for (k, _) in q.kills {
                    let k = (k - q.start as f32) / fps;
                    if k > -1.0 && k < p.start + 0.1 {
                        p.start = p.start.max(k + 0.45)
                    }
                }
            }
            p.start = p.start.min(last).max(0.0)
        }
        Ok(Some(Hud {
            src: d,
            w,
            h,
            lab: [la, lb],
            groups: [ga, gb],
            plates: pl,
            switch: q.weapon + 0.4 * q.scale,
            total,
            scale: q.scale,
            squash: q.squash,
            up: q.up,
        }))
    }
    /// `full`: with the finished pictures of the games, for places where nothing has changed yet
    pub fn load(&self, k: usize, full: bool) -> Result<[Pic; 2], String> {
        let (a, b) = rayon::join(|| self.src[0].load(k, self.w, self.h, full), || self.src[1].load(k, self.w, self.h, full));
        Ok([a?, b?])
    }
    /// the moving state of a side of a plate: None = lies still (true) or is not there (false)
    fn state(&self, p: &Plate, side: usize, x: f32) -> Result<bool, [f32; 5]> {
        // (offset in picture heights, angle, alpha, outline, flash)
        let s = (p.start * 977.0).sin();
        if side == 0 {
            if x <= 0.0 {
                return Ok(true);
            }
            if x >= 0.44 {
                return Ok(false);
            }
            let y = ((x - 0.16) / 0.27).clamp(0.0, 1.0);
            Err([
                (-0.010 * ramp(x, 0.05, 0.14) + 0.50 * y.powf(2.2)) * if self.up { -1.0 } else { 1.0 },
                0.10 * s * y.powf(1.5),
                1.0 - ramp(y, 0.55, 1.0),
                ramp(x, 0.0, 0.05),
                0.08 * ramp(x, 0.0, 0.05),
            ])
        } else {
            if x >= 0.62 {
                return Ok(true);
            }
            if x <= 0.31 {
                return Ok(false);
            }
            let u = ((x - 0.31) / 0.25).clamp(0.0, 1.0);
            let k = if u < 0.62 {
                let v = u / 0.62;
                1.0 - (1.0 - (1.0 - v).powi(3)) * 1.05
            } else {
                -0.05 * (1.0 - ramp((u - 0.62) / 0.38, 0.0, 1.0))
            };
            Err([
                if p.top && !self.up { -0.16 } else { 0.16 } * k,
                -0.05 * s * k.max(0.0),
                ramp(x, 0.31, 0.37),
                1.0 - ramp(x, 0.50, 0.62),
                0.25 * ramp(x, 0.43, 0.475) * (1.0 - ramp(x, 0.475, 0.62)),
            ])
        }
    }
    /// the shading behind the plates (from the pixels left and right of them in the row) and the plates without it
    fn split(&self, s: usize, p: &Pic) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
        let w = self.w;
        let mut g = vec![[0f32; 4]; w * self.h];
        let mut o = g.clone();
        if let Some(m) = &p.scope {
            // behind the plates there is the scope; on solid black only the colours tell where a plate is, dark gaps in it are closed
            let (h, r) = (self.h, px(self.h, 2) as i32);
            let plate = |i: usize| {
                let q = self.lab[s][i];
                q != 0 && q != CROSS
            };
            let lum: Vec<f32> = (0..w * h)
                .into_par_iter()
                .map(|i| {
                    if plate(i) {
                        let q = &p.l[i * 4..i * 4 + 4];
                        (q[0].max(q[1]).max(q[2]) as f32 / 255.0 * if p.lin { 1.0 } else { q[3] as f32 / 255.0 } * 2.2).min(1.0)
                    } else {
                        0.0
                    }
                })
                .collect();
            let near = |i: usize| {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let (mut m, mut n) = (0.0f32, 0.0);
                for b in -r..=r {
                    for a in -r..=r {
                        let (u, v) = (x + a, y + b);
                        if u >= 0 && v >= 0 && u < w as i32 && v < h as i32 {
                            m += lum[v as usize * w + u as usize];
                            n += 1.0
                        }
                    }
                }
                (m / n * 1.6).min(1.0)
            };
            g.par_iter_mut().zip(o.par_iter_mut()).enumerate().for_each(|(i, (g, o))| {
                if !plate(i) {
                    *g = p.at(i);
                    return;
                }
                let (c, a) = (p.at(i), m[i]);
                *g = [0.0, 0.0, 0.0, a];
                let t = ((1.0 - c[3]) / (1.0 - a).max(1e-3)).min(1.0);
                let real = 1.0 - t;
                let seen = lum[i].max(near(i));
                let k = ((a - 0.85) / 0.13).clamp(0.0, 1.0);
                *o = [c[0], c[1], c[2], (real * (1.0 - k) + seen * k).max(c[0].max(c[1]).max(c[2]))]
            });
            return (g, o);
        }
        g.par_chunks_exact_mut(w).zip(o.par_chunks_exact_mut(w)).enumerate().for_each(|(y, (g, o))| {
            let lab = &self.lab[s][y * w..(y + 1) * w];
            let plate = |x: usize| lab[x] != 0 && lab[x] != CROSS;
            let mut x = 0;
            while x < w {
                if !plate(x) {
                    g[x] = p.at(y * w + x);
                    x += 1;
                    continue;
                }
                let x0 = x;
                while x < w && plate(x) {
                    x += 1
                }
                let (a, b) = ((x0 > 0).then(|| p.at(y * w + x0 - 1)), (x < w).then(|| p.at(y * w + x)));
                let (a, b) = (a.or(b).unwrap_or([0.0; 4]), b.or(a).unwrap_or([0.0; 4]));
                for i in x0..x {
                    let k = (i + 1 - x0) as f32 / (x + 1 - x0) as f32;
                    let c = p.at(y * w + i);
                    let mut q: [f32; 4] = std::array::from_fn(|j| a[j] + (b[j] - a[j]) * k);
                    if q[3] > c[3] + 0.02 {
                        q = [0.0; 4]
                    } // a plate with a hole in the shading
                    let t = ((1.0 - c[3]) / (1.0 - q[3]).max(1e-3)).min(1.0);
                    g[i] = q;
                    o[i] = [(c[0] - q[0] * t).max(0.0), (c[1] - q[1] * t).max(0.0), (c[2] - q[2] * t).max(0.0), 1.0 - t]
                }
            }
        });
        (g, o)
    }
    /// lays the HUD of the moment `t` over the picture; `clean` = the pictures without HUD
    pub fn draw(&self, img: &mut [u8], clean: [&[u8]; 2], l: &[Pic; 2], t: f32, blur: &Exposure) {
        let (w, h) = (self.w, self.h);
        let u = h as f32 / 720.0;
        let rest = ramp(t / self.total, 0.35, 0.75); // everything without a plate
        // weight of every label on both sides
        let mut wt = [[1.0 - rest; 256], [rest; 256]];
        let on = t >= self.switch;
        wt[0][CROSS as usize] = !on as u32 as f32;
        wt[1][CROSS as usize] = on as u32 as f32;
        let mut mv: Vec<(usize, usize)> = vec![];
        // a plate that lies still during the whole exposure is a part of the picture
        let still = |p: &Plate, s: usize| -> Option<bool> {
            let at = |o: f32| self.state(p, s, (t + o - p.start) / self.scale).ok();
            let v = at(0.0)?;
            blur.ends().into_iter().all(|o| at(o) == Some(v)).then_some(v)
        };
        for s in [1, 0] {
            for (i, p) in self.plates.iter().enumerate() {
                let Some(g) = [p.old, p.new][s] else { continue };
                match still(p, s) {
                    Some(v) => wt[s][g + 1] = v as u32 as f32,
                    None => {
                        wt[s][g + 1] = 0.0;
                        mv.push((s, i))
                    }
                }
            }
        }
        let sp = [self.split(0, &l[0]), self.split(1, &l[1])];
        let scoped = l.iter().any(|l| l.scope.is_some());
        img.par_chunks_exact_mut(4).enumerate().for_each(|(i, c)| {
            let k: [(f32, f32); 2] = std::array::from_fn(|s| {
                let q = self.lab[s][i];
                let f = wt[s][q as usize];
                if q == 0 || q == CROSS { (f, 0.0) } else { (wt[s][0], f) }
            }); // shading, plate
            // nothing has changed here yet, or everything has: the game's own picture
            for s in 0..2 {
                if let Some(f) = &l[s].full {
                    let q = self.lab[s][i];
                    let mine = l[s].empty(i) || (k[s].0 >= 1.0 && (q == 0 || q == CROSS || k[s].1 >= 1.0));
                    let other = l[1 - s].empty(i) || (k[1 - s].0 <= 0.0 && k[1 - s].1 <= 0.0);
                    if mine && other && (s == 1) == (t > self.total * 0.5) && c[..3] == clean[s][i * 4..i * 4 + 3] {
                        c[..3].copy_from_slice(&f[i * 4..i * 4 + 3]);
                        return;
                    }
                }
            }
            if scoped {
                // one scope turns into the other one: the black never gets thinner on the way
                let base = |s: usize| -> [u8; 3] {
                    let mut b = [c[0], c[1], c[2]];
                    let q = self.lab[s][i];
                    let p = q != 0 && q != CROSS;
                    lay(&mut b, if p { sp[s].0[i] } else { l[s].at(i) }, l[s].lin);
                    b
                };
                let (a, b) = (if rest < 1.0 { base(0) } else { [0; 3] }, if rest > 0.0 { base(1) } else { [0; 3] });
                for j in 0..3 {
                    c[j] = (a[j] as f32 * (1.0 - rest) + b[j] as f32 * rest + 0.5) as u8
                }
                for s in 0..2 {
                    let q = self.lab[s][i];
                    if q != 0 && q != CROSS && wt[s][q as usize] > 0.0 {
                        lay(c, sp[s].1[i], l[s].lin)
                    }
                }
                return;
            }
            for s in 0..2 {
                if l[s].empty(i) {
                    continue;
                }
                let plate = self.lab[s][i] != 0 && self.lab[s][i] != CROSS;
                if k[s].0 >= 1.0 && (!plate || k[s].1 >= 1.0) {
                    lay(c, l[s].at(i), l[s].lin);
                    continue;
                }
                for (q, k) in [(sp[s].0[i], k[s].0), (sp[s].1[i], k[s].1)] {
                    if k > 0.0 && q != [0.0; 4] {
                        lay(c, q.map(|v| v * k), l[s].lin)
                    }
                }
            }
        });
        for (s, i) in mv {
            let p = &self.plates[i];
            let gi = [p.old, p.new][s].unwrap();
            let g = &self.groups[s][gi];
            let (cx, cy) = g.c();
            let sx = self.squash;
            let at = |o: f32| match self.state(p, s, (t + o - p.start) / self.scale) {
                Err(v) => v,
                Ok(true) => [0.0, 0.0, 1.0, 0.0, 0.0],
                Ok(false) => [0.0; 5],
            };
            // so many moments that the copies of the plate melt together; the outline has a short exposure of its own
            let way: f32 = blur.ends().iter().map(|o| (at(*o)[0] - at(0.0)[0]).abs() * 720.0).sum();
            let st: Vec<[f32; 5]> = blur.moments(blur.count(way / 1.5, 12, 80)).into_iter().map(at).collect();
            let sharp: Vec<[f32; 5]> =
                if blur.on() { blur.off().moments(12).into_iter().map(at).collect() } else { vec![] };
            let pad = 6.0 * u;
            let (hx, hy) = ((g.x[2] - g.x[0]) * 0.5 / sx + pad, (g.x[3] - g.x[1]) * 0.5 + pad);
            let r = hx.hypot(hy) + 4.0 * u;
            let (lo, hi) = st.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v[0]), a.1.max(v[0])));
            let hh = (hy + hx * 0.12 + 12.0 * u).min(r);
            let (y0, y1) = (
                ((cy + lo * h as f32 - hh).floor().max(0.0)) as usize,
                ((cy + hi * h as f32 + hh).ceil().clamp(0.0, h as f32)) as usize,
            );
            let (x0, x1) = (((cx - r * sx).floor().max(0.0)) as usize, ((cx + r * sx).ceil().clamp(0.0, w as f32)) as usize);
            if y0 >= y1 {
                continue;
            }
            let (lab, src, id, lin) = (&self.lab[s], &sp[s].1, gi as u8 + 1, l[s].lin);
            let col = |c: [u8; 3]| c.map(|v| if lin { DEC[v as usize] } else { v as f32 / 255.0 });
            let (glass, orange, ga) = (col([30, 31, 34]), col([255, 143, 31]), if lin { 0.54 } else { 0.30 });
            // colour times alpha of the plate's own pixels
            let tex = |x: i32, y: i32| -> [f32; 4] {
                if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                    return [0.0; 4];
                }
                let i = y as usize * w + x as usize;
                if lab[i] != id {
                    return [0.0; 4];
                }
                src[i]
            };
            // where a pixel lies on the plate at one of the moments, and how far from its border
            let on = |v: &[f32; 5], x: usize, y: usize| -> Option<(f32, f32, f32)> {
                if v[2] <= 0.0 {
                    return None;
                }
                let (sn, cs) = v[1].sin_cos();
                let (dx, dy) = ((x as f32 + 0.5 - cx) / sx, y as f32 + 0.5 - cy - v[0] * h as f32);
                let (qx, qy) = (dx * cs + dy * sn, dy * cs - dx * sn);
                let e = (qx.abs() - hx).max(qy.abs() - hy);
                (e <= 2.0 * u).then_some((qx, qy, e))
            };
            let line = |c: &mut [f32; 4], v: &[f32; 5], e: f32| {
                let ln = v[3] * 0.95 * (0.65 * u + 0.5 - (e + 0.65 * u).abs()).clamp(0.0, 1.0);
                for j in 0..3 {
                    c[j] = c[j] * (1.0 - ln) + orange[j] * ln
                }
                c[3] = c[3] * (1.0 - ln) + ln
            };
            let n = st.len() as f32;
            img.par_chunks_exact_mut(w * 4).enumerate().skip(y0).take(y1 - y0).for_each(|(y, row)| {
                for x in x0..x1 {
                    let mut o = [0f32; 4];
                    for v in &st {
                        let Some((qx, qy, e)) = on(v, x, y) else { continue };
                        let (fx, fy) = (cx + qx * sx - 0.5, cy + qy - 0.5);
                        let (ix, iy) = (fx.floor(), fy.floor());
                        let (tx, ty) = (fx - ix, fy - iy);
                        let (ix, iy) = (ix as i32, iy as i32);
                        let mut c = [0f32; 4];
                        for (a, b, k) in
                            [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)]
                        {
                            if k > 0.0 {
                                let q = tex(ix + a, iy + b);
                                for j in 0..4 {
                                    c[j] += q[j] * k
                                }
                            }
                        }
                        for j in 0..3 {
                            c[j] += (c[3] - c[j] * 0.4).max(0.0) * v[4] * if lin { 0.6 } else { 1.0 }
                        }
                        // dark glass under it, the outline over it
                        let gl = ga * v[3] * (0.5 - e).clamp(0.0, 1.0) * (1.0 - c[3]);
                        for j in 0..3 {
                            c[j] += glass[j] * gl
                        }
                        c[3] += gl;
                        if sharp.is_empty() {
                            line(&mut c, v, e)
                        }
                        for j in 0..4 {
                            o[j] += c[j] * v[2] / n
                        }
                    }
                    let mut over = [0f32; 4];
                    for v in &sharp {
                        if let Some((_, _, e)) = on(v, x, y) {
                            let mut c = [0f32; 4];
                            line(&mut c, v, e);
                            for j in 0..4 {
                                over[j] += c[j] * v[2] / sharp.len() as f32
                            }
                        }
                    }
                    for j in 0..4 {
                        o[j] = o[j] * (1.0 - over[3]) + over[j]
                    }
                    if o != [0.0; 4] {
                        lay(&mut row[x * 4..x * 4 + 4], o, lin)
                    }
                }
            });
        }
    }
}
