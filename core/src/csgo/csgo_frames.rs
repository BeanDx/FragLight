// From the raw HLAE recording to the frames of the clip: TGA and EXR readers, the HUD as a transparent layer,
// depth along the view axis, motion blur. Raw frames are used and deleted while the game is still recording.
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::super::FPS;

/// Farthest depth that is stored, world units
pub const FAR: f32 = 16000.0;

/// 8-bit picture, rows from the top, RGB or RGBA
pub struct Pic {
    pub w: usize,
    pub h: usize,
    pub ch: usize,
    pub px: Vec<u8>,
}

/// Reads a recorded frame. One that is not whole yet gets 5 s; on a full disk it stays broken
fn read<T>(p: &Path, parse: impl Fn(&[u8]) -> Option<T>) -> Result<T, String> {
    for _ in 0..100 {
        if let Some(t) = parse(&fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?) { return Ok(t); }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(t!("broken recorded frame {path}", path = p.display()))
}

/// Uncompressed TGA as HLAE writes it, without its alpha
pub fn tga(p: &Path) -> Result<Pic, String> {
    read(p, parse_tga)
}

fn parse_tga(b: &[u8]) -> Option<Pic> {
    let u16 = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    if b.len() < 18 || b[2] != 2 || !matches!(b[16], 24 | 32) { return None; }
    let (w, h, n, top) = (u16(12), u16(14), b[16] as usize / 8, b[17] & 0x20 != 0);
    let data = b.get(18 + b[0] as usize..).filter(|d| w * h > 0 && d.len() >= w * h * n)?;
    let mut px = vec![0u8; w * h * 3];
    for (y, row) in px.chunks_exact_mut(w * 3).enumerate() {
        let from = if top { y } else { h - 1 - y } * w * n;
        for (o, i) in row.chunks_exact_mut(3).zip(data[from..from + w * n].chunks_exact(n)) { o.copy_from_slice(&[i[2], i[1], i[0]]); }
    }
    Some(Pic { w, h, ch: 3, px })
}

/// Uncompressed EXR with one float channel as HLAE writes it for CS:GO: width, height and values
pub fn exr(p: &Path) -> Result<(usize, usize, Vec<f32>), String> {
    read(p, parse_exr)
}

fn parse_exr(b: &[u8]) -> Option<(usize, usize, Vec<f32>)> {
    let i32_at = |i: usize| Some(i32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let text_end = |i: usize| Some(i + b.get(i..)?.iter().position(|c| *c == 0)?);
    let (mut i, mut window, mut plain) = (8, None, false);
    while *b.get(i)? != 0 {
        let name = text_end(i)?;
        let kind = text_end(name + 1)?;
        let (size, at) = (i32_at(kind + 1)? as usize, kind + 5);
        match &b[i..name] {
            b"dataWindow" => window = Some([i32_at(at)?, i32_at(at + 4)?, i32_at(at + 8)?, i32_at(at + 12)?]),
            b"compression" => plain = *b.get(at)? == 0,
            _ => {}
        }
        i = at.checked_add(size)?;
    }
    let [x0, y0, x1, y1] = window.filter(|w| plain && w[2] >= w[0] && w[3] >= w[1])?;
    let (w, h) = ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize);
    if w > 1 << 14 || h > 1 << 14 { return None; }
    let mut out = vec![0f32; w * h];
    for l in 0..h {
        let o = u64::from_le_bytes(b.get(i + 1 + l * 8..i + 9 + l * 8)?.try_into().ok()?) as usize;
        let y = i32_at(o)?.checked_sub(y0).filter(|y| (0..h as i32).contains(y))? as usize;
        if i32_at(o + 4)? as usize != w * 4 { return None; }
        for (v, c) in out[y * w..][..w].iter_mut().zip(b.get(o + 8..o + 8 + w * 4)?.chunks_exact(4)) { *v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]); }
    }
    Some((w, h, out))
}

