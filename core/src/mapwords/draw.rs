// Letters painted on the walls of the recording and the word over the whole screen on a kill
use super::layout::{HIT, Row};
use super::place::{Cam, FAR, Place, STEP};
use crate::cinecam::{V3, add, dot, mul, sub};
use std::sync::OnceLock;

/// Size of a letter's picture; smaller ones are made from it
const PX: f32 = 300.0;
/// Between rows, in the same units
const GAP: f32 = 34.0;
/// Squares of a block that know which letters are in them
const CELL: f32 = 40.0;

pub fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A picture with 0..1 colors
pub struct Pic {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 3]>,
}

pub fn lum(c: &[f32; 3]) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

impl Pic {
    /// Planar 4:2:0 with the usual video range. Converted back it's the same to a rounding.
    pub fn from_yuv(b: &[u8], w: usize, h: usize) -> Pic {
        let (cw, y0) = (w / 2, w * h);
        let (us, vs) = (&b[y0..y0 + cw * (h / 2)], &b[y0 + cw * (h / 2)..]);
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let c = (y / 2) * cw + x / 2;
                let (l, u, v) = ((b[y * w + x] as f32 - 16.0) / 219.0, (us[c] as f32 - 128.0) / 224.0, (vs[c] as f32 - 128.0) / 224.0);
                px.push([l + 1.402 * v, l - 0.344_14 * u - 0.714_14 * v, l + 1.772 * u]);
            }
        }
        Pic { w, h, px }
    }

    pub fn to_yuv(&self, out: &mut [u8]) {
        let (w, h) = (self.w, self.h);
        let (ys, rest) = out.split_at_mut(w * h);
        let (us, vs) = rest.split_at_mut((w / 2) * (h / 2));
        let byte = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u8;
        for (o, c) in ys.iter_mut().zip(&self.px) {
            *o = byte(16.0 + 219.0 * lum(c));
        }
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                let i = y * 2 * w + x * 2;
                let (mut u, mut v) = (0.0, 0.0);
                for c in [&self.px[i], &self.px[i + 1], &self.px[i + w], &self.px[i + w + 1]] {
                    let l = lum(c);
                    u += c[2] - l;
                    v += c[0] - l;
                }
                us[y * (w / 2) + x] = byte(128.0 + 224.0 * u / 4.0 / 1.772);
                vs[y * (w / 2) + x] = byte(128.0 + 224.0 * v / 4.0 / 1.402);
            }
        }
    }
}

/// A gray map 8 times smaller, blurred, read back smoothly
pub struct Soft {
    w: usize,
    h: usize,
    a: Vec<f32>,
}

const SMALL: usize = 8;

impl Soft {
    fn of(w: usize, h: usize, blur: usize, get: impl Fn(usize, usize) -> f32) -> Soft {
        let (sw, sh) = (w.div_ceil(SMALL), h.div_ceil(SMALL));
        let mut a = vec![0f32; sw * sh];
        for y in 0..sh {
            for x in 0..sw {
                let mut s = 0.0;
                for (dx, dy) in [(1, 1), (5, 2), (2, 5), (6, 6)] {
                    s += get((x * SMALL + dx).min(w - 1), (y * SMALL + dy).min(h - 1));
                }
                a[y * sw + x] = s / 4.0;
            }
        }
        let mut t = vec![0f32; sw.max(sh)];
        for _ in 0..3 {
            for y in 0..sh {
                mean(&mut a, y * sw, 1, sw, blur, &mut t);
            }
            for x in 0..sw {
                mean(&mut a, x, sw, sh, blur, &mut t);
            }
        }
        Soft { w: sw, h: sh, a }
    }

    fn at(&self, x: usize, y: usize) -> f32 {
        let (fx, fy) = (((x as f32 + 0.5) / SMALL as f32 - 0.5).max(0.0), ((y as f32 + 0.5) / SMALL as f32 - 0.5).max(0.0));
        let (ix, iy) = ((fx as usize).min(self.w - 1), (fy as usize).min(self.h - 1));
        let (jx, jy) = ((ix + 1).min(self.w - 1), (iy + 1).min(self.h - 1));
        let (kx, ky) = (fx - ix as f32, fy - iy as f32);
        let g = |x: usize, y: usize| self.a[y * self.w + x];
        (g(ix, iy) * (1.0 - kx) + g(jx, iy) * kx) * (1.0 - ky) + (g(ix, jy) * (1.0 - kx) + g(jx, jy) * kx) * ky
    }
}

/// Box blur of a line of numbers
fn mean(a: &mut [f32], from: usize, step: usize, n: usize, r: usize, t: &mut [f32]) {
    let get = |a: &[f32], i: i64| a[from + step * i.clamp(0, n as i64 - 1) as usize];
    let r = r as i64;
    let mut s: f32 = (-r..=r).map(|i| get(a, i)).sum();
    for i in 0..n as i64 {
        t[i as usize] = s / (2 * r + 1) as f32;
        s += get(a, i + r + 1) - get(a, i - r);
    }
    for i in 0..n {
        a[from + step * i] = t[i];
    }
}

struct Small {
    w: usize,
    h: usize,
    a: Vec<u8>,
}

struct Glyph {
    /// the picture and its halves
    mips: Vec<Small>,
    /// left top corner in the block and its units per pixel of the picture
    x: f32,
    y: f32,
    s: f32,
    at: f64,
}

/// Rows of letters stretched to one width, like on a poster
pub struct Block {
    pub w: f32,
    pub h: f32,
    glyphs: Vec<Glyph>,
    /// worn paint: thin spots that stay with the letters
    wear: Small,
}

/// Fonts by preference: a poster one, then whatever has the letters
fn fonts() -> &'static Vec<Vec<u8>> {
    static F: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    F.get_or_init(|| {
        let dir = std::env::var_os("SystemRoot").map_or_else(|| "C:/Windows".into(), std::path::PathBuf::from).join("Fonts");
        ["impact.ttf", "ariblk.ttf", "arialbd.ttf", "msyhbd.ttc", "malgunbd.ttf", "YuGothB.ttc", "segoeuib.ttf"].iter().filter_map(|f| std::fs::read(dir.join(f)).ok()).collect()
    })
}

struct Line {
    pb: tiny_skia::PathBuilder,
    x: f32,
    s: f32,
}

impl ttf_parser::OutlineBuilder for Line {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x * self.s, -y * self.s);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x * self.s, -y * self.s);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.pb.quad_to(self.x + a * self.s, -b * self.s, self.x + x * self.s, -y * self.s);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.pb.cubic_to(self.x + a * self.s, -b * self.s, self.x + c * self.s, -d * self.s, self.x + x * self.s, -y * self.s);
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// Letters of a row as pictures with their left top corners, and the size of the row
fn letters(row: &Row) -> Option<(Vec<(Small, f32, f32, f64)>, f32, f32)> {
    let face = fonts().iter().filter_map(|f| ttf_parser::Face::parse(f, 0).ok()).find(|f| row.text.chars().all(|c| c == ' ' || f.glyph_index(c).is_some()))?;
    let s = PX / face.units_per_em() as f32;
    let mut pen = 0.0;
    let mut paths = Vec::new();
    for (c, &at) in row.text.chars().zip(&row.at) {
        let Some(id) = face.glyph_index(c) else {
            pen += PX * 0.25;
            continue;
        };
        let mut l = Line { pb: tiny_skia::PathBuilder::new(), x: pen, s };
        face.outline_glyph(id, &mut l);
        if let Some(p) = l.pb.finish() {
            paths.push((p, at));
        }
        pen += face.glyph_hor_advance(id).unwrap_or(0) as f32 * s;
    }
    let b = paths.iter().map(|p| p.0.bounds()).reduce(|a, b| tiny_skia::Rect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom())).unwrap_or(a))?;
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(tiny_skia::Color::WHITE);
    paint.anti_alias = true;
    let mut out = Vec::new();
    for (p, at) in &paths {
        let g = p.bounds();
        // a clear border, so that sampling at the edge fades out
        let (x, y) = (g.left().floor() - 2.0, g.top().floor() - 2.0);
        let mut pm = tiny_skia::Pixmap::new((g.right() - x).ceil() as u32 + 3, (g.bottom() - y).ceil() as u32 + 3)?;
        pm.fill_path(p, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::from_translate(-x, -y), None);
        let a = pm.pixels().iter().map(|p| p.alpha()).collect();
        out.push((Small { w: pm.width() as usize, h: pm.height() as usize, a }, x - b.left(), y - b.top(), *at));
    }
    Some((out, b.width(), b.height()))
}