fn encoder(p: &Path) -> Result<PngEncoder<BufWriter<fs::File>>, String> {
    let f = fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(PngEncoder::new_with_quality(BufWriter::with_capacity(1 << 20, f), CompressionType::Fast, FilterType::Sub))
}

pub fn save(p: &Path, i: &Pic) -> Result<(), String> {
    let kind = if i.ch == 4 { ExtendedColorType::Rgba8 } else { ExtendedColorType::Rgb8 };
    encoder(p)?.write_image(&i.px, i.w as u32, i.h as u32, kind).map_err(|e| e.to_string())
}

pub fn load(p: &Path) -> Result<Pic, String> {
    let i = image::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(Pic { w: i.width() as usize, h: i.height() as usize, ch: i.color().channel_count() as usize, px: i.into_bytes() })
}

/// Depth as a 16-bit logarithmic picture. HLAE measures along the ray of the pixel, the picture wants the
/// distance along the view axis; `fov` is horizontal, degrees
pub fn save_depth(p: &Path, (w, h, z): &(usize, usize, Vec<f32>), fov: f64) -> Result<(), String> {
    let f = *w as f64 / 2.0 / (fov / 2.0).to_radians().tan();
    let mut out = Vec::with_capacity(z.len() * 2);
    for (y, row) in z.chunks_exact(*w).enumerate() {
        let v = (y as f64 + 0.5 - *h as f64 / 2.0) / f;
        for (x, d) in row.iter().enumerate() {
            let u = (x as f64 + 0.5 - *w as f64 / 2.0) / f;
            let d = (*d as f64 / (1.0 + u * u + v * v).sqrt()).clamp(0.0, FAR as f64) as f32;
            out.extend_from_slice(&((65535.0 * d.ln_1p() / FAR.ln_1p()).round() as u16).to_ne_bytes());
        }
    }
    encoder(p)?.write_image(&out, *w as u32, *h as u32, ExtendedColorType::L16).map_err(|e| e.to_string())
}

/// The HUD as a layer with straight alpha, from the HUD over black and over white
pub fn layer(black: &Pic, white: &Pic) -> Pic {
    let mut px = Vec::with_capacity(black.w * black.h * 4);
    for (b, w) in black.px.chunks_exact(3).zip(white.px.chunks_exact(3)) {
        let diff: i32 = (0..3).map(|c| w[c] as i32 - b[c] as i32).sum();
        let a = (1.0 - diff as f32 / 765.0).clamp(0.0, 1.0);
        if a < 1.5 / 255.0 { px.extend_from_slice(&[0; 4]); continue; }
        let c = |i: usize| (b[i] as f32 / a).min(255.0).round() as u8;
        px.extend_from_slice(&[c(0), c(1), c(2), (a * 255.0).round() as u8]);
    }
    Pic { w: black.w, h: black.h, ch: 4, px }
}

pub fn over(layer: &Pic, mut under: Pic) -> Pic {
    for (o, l) in under.px.chunks_exact_mut(3).zip(layer.px.chunks_exact(4)).filter(|(_, l)| l[3] > 0) {
        let a = l[3] as f32 / 255.0;
        for c in 0..3 { o[c] = (l[c] as f32 * a + o[c] as f32 * (1.0 - a)).round() as u8; }
    }
    under
}