impl Small {
    fn half(&self) -> Small {
        let (w, h) = (self.w.div_ceil(2) + 1, self.h.div_ceil(2) + 1);
        let g = |x: usize, y: usize| if x < self.w && y < self.h { self.a[y * self.w + x] as u32 } else { 0 };
        let a = (0..w * h).map(|i| { let (x, y) = (i % w * 2, i / w * 2); ((g(x, y) + g(x + 1, y) + g(x, y + 1) + g(x + 1, y + 1) + 2) / 4) as u8 }).collect();
        Small { w, h, a }
    }

    fn at(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (x - 0.5, y - 0.5);
        if x < 0.0 || y < 0.0 {
            return 0.0;
        }
        let (i, j) = (x as usize, y as usize);
        if i + 1 >= self.w || j + 1 >= self.h {
            return 0.0;
        }
        let (kx, ky) = (x - i as f32, y - j as f32);
        let g = |x: usize, y: usize| self.a[y * self.w + x] as f32;
        ((g(i, j) * (1.0 - kx) + g(i + 1, j) * kx) * (1.0 - ky) + (g(i, j + 1) * (1.0 - kx) + g(i + 1, j + 1) * kx) * ky) / 255.0
    }
}

/// How a letter looks right now
#[derive(Clone, Copy)]
struct Now {
    size: f32,
    alpha: f32,
    hot: f32,
}

impl Block {
    /// None when no font has these letters
    pub fn new(rows: &[Row]) -> Option<Block> {
        let all: Vec<_> = rows.iter().map(letters).collect::<Option<_>>()?;
        let w = all.iter().map(|r| r.1).fold(1.0, f32::max);
        let (mut glyphs, mut y) = (Vec::new(), 0.0);
        for (row, rw, rh) in all {
            let s = (w / rw.max(1.0)).min(2.0);
            let left = (w - rw * s) / 2.0;
            for (pic, gx, gy, at) in row {
                let mut mips = vec![pic];
                while mips.len() < 7 && mips.last().is_some_and(|m| m.w.min(m.h) > 6) {
                    mips.push(mips[mips.len() - 1].half());
                }
                glyphs.push(Glyph { mips, x: left + gx * s, y: y + gy * s, s, at });
            }
            y += rh * s + GAP;
        }
        let h = y - GAP;
        Some(Block { w, h, glyphs, wear: wear(w, h) })
    }

    fn now(&self, s: f64) -> Vec<Option<Now>> {
        self.glyphs
            .iter()
            .map(|g| {
                let q = (s - g.at) as f32;
                (q >= 0.0).then(|| Now {
                    size: if q < 0.4 { 1.0 + 0.55 * (-q / 0.045).exp() * (q * 38.0).cos() } else { 1.0 },
                    alpha: (0.35 + q / 0.05).min(1.0),
                    hot: (-q / 0.09).exp(),
                })
            })
            .collect()
    }

    /// Letters by squares of the block, with a border around it
    fn cells(&self, now: &[Option<Now>]) -> (usize, Vec<Vec<u16>>) {
        let (cw, ch) = ((self.w / CELL) as usize + 6, (self.h / CELL) as usize + 6);
        let mut out = vec![Vec::new(); cw * ch];
        for (i, (g, n)) in self.glyphs.iter().zip(now).enumerate() {
            let Some(n) = n else { continue };
            let (gw, gh) = (g.mips[0].w as f32 * g.s, g.mips[0].h as f32 * g.s);
            let (x, y) = (g.x + gw * (1.0 - n.size) / 2.0, g.y + gh * (1.0 - n.size) / 2.0);
            let c = |v: f32, m: usize| ((v / CELL + 3.0).max(0.0) as usize).min(m - 1);
            for cy in c(y, ch)..=c(y + gh * n.size, ch) {
                for cx in c(x, cw)..=c(x + gw * n.size, cw) {
                    out[cy * cw + cx].push(i as u16);
                }
            }
        }
        (cw, out)
    }

    /// Paint and heat at a point of the block; `foot` is how many of its units one pixel covers
    fn sample(&self, now: &[Option<Now>], cells: &(usize, Vec<Vec<u16>>), u: f32, v: f32, foot: f32) -> (f32, f32) {
        let (cx, cy) = (u / CELL + 3.0, v / CELL + 3.0);
        if cx < 0.0 || cy < 0.0 || cx as usize >= cells.0 {
            return (0.0, 0.0);
        }
        let Some(list) = cells.1.get(cy as usize * cells.0 + cx as usize) else { return (0.0, 0.0) };
        let (mut a, mut hot) = (0f32, 0f32);
        for &i in list {
            let (g, Some(n)) = (&self.glyphs[i as usize], now[i as usize]) else { continue };
            let k = 1.0 / (g.s * n.size);
            let (gw, gh) = (g.mips[0].w as f32, g.mips[0].h as f32);
            let (x, y) = ((u - g.x - gw * g.s / 2.0) * k + gw / 2.0, (v - g.y - gh * g.s / 2.0) * k + gh / 2.0);
            let lod = (foot * k).max(1.0).log2().min((g.mips.len() - 1) as f32);
            let (lo, mix) = (lod as usize, lod.fract());
            let get = |m: usize| { let d = 1.0 / (1 << m) as f32; g.mips[m].at(x * d, y * d) };
            let mut c = get(lo);
            if mix > 0.02 && lo + 1 < g.mips.len() {
                c = c * (1.0 - mix) + get(lo + 1) * mix;
            }
            let c = c * n.alpha;
            a = a.max(c);
            hot = hot.max(c * n.hot);
        }
        (a, hot)
    }
}

fn wear(w: f32, h: f32) -> Small {
    // value noise of three sizes
    let (sw, sh) = ((w / 4.0) as usize + 2, (h / 4.0) as usize + 2);
    let mut seed = 0x9e37_79b9u32 ^ (w as u32).wrapping_mul(31) ^ h as u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / 16_777_216.0
    };
    let mut a = vec![0f32; sw * sh];
    for (size, k) in [(15.0f32, 0.5f32), (4.5, 0.3), (1.25, 0.2)] {
        let (gw, gh) = ((sw as f32 / size) as usize + 2, (sh as f32 / size) as usize + 2);
        let grid: Vec<f32> = (0..gw * gh).map(|_| rnd()).collect();
        for y in 0..sh {
            for x in 0..sw {
                let (fx, fy) = (x as f32 / size, y as f32 / size);
                let (i, j) = (fx as usize, fy as usize);
                let (kx, ky) = (smooth(fx.fract()), smooth(fy.fract()));
                let g = |x: usize, y: usize| grid[y * gw + x];
                a[y * sw + x] += k * ((g(i, j) * (1.0 - kx) + g(i + 1, j) * kx) * (1.0 - ky) + (g(i, j + 1) * (1.0 - kx) + g(i + 1, j + 1) * kx) * ky);
            }
        }
    }
    Small { w: sw, h: sh, a: a.iter().map(|n| (((n - 0.26) / 0.12).clamp(0.35, 1.0) * 255.0) as u8).collect() }
}

/// Red paint on light walls, white light on dark ones
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    Paint,
    Light,
}

pub const RED: [f32; 3] = [178.0 / 255.0, 16.0 / 255.0, 34.0 / 255.0];
const WHITE: [f32; 3] = [246.0 / 255.0, 242.0 / 255.0, 236.0 / 255.0];