/// Puts a part of one layer in the place of the same part of another, x0 y0 x1 y1 in picture heights. What lies there
/// under the HUD stays, the black around a scope: it is taken from the free row right below the area
pub fn paste(to: &mut Pic, from: &Pic, area: [f64; 4]) {
    let at = |v: f64, n: usize| (v * n as f64).round() as usize;
    let (x0, x1) = (at(area[0], to.h).min(to.w), at(area[2], to.h).min(to.w));
    let (y0, y1) = (at(area[1], to.h), at(area[3], to.h).min(to.h - 1));
    let w = to.w;
    let row = |y: usize| (y * w + x0) * 4..(y * w + x1) * 4;
    let below = to.px[row(y1)].to_vec();
    for y in y0..y1 {
        let r = row(y);
        for ((o, i), b) in to.px[r.clone()].chunks_exact_mut(4).zip(from.px[r].chunks_exact(4)).zip(below.chunks_exact(4)) {
            let (a, under) = (i[3] as f32 / 255.0, b[3] as f32 / 255.0 * (1.0 - i[3] as f32 / 255.0));
            let all = a + under;
            if all <= 0.0 { o.fill(0); continue; }
            for c in 0..3 { o[c] = ((i[c] as f32 * a + b[c] as f32 * under) / all).round() as u8; }
            o[3] = (all * 255.0).round() as u8;
        }
    }
}

/// How much a moment `d` frames away from the middle counts in a picture exposed for `blur` frames:
/// flat, with a cosine fall over a fifth of the length at both ends
pub fn weight(d: f64, blur: f64) -> f64 {
    let (half, soft) = (blur / 2.0, blur * 0.2);
    let d = d.abs();
    if d >= half { 0.0 } else if d <= half - soft { 1.0 } else { 0.5 + 0.5 * (std::f64::consts::PI * (d - half + soft) / soft).cos() }
}

/// sRGB byte to linear light, and back from 16 bits of linear light
static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let x = i as f32 / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    })
});
static SRGB: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=65535).map(|i| i as f32 / 65535.0).map(|x| if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }).map(|x| (x * 255.0).round() as u8).collect()
});

/// Weighted mean of pictures in linear light. `step`: way of the picture from one to the next, pixels; a long one
/// is filled along its direction, otherwise the edges of the single pictures show as stripes
pub fn blend(parts: &[(PathBuf, f64)], step: (f64, f64)) -> Result<Pic, String> {
    let sum: f64 = parts.iter().map(|p| p.1).sum();
    let (mut acc, mut out) = (Vec::new(), None);
    for (p, w) in parts {
        let i = tga(p)?;
        acc.resize(i.px.len(), 0f32);
        let light = LINEAR.map(|l| l * (w / sum) as f32);
        for (a, v) in acc.iter_mut().zip(&i.px) { *a += light[*v as usize]; }
        out = Some(i);
    }
    let mut out = out.ok_or("nothing to blend")?;
    // longer steps show on thin edges
    if step.0.hypot(step.1) > 1.2 { acc = smear(&acc, out.w, out.h, step); }
    for (o, a) in out.px.iter_mut().zip(&acc) { *o = SRGB[(a.clamp(0.0, 1.0) * 65535.0 + 0.5) as usize]; }
    Ok(out)
}

/// Mean along a short way centred on each pixel
fn smear(px: &[f32], w: usize, h: usize, (dx, dy): (f64, f64)) -> Vec<f32> {
    let n = dx.hypot(dy).ceil().min(16.0) as i64;
    let at = |i: i64, d: f64| (d * ((i as f64 + 0.5) / n as f64 - 0.5) + 0.5).floor() as i64;
    let mut out = vec![0f32; px.len()];
    for i in 0..n {
        let (sx, sy) = (at(i, dx), at(i, dy));
        for (y, row) in out.chunks_exact_mut(w * 3).enumerate() {
            let from = (y as i64 + sy).clamp(0, h as i64 - 1) as usize * w;
            for (x, o) in row.chunks_exact_mut(3).enumerate() {
                let p = (from + (x as i64 + sx).clamp(0, w as i64 - 1) as usize) * 3;
                for c in 0..3 { o[c] += px[p + c] / n as f32; }
            }
        }
    }
    out
}

/// Line of the .cam file: time, x, y, z, roll, pitch, yaw, horizontal fov
pub type Cam = [f64; 8];