/// The words on their place. `fade` 0..1; `raw` is the picture before any words, its light falls on them.
#[allow(clippy::too_many_arguments)]
pub fn world(pic: &mut Pic, depth: &[u8], cam: &Cam, block: &Block, place: &Place, look: Look, s: f64, fade: f32) {
    let (w, h) = (pic.w, pic.h);
    let k = block.h as f64 / place.h;
    // a bit in front of the wall
    let p = add(place.p, mul(place.n, 1.2));
    let c0 = sub(cam.at, p);
    let head = -dot(c0, place.n);
    if head > -1.0 {
        return;
    }
    // where it can be on the picture
    let (hw, hh) = (block.w as f64 / k / 2.0 + 12.0, place.h / 2.0 + 12.0);
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (a, b) in [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)] {
        let (x, y, z) = cam.see(add(add(p, mul(place.u, a)), mul(place.v, b)), w as f64, h as f64);
        if z < 6.0 {
            (x0, x1, y0, y1) = (0.0, w as f64, 0.0, h as f64);
            break;
        }
        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
    }
    let clip = |v: f64, m: usize| v.clamp(0.0, m as f64) as usize;
    let (x0, x1, y0, y1) = (clip(x0, w), clip(x1.ceil(), w), clip(y0, h), clip(y1.ceil(), h));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let now = block.now(s);
    let cells = block.cells(&now);
    let f = cam.focal * w as f64;
    let along = |d: V3| [dot(cam.fwd, d) as f32, (dot(cam.right, d) / f) as f32, (dot(cam.up, d) / f) as f32];
    let (en, eu, ev) = (along(place.n), along(place.u), along(place.v));
    let (cu, cv, head, k) = (dot(c0, place.u) as f32, dot(c0, place.v) as f32, head as f32, k as f32);
    // point of the block under a pixel and how far it is
    let hit = |x: f32, y: f32| {
        let den = en[0] + en[1] * x + en[2] * y;
        let z = head / if den.abs() < 1e-6 { 1e-6 } else { den };
        (block.w / 2.0 + (cu + z * (eu[0] + eu[1] * x + eu[2] * y)) * k, block.h / 2.0 - (cv + z * (ev[0] + ev[1] * x + ev[2] * y)) * k, z)
    };
    let light = look == Look::Light;
    let around = light.then(|| Soft::of(w, h, 5, |x, y| lum(&pic.px[y * w + x])));
    let bw = x1 - x0;
    let mut paint = vec![(0f32, 0f32); if light { bw * (y1 - y0) } else { bw }];
    let col = if light { WHITE } else { RED };
    for y in y0..y1 {
        let sy = h as f32 / 2.0 - y as f32 - 0.5;
        let row = if light { &mut paint[(y - y0) * bw..(y - y0 + 1) * bw] } else { &mut paint[..] };
        let mut foot = 1.0;
        for x in x0..x1 {
            let sx = x as f32 + 0.5 - w as f32 / 2.0;
            let (u, v, z) = hit(sx, sy);
            let o = &mut row[x - x0];
            *o = (0.0, 0.0);
            if (x - x0) % 16 == 0 {
                let (a, b) = (hit(sx + 1.0, sy), hit(sx, sy - 1.0));
                foot = (a.0 - u).abs().max((b.0 - u).abs()).max((a.1 - v).abs()).max((b.1 - v).abs());
            }
            if z <= 6.0 || u < -90.0 || v < -90.0 || u > block.w + 90.0 || v > block.h + 90.0 {
                continue;
            }
            let (a, hot) = block.sample(&now, &cells, u, v, foot);
            if a < 0.004 {
                continue;
            }
            // whatever is closer than the wall hides the letters
            let far = |x: usize, y: usize| {
                let d = depth[y.min(h - 1) * w + x.min(w - 1)] as f32 * STEP as f32;
                if d >= FAR as f32 { 1.0 } else { smooth((d - z + 14.0 + 0.035 * z) / 10.0) }
            };
            let m = (far(x, y) * 2.0 + far(x + 1, y) + far(x.saturating_sub(1), y) + far(x, y + 1) + far(x, y.saturating_sub(1))) / 6.0 * fade;
            let worn = if light { 0.7 } else { block.wear.at(u.max(0.0) / 4.0 + 0.5, v.max(0.0) / 4.0 + 0.5) };
            *o = (a * m * if light { worn + 0.3 } else { worn }, hot * m);
        }
        if !light {
            for x in x0..x1 {
                lay(&mut pic.px[y * w + x], row[x - x0], col, None);
            }
        }
    }
    if let Some(around) = around {
        let inside = |x: usize, y: usize| if (x0..x1).contains(&x) && (y0..y1).contains(&y) { paint[(y - y0) * bw + x - x0].0 } else { 0.0 };
        let glow = Soft::of(w, h, 2, inside);
        let r = 48;
        for y in y0.saturating_sub(r)..(y1 + r).min(h) {
            for x in x0.saturating_sub(r)..(x1 + r).min(w) {
                let o = if (x0..x1).contains(&x) && (y0..y1).contains(&y) { paint[(y - y0) * bw + x - x0] } else { (0.0, 0.0) };
                let g = glow.at(x, y);
                if o.0 < 0.004 && g < 0.004 {
                    continue;
                }
                let px = &mut pic.px[y * w + x];
                lay(px, o, col, Some(around.at(x, y)));
                // the light around the letters doesn't fall on what is in front of them
                let d = depth[y * w + x] as f32 * STEP as f32;
                let (_, _, z) = hit(x as f32 + 0.5 - w as f32 / 2.0, h as f32 / 2.0 - y as f32 - 0.5);
                let m = if d >= FAR as f32 { 1.0 } else { smooth((d - z + 14.0 + 0.035 * z) / 10.0) };
                for (c, (k, t)) in px.iter_mut().zip(col.iter().zip([1.0, 0.75, 0.55])) {
                    *c += g * k * t * 0.27 * (1.0 - o.0) * m;
                }
            }
        }
    }
}

/// Paint over one pixel. `around`: how light it is there on average, for letters that shine
fn lay(px: &mut [f32; 3], (a, hot): (f32, f32), col: [f32; 3], around: Option<f32>) {
    if a < 0.004 {
        return;
    }
    let l = lum(px);
    let shade = (l / 0.62).clamp(0.12, 1.5);
    let k = match around {
        // the surface shows through as texture, not as darkness
        Some(big) => shade * 0.4 + (l / big.max(0.03)).clamp(0.4, 1.7).powf(0.7) * 0.6,
        None => shade,
    };
    for (c, p) in px.iter_mut().zip(col) {
        let v = *c * (1.0 - a * 0.93) + p * k * a * 0.93;
        *c = v * (1.0 - hot) + 1.05 * hot;
    }
}

/// The word of a kill. It hangs far away where the camera looked at the kill, so turning the head leaves it there.
/// An outline before the kill, the picture inside out at the kill, then red. `body` hides it, 0..1.
pub fn hit(pic: &mut Pic, raw: &Pic, depth: &[u8], body: Option<&[u8]>, cam: &Cam, aim: V3, block: &Block, kill: f64, s: f64) {
    let (w, h) = (pic.w, pic.h);
    let q = (s - kill) as f32;
    let full = w as f32 * 0.875 / block.w;
    let grow = if q < 0.0 { 1.0 } else { 1.0 + 0.10 * (-q / 0.05).exp() + 0.05 * q };
    let sx = full * grow;
    let sy = (h as f32 * 0.65 / block.h).min(full * 2.3) * grow;
    let (mx, my, mz) = cam.see(add(cam.at, mul(aim, 1000.0)), w as f64, h as f64);
    if mz <= 1.0 {
        return;
    }
    // before the kill letters come with their syllables, at the kill all of them are there
    let now: Vec<Option<Now>> = block.glyphs.iter().map(|g| (q >= 0.0 || s >= g.at).then_some(Now { size: 1.0, alpha: 1.0, hot: 0.0 })).collect();
    let cells = block.cells(&now);
    let foot = (1.0 / sx).max(1.0 / sy);
    let get = |x: f32, y: f32| block.sample(&now, &cells, (x - mx as f32) / sx + block.w / 2.0, (y - my as f32) / sy + block.h / 2.0, foot).0;
    let near = |x: usize, y: usize| {
        let i = y.min(h - 1) * w + x.min(w - 1);
        let gun = (depth[i] as f32 * STEP as f32) <= 20.0;
        if gun { 1.0 } else { body.map_or(0.0, |b| if b[i] > 24 { 1.0 } else { 0.0 }) }
    };
    let (dark, out) = (0.45 * (-q / 0.12).exp(), smooth((HIT as f32 - q) / 0.2));
    let turn = smooth((q - 0.10) / 0.10);
    let (y0, y1) = ((my as f32 - block.h * sy / 2.0 - 4.0).clamp(0.0, h as f32) as usize, (my as f32 + block.h * sy / 2.0 + 5.0).clamp(0.0, h as f32) as usize);
    let edge = w as f32 / 1280.0 * 2.0;
    if q >= 0.0 {
        pic.px.iter_mut().for_each(|p| p.iter_mut().for_each(|c| *c *= 1.0 - dark));
    }
    for y in y0..y1 {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let a = if q >= 0.0 {
                get(fx, fy)
            } else {
                let mut r = (1f32, 0f32);
                for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.7, 0.7), (-0.7, 0.7), (0.7, -0.7), (-0.7, -0.7)] {
                    let v = get(fx + dx * edge, fy + dy * edge);
                    r = (r.0.min(v), r.1.max(v));
                }
                (r.1 - r.0) * 0.95
            };
            if a < 0.004 {
                continue;
            }
            let hide = (near(x, y) * 2.0 + near(x + 1, y) + near(x.saturating_sub(1), y) + near(x, y + 1) + near(x, y.saturating_sub(1))) / 6.0;
            let a = a * (1.0 - hide);
            let (px, r) = (&mut pic.px[y * w + x], &raw.px[y * w + x]);
            if q < 0.0 {
                px.iter_mut().for_each(|c| *c = *c * (1.0 - a) + a);
                continue;
            }
            let shade = (lum(r) * 1.6 + 0.35).min(1.6);
            for i in 0..3 {
                let fill = (1.0 - r[i]) * (1.0 - turn) + RED[i] * shade * turn;
                px[i] = px[i] * (1.0 - a * out) + fill * a * out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &[&str]) -> Block {
        Block::new(&text.iter().map(|t| Row { text: t.to_string(), at: vec![0.0; t.chars().count()] }).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn yuv_there_and_back() {
        let (w, h) = (8, 4);
        let b: Vec<u8> = (0..w * h * 3 / 2).map(|i| if i < w * h { 16 + (i * 6) as u8 } else { 100 + (i * 3 % 50) as u8 }).collect();
        let mut o = vec![0; b.len()];
        Pic::from_yuv(&b, w, h).to_yuv(&mut o);
        assert!(b.iter().zip(&o).all(|(a, b)| a.abs_diff(*b) <= 1), "{b:?} {o:?}");
    }

    #[test]
    fn words_are_on_the_wall_and_behind_players() {
        let (w, h) = (640, 360);
        let cam = Cam::new([0.0, 0.0, 64.0, 0.0, 0.0, 0.0, 90.0]);
        let place = Place { p: [400.0, 0.0, 64.0], n: [-1.0, 0.0, 0.0], u: [0.0, -1.0, 0.0], v: [0.0, 0.0, 1.0], h: 150.0, score: 1.0, loose: false };
        // someone stands in the left half
        let depth: Vec<u8> = (0..w * h).map(|i| if i % w < w / 2 { 20 } else { 50 }).collect();
        let b = block(&["HELLO", "YOU"]);
        assert!(b.w > b.h * 0.8 && b.w < b.h * 3.0, "{} {}", b.w, b.h);
        for look in [Look::Paint, Look::Light] {
            let mut pic = Pic { w, h, px: vec![[0.4; 3]; w * h] };
            world(&mut pic, &depth, &cam, &b, &place, look, 5.0, 1.0);
            let painted = |from: usize, to: usize| (0..h).flat_map(|y| (from..to).map(move |x| y * w + x)).filter(|&i| (pic.px[i][1] - 0.4).abs() > 0.1).count();
            assert_eq!(painted(0, w / 2 - 2), 0);
            assert!(painted(w / 2, w) > 4000, "{look:?} {}", painted(w / 2, w));
        }
    }

    #[test]
    fn a_kill_turns_the_picture_inside_out() {
        let (w, h) = (640, 360);
        let cam = Cam::new([0.0, 0.0, 64.0, 0.0, 0.0, 0.0, 90.0]);
        let raw = Pic { w, h, px: vec![[0.2; 3]; w * h] };
        let depth = vec![50u8; w * h];
        let b = block(&["TONIGHT"]);
        let at = |s: f64| {
            let mut pic = Pic { w, h, px: raw.px.clone() };
            hit(&mut pic, &raw, &depth, None, &cam, cam.fwd, &b, 10.0, s);
            pic
        };
        let light = |p: &Pic| p.px.iter().filter(|c| c[1] > 0.6).count();
        let (before, on, after) = (light(&at(9.9)), light(&at(10.0)), light(&at(10.3)));
        assert!(before > 1000 && on > before * 2 && after == 0, "{before} {on} {after}");
    }
}