fn cam_lines(text: &str) -> Vec<Cam> {
    // the last line may still be in the making
    let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
    let data = whole.lines().skip_while(|l| !l.starts_with("DATA")).skip(1);
    data.filter_map(|l| l.split_whitespace().map(|v| v.parse().ok()).collect::<Option<Vec<f64>>>()?.try_into().ok()).collect()
}

/// A take while HLAE writes it: which raw frame shows which moment, and which are complete
pub struct Take {
    dir: PathBuf,
    streams: &'static [&'static str],
    fps: f64,
    /// time of clip frame 0 on the clock of the .cam file
    pub zero: Option<f64>,
    pub cam: Vec<Cam>,
    /// raw frames before this one are deleted
    gone: usize,
    /// next clip frame to make
    pub next: usize,
    /// clip frames with a depth picture, by their number
    depth: Vec<bool>,
    /// clip frames between which frdepth is switched off, in their order. Its files are numbered without a gap
    pub pauses: Vec<(f64, f64)>,
}

/// Raw frames of one clip frame: the one at its moment and those around it, with their distance in frames
pub struct Raw {
    pub k: usize,
    pub sharp: usize,
    pub around: Vec<(usize, f64)>,
}

impl Take {
    pub fn new(dir: PathBuf, streams: &'static [&'static str], fps: u32, first: usize, depth: Vec<bool>) -> Take {
        Take { dir, streams, fps: fps as f64, zero: None, cam: Vec::new(), gone: 0, next: first, depth, pauses: Vec::new() }
    }

    pub fn file(&self, stream: &str, i: usize) -> PathBuf {
        if stream == "frdepth" { self.dir.join(stream).join(format!("{:05}.exr", i.saturating_sub(self.skipped(i).0))) } else { self.dir.join(stream).join(format!("{i:05}.tga")) }
    }

    /// Raw frames without a depth picture before this one, and whether it has none itself
    fn skipped(&self, i: usize) -> (usize, bool) {
        let raw = |k: f64| self.cam.partition_point(|c| (c[0] - self.zero.unwrap_or(0.0)) * self.fps + 0.01 * self.fps / (FPS as f64) < k);
        let mut n = 0;
        // the frame during which the command comes still belongs to what was before it
        for (off, on) in self.pauses.iter().map(|p| (raw(p.0) + 1, raw(p.1) + 1)) {
            if i < off { break; }
            if i < on { return (n + i - off, true); }
            n += on - off;
        }
        (n, false)
    }

    /// Moment of a raw frame in clip frames
    pub fn at(&self, i: usize) -> f64 {
        (self.cam[i][0] - self.zero.unwrap_or(0.0)) * self.fps
    }

    /// The clock of the game doesn't hit the clip frames exactly: distance of all of them, in frames
    pub fn early(&self) -> f64 {
        self.at(0) - self.at(0).round()
    }

    /// Way of the picture from one raw frame to the next around `i`, pixels in the middle of a `width` wide picture
    pub fn step(&self, i: usize, width: u32) -> (f64, f64) {
        let (a, b) = (&self.cam[i.saturating_sub(4)], &self.cam[(i + 4).min(self.cam.len() - 1)]);
        let n = ((i + 4).min(self.cam.len() - 1) - i.saturating_sub(4)).max(1) as f64;
        let turn = |c: usize| (b[c] - a[c] + 180.0).rem_euclid(360.0) - 180.0;
        let f = width as f64 / 2.0 / (self.cam[i][7] / 2.0).to_radians().tan() / n;
        (turn(6).to_radians() * a[5].to_radians().cos() * f, -turn(5).to_radians() * f)
    }

    /// Time that a raw frame stands for, in frames
    pub fn length(&self, i: usize) -> f64 {
        let (a, b) = (i.saturating_sub(1), (i + 1).min(self.cam.len() - 1));
        if a == b { 1.0 } else { (self.at(b) - self.at(a)) / (b - a) as f64 }
    }

    /// Reads what the camera file has by now
    pub fn refresh(&mut self) {
        let file = fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "cam"));
        if let Some(t) = file.and_then(|f| fs::read(f).ok()) { self.cam = cam_lines(&String::from_utf8_lossy(&t)); }
    }

    /// Clip frames up to `end` whose raw frames are complete, `half` frames to both sides
    pub fn ready(&self, end: usize, half: f64, finished: bool) -> Result<Vec<Raw>, String> {
        if self.zero.is_none() || self.cam.is_empty() { return Ok(Vec::new()); }
        let uneven = |k: usize| t!("the frame times of the CS:GO recording don't fit (frame {k}), start again", k);
        // the clock of the game may be 2 ms early
        let near = (0.3 * self.fps / FPS as f64).min(0.45);
        let mut out = Vec::new();
        let mut from = self.gone;
        for k in self.next..end {
            while from < self.cam.len() && self.at(from) < k as f64 - half.max(0.5) { from += 1; }
            let around: Vec<(usize, f64)> = (from..self.cam.len()).map(|i| (i, self.at(i) - k as f64)).take_while(|(_, d)| *d <= half.max(0.5)).collect();
            let last = around.last().map_or(from, |a| a.0);
            let sharp = around.iter().min_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).filter(|a| a.1.abs() < near).map(|a| a.0);
            // two frames more on the disk: HLAE writes them one after another
            let there = |s: &str| if s == "frdepth" { self.depth.get(k) != Some(&true) || self.file(s, sharp.unwrap_or(last) + 2).exists() } else { self.file(s, last + 2).exists() };
            if !finished && (last + 2 >= self.cam.len() || !self.streams.iter().all(|s| there(s))) { break; }
            let sharp = sharp.ok_or_else(|| uneven(k))?;
            out.push(Raw { k, sharp, around: around.into_iter().filter(|a| a.1.abs() <= half).collect() });
        }
        Ok(out)
    }

    /// Clip frames before `k` are made: their raw frames go
    pub fn made(&mut self, k: usize, half: f64) {
        self.next = k;
        while self.gone < self.cam.len() && self.at(self.gone) < k as f64 - half.max(0.5) {
            let none = self.skipped(self.gone).1;
            for s in self.streams.iter().filter(|s| **s != "frdepth" || !none) { let _ = fs::remove_file(self.file(s, self.gone)); }
            self.gone += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_is_centred_and_soft() {
        assert_eq!((weight(0.0, 2.5), weight(0.75, 2.5), weight(1.25, 2.5)), (1.0, 1.0, 0.0));
        assert!((weight(1.0, 2.5) - 0.5).abs() < 1e-9);
        assert_eq!(weight(-1.1, 2.5), weight(1.1, 2.5));
        assert_eq!(weight(0.0, 0.0), 0.0);
    }

    #[test]
    fn gaps_are_filled() {
        // two white columns four pixels apart
        let px: Vec<f32> = (0..12).flat_map(|x| [if x == 3 || x == 7 { 1.0 } else { 0.0 }; 3]).collect();
        let s = smear(&px, 12, 1, (4.0, 0.0));
        assert!((1..9).all(|x| (s[x * 3] - 0.25).abs() < 1e-6), "{s:?}");
    }

    #[test]
    fn money_lies_on_the_black_of_the_scope() {
        let col = |rows: &[[u8; 4]]| Pic { w: 1, h: rows.len(), ch: 4, px: rows.concat() };
        let (none, black, old, new) = ([0; 4], [0, 0, 0, 255], [90, 90, 90, 255], [200, 240, 200, 128]);
        // without a scope the old number is gone and the new one is there
        let mut l = col(&[old, old, none, none]);
        paste(&mut l, &col(&[new, none, none, none]), [0.0, 0.0, 0.25, 0.5]);
        assert_eq!(l.px, [new, none, none, none].concat());
        // around a scope nothing gets a hole
        let mut l = col(&[old, old, black, black]);
        paste(&mut l, &col(&[new, none, none, none]), [0.0, 0.0, 0.25, 0.5]);
        assert_eq!(l.px, [[100, 120, 100, 255], black, black, black].concat());
    }

    #[test]
    fn layer_returns_the_hud() {
        let p = |px: &[u8]| Pic { w: px.len() / 3, h: 1, ch: 3, px: px.to_vec() };
        // nothing, solid green, half white
        let l = layer(&p(&[0, 0, 0, 0, 200, 0, 128, 128, 128]), &p(&[255, 255, 255, 0, 200, 0, 255, 255, 255]));
        assert_eq!(l.px, [0, 0, 0, 0, 0, 200, 0, 255, 255, 255, 255, 128]);
        assert_eq!(over(&l, p(&[9, 9, 9, 9, 9, 9, 0, 0, 0])).px, [9, 9, 9, 0, 200, 0, 128, 128, 128]);
    }

    #[test]
    fn frames_wait_for_their_neighbours() {
        let mut t = Take::new(PathBuf::from("nowhere"), &[], FPS, 10, Vec::new());
        // 60 fps up to frame 12, four times as many after it, all of them 0.09 frames early
        let x = (0..13).map(|i| i as f64).chain((1..20).map(|i| 12.0 + i as f64 / 4.0));
        t.cam = x.map(|x| [5.0 + (x - 0.09) / 60.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 90.0]).collect();
        assert!(t.ready(100, 0.0, false).unwrap().is_empty());
        t.zero = Some(5.0);
        let r = t.ready(100, 1.25, false).unwrap();
        assert_eq!((r[0].k, r[0].sharp), (10, 10));
        let k14 = r.iter().find(|r| r.k == 14).unwrap();
        assert_eq!((k14.sharp, k14.around.len()), (20, 10));
        assert_eq!(r.last().unwrap().k, 15);
        t.made(12, 1.25);
        assert_eq!((t.next, t.gone), (12, 11));
        assert!(t.ready(30, 1.25, true).is_err());
    }

    #[test]
    fn waits_for_a_frame_that_is_still_written() {
        let p = std::env::temp_dir().join(format!("fraglight_frame_{}.tga", std::process::id()));
        let mut b = vec![0u8; 18 + 2 * 3];
        (b[2], b[12], b[14], b[16]) = (2, 2, 1, 24);
        fs::write(&p, &b[..20]).unwrap();
        let (q, whole) = (p.clone(), b.clone());
        let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(120)); fs::write(q, whole).unwrap(); });
        assert_eq!(tga(&p).map(|i| (i.w, i.h)).unwrap(), (2, 1));
        t.join().unwrap();
        let _ = fs::remove_file(p);
    }

    #[test]
    fn depth_files_after_a_pause() {
        let mut t = Take::new(PathBuf::from("x"), &[], FPS, 0, Vec::new());
        t.zero = Some(1.0);
        t.cam = (0..12).map(|i| [1.0 + (i as f64 - 2.0) / 60.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 90.0]).collect();
        assert!(t.file("frdepth", 7).ends_with("00007.exr"));
        // off after raw frame 1, on after raw frame 5: file 2 is raw frame 6
        t.pauses = vec![(-1.0, 3.0), (5.0, 7.0)];
        assert!(t.file("frdepth", 6).ends_with("00002.exr") && t.file("frclean", 6).ends_with("00006.tga"));
        // and off again after raw frame 7, on after 9
        assert!(t.file("frdepth", 10).ends_with("00004.exr"));
        assert_eq!([0, 1, 5, 6, 7, 9, 10].map(|i| t.skipped(i).1), [false, false, true, false, false, true, false]);
    }

    #[test]
    fn camera_file_without_its_unfinished_line() {
        assert_eq!(cam_lines("advancedfx Cam\nversion 2\nDATA\n1 2 3 4 5 6 7 90\n2 2 3 4 5 6 7 9").len(), 1);
    }
}
