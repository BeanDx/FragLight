// Pictures of the CS2 half: the depth and HUD layers of the switches, and the motion blur of the frames
// between them.
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Read};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;

use rayon::prelude::*;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};

/// Depth further than this is stored as this
pub const FAR: f32 = 16384.0;
const THREADS: usize = 10;

/// sRGB byte to linear light and back
static DEC: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let x = i as f32 / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    })
});
static ENC: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..=65535).map(|i| i as f32 / 65535.0).map(|x| if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }).collect()
});

fn enc(x: f32) -> f32 {
    ENC[(x.clamp(0.0, 1.0) * 65535.0 + 0.5) as usize]
}

/// Runs `f` for 0..n on several threads; stops at the first error
pub fn parallel(n: usize, f: &(dyn Fn(usize) -> Result<(), String> + Sync)) -> Result<(), String> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS).build().map_err(|e| e.to_string())?;
    pool.install(|| (0..n).into_par_iter().try_for_each(f))
}

fn save(p: &Path, data: &[u8], (w, h): (usize, usize), color: ExtendedColorType) -> Result<(), String> {
    let f = File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
    PngEncoder::new_with_quality(BufWriter::new(f), CompressionType::Fast, FilterType::Adaptive)
        .write_image(data, w as u32, h as u32, color)
        .map_err(|e| format!("{}: {e}", p.display()))
}

fn load(p: &Path, (w, h): (usize, usize)) -> Result<Vec<u8>, String> {
    let i = image::open(p).map_err(|e| format!("{}: {e}", p.display()))?.into_rgb8();
    if (i.width() as usize, i.height() as usize) != (w, h) {
        return Err(format!("{}: {}x{}, not {w}x{h}", p.display(), i.width(), i.height()));
    }
    Ok(i.into_raw())
}

// ---- depth ----

/// The one float channel of a zip-compressed EXR
fn exr(b: &[u8]) -> Option<(usize, usize, Vec<f32>)> {
    let int = |o: usize| Some(i32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
    let text = |o: usize| Some(&b[o..o + b.get(o..)?.iter().position(|c| *c == 0)?]);
    let (mut o, mut size, mut good) = (8, None, (false, false));
    while *b.get(o)? != 0 {
        let name = text(o)?;
        o += name.len() + 1;
        o += text(o)?.len() + 1;
        let len = usize::try_from(int(o)?).ok()?;
        o += 4;
        match name {
            b"dataWindow" => size = Some([int(o)?, int(o + 4)?, int(o + 8)?, int(o + 12)?]),
            b"compression" => good.0 = b[o] == 3,
            b"channels" => good.1 = b.get(o..o + 3)? == b"Z\0\x02",
            _ => {}
        }
        o += len;
    }
    o += 1;
    let [x0, y0, x1, y1] = size?;
    if good != (true, true) || x1 < x0 || y1 < y0 { return None; }
    let (w, h) = ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize);
    let mut out = vec![0f32; w * h];
    for i in 0..h.div_ceil(16) {
        let at = u64::from_le_bytes(b.get(o + i * 8..o + i * 8 + 8)?.try_into().ok()?) as usize;
        let y = usize::try_from(int(at)? - y0).ok()?;
        let packed = b.get(at + 8..at + 8 + int(at + 4)? as usize)?;
        let len = 16.min(h.checked_sub(y)?) * w * 4;
        let raw = if packed.len() < len {
            let mut v = Vec::with_capacity(len);
            flate2::read::ZlibDecoder::new(packed).read_to_end(&mut v).ok()?;
            if v.len() != len { return None; }
            for k in 1..len { v[k] = v[k].wrapping_add(v[k - 1]).wrapping_sub(128); }
            let (a, z) = v.split_at(len.div_ceil(2));
            (0..len).map(|k| if k % 2 == 0 { a[k / 2] } else { z[k / 2] }).collect()
        } else {
            packed.get(..len)?.to_vec()
        };
        for (d, s) in out[y * w..].iter_mut().zip(raw.chunks_exact(4)) {
            *d = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        }
    }
    Some((w, h, out))
}

/// EXR with distances in units -> 16-bit PNG on a logarithmic scale
pub fn depth(src: &Path, dst: &Path, size: (usize, usize)) -> Result<(), String> {
    let b = fs::read(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let (w, h, z) = exr(&b).ok_or_else(|| format!("{}: not a depth picture", src.display()))?;
    if (w, h) != size { return Err(format!("{}: {w}x{h}", src.display())); }
    let k = 65535.0 / (FAR as f64).ln_1p();
    let px: Vec<u8> = z.iter().flat_map(|d| (((d.clamp(0.0, FAR) as f64).ln_1p() * k).round() as u16).to_ne_bytes()).collect();
    save(dst, &px, size, ExtendedColorType::L16)
}

// ---- HUD layers ----

/// Largest channel of |a - b| after a small gaussian blur: every pass of the game is dithered in its own way
fn soft_diff(a: &[f32], b: &[f32], (w, h): (usize, usize)) -> Vec<f32> {
    let sigma = h as f32 / 480.0;
    let r = ((sigma * 8.0 + 1.0).round() as usize | 1) / 2;
    let mut k: Vec<f32> = (0..=2 * r).map(|i| (-(i as f32 - r as f32).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    k.iter_mut().for_each(|x| *x /= sum);
    let mirror = |i: isize, n: usize| (if i < 0 { -i } else if i >= n as isize { 2 * n as isize - 2 - i } else { i }) as usize;
    let mut row = vec![0f32; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            for (i, k) in k.iter().enumerate() {
                let s = (y * w + mirror(x as isize + i as isize - r as isize, w)) * 3;
                for c in 0..3 { row[(y * w + x) * 3 + c] += k * (a[s + c] - b[s + c]); }
            }
        }
    }
    let mut out = vec![0f32; w * h];
    let mut line = vec![0f32; w * 3];
    for y in 0..h {
        line.fill(0.0);
        for (i, k) in k.iter().enumerate() {
            let s = mirror(y as isize + i as isize - r as isize, h) * w * 3;
            for (d, v) in line.iter_mut().zip(&row[s..s + w * 3]) { *d += k * v; }
        }
        for (d, v) in out[y * w..].iter_mut().zip(line.chunks_exact(3)) { *d = v[0].abs().max(v[1].abs()).max(v[2].abs()); }
    }
    out
}

/// Grows the mask by `r` pixels to every side (a square)
fn grow(mask: &[bool], (w, h): (usize, usize), r: usize) -> Vec<bool> {
    let pass = |src: &[bool], n: usize, step: usize, lines: usize, jump: usize| {
        let mut out = vec![false; src.len()];
        for l in 0..lines {
            let mut end = 0;
            for i in 0..n + r {
                if i < n && src[l * jump + i * step] { end = i + 2 * r + 1; }
                if i >= r && i < end { out[l * jump + (i - r) * step] = true; }
            }
        }
        out
    };
    let rows = pass(mask, w, 1, h, w);
    pass(&rows, h, w, w, 1)
}

/// color/, hudlayer/ and hudlinear/ of one frame from its pictures: finished, without the HUD, the HUD on
/// black and on white.
/// The game blends its HUD in linear light: finished = K + T * scene, where K is the HUD on black and T,
/// how much of the scene is seen, comes from the HUD on white. hudlinear/ keeps K and T as they are;
/// hudlayer/ is made from them for ordinary alpha blending: exact on black, fitted on middle gray.
pub fn layers(files: &[PathBuf; 4], out: &Path, name: &str, size: (usize, usize)) -> Result<(), String> {
    let (w, h) = size;
    let (hud, clean, black, white) = (load(&files[0], size)?, load(&files[1], size)?, load(&files[2], size)?, load(&files[3], size)?);
    let seen = through(&black, &white);
    // The clean pass is taken before the edge smoothing, so where the HUD only shades the scene the scene is
    // taken out of the finished frame. Not next to HUD elements: the kill feed slides between the passes.
    let found: Vec<f32> = (0..w * h * 3).map(|i| enc(DEC[hud[i] as usize] / seen[i / 3].max(0.05))).collect();
    let mut color: Vec<f32> = clean.iter().map(|v| *v as f32 / 255.0).collect();
    let near = grow(&(0..w * h).map(|i| px(&black, i) != [0; 3]).collect::<Vec<_>>(), size, (h / 15 | 1) / 2);
    let apart = soft_diff(&found, &color, size);
    for i in 0..w * h {
        if !near[i] && seen[i] > 0.2 && apart[i] < 14.0 / 255.0 {
            color[i * 3..i * 3 + 3].copy_from_slice(&found[i * 3..i * 3 + 3]);
        }
    }
    let color: Vec<u8> = color.iter().map(|v| (v * 255.0).round() as u8).collect();
    save(&out.join("color").join(name), &color, size, ExtendedColorType::Rgb8)?;
    save_hud(&black, &seen, out, name, size)
}

/// hudlayer/ and hudlinear/ of one frame from the HUD on black and on white
pub fn hud(black: &Path, white: &Path, out: &Path, name: &str, size: (usize, usize)) -> Result<(), String> {
    let (black, white) = (load(black, size)?, load(white, size)?);
    save_hud(&black, &through(&black, &white), out, name, size)
}

fn px(b: &[u8], i: usize) -> [u8; 3] {
    [b[i * 3], b[i * 3 + 1], b[i * 3 + 2]]
}

/// How much of the scene is seen through the HUD, for every pixel
fn through(black: &[u8], white: &[u8]) -> Vec<f32> {
    let one = |(k, v): (&[u8], &[u8])| {
        let t = (0..3).map(|c| DEC[v[c] as usize] - DEC[k[c] as usize]).fold(0f32, f32::max).min(1.0);
        if t > 0.985 { 1.0 } else { (t * 255.0).round() / 255.0 }
    };
    black.chunks_exact(3).zip(white.chunks_exact(3)).map(one).collect()
}

fn save_hud(black: &[u8], seen: &[f32], out: &Path, name: &str, size: (usize, usize)) -> Result<(), String> {
    let (w, h) = size;
    let (mut layer, mut linear) = (Vec::with_capacity(w * h * 4), Vec::with_capacity(w * h * 4));
    for (i, t) in seen.iter().enumerate() {
        let k = px(black, i);
        linear.extend([k[0], k[1], k[2], (t * 255.0).round() as u8]);
        if *t >= 1.0 && k == [0; 3] {
            layer.extend([0; 4]);
            continue;
        }
        const GRAY: f32 = 0.21404; // sRGB 0.5 in linear light
        let through = k.iter().map(|k| enc(DEC[*k as usize] + t * GRAY) - *k as f32 / 255.0).sum::<f32>() / 3.0 / 0.5;
        let top = k.iter().max().map_or(0.0, |k| *k as f32 / 255.0);
        let a = ((1.0 - through).clamp(0.0, 1.0).max(top) * 255.0 - 0.01).ceil().clamp(0.0, 255.0);
        layer.extend(k.map(|k| if a > 0.0 { (k as f32 / a).min(1.0) * 255.0 } else { 0.0 }.round() as u8));
        layer.push(a as u8);
    }
    save(&out.join("hudlayer").join(name), &layer, size, ExtendedColorType::Rgba8)?;
    save(&out.join("hudlinear").join(name), &linear, size, ExtendedColorType::Rgba8)
}

// ---- motion blur ----

/// Time steps in a 60th of a second: every recording rate divides it
pub const UNIT: i64 = 48;

/// How much a moment `d` video frames away from a frame counts in it, for an exposure of `blur` video
/// frames: a box centred on the frame, with a cosine slope over 20% of its length at both ends
pub fn weight(d: f32, blur: f32) -> f32 {
    let u = d.abs() / (blur / 2.0);
    if u >= 1.0 { 0.0 } else if u <= 0.6 { 1.0 } else { 0.5 + 0.5 * (std::f32::consts::PI * (u - 0.6) / 0.4).cos() }
}

/// What the receiver needs to turn the recorded frames into blurred video frames
#[derive(Clone)]
pub struct Blur {
    /// exposure in video frames
    pub blur: f32,
    /// time steps in a video frame
    pub unit: i64,
    /// recordings that come one after another: first frame and distance of the frames, in time steps
    pub takes: Vec<(i64, i64)>,
    /// video frames that are written, in their order
    pub frames: Vec<usize>,
    pub size: (usize, usize),
    pub dir: PathBuf,
    /// whether a video frame is saved unblurred too, if it is recorded, and the folder for them
    pub sharp: (Vec<bool>, PathBuf),
    /// how far the picture moves in a video frame because the player turns, pixels to the right and down
    pub turns: Vec<(f64, f64)>,
}

/// The next recording's connection; None when the game is done and nobody waits
fn connection(l: &TcpListener, stop: &AtomicBool) -> Result<Option<TcpStream>, String> {
    l.set_nonblocking(true).map_err(|e| e.to_string())?;
    loop {
        let last = stop.load(Ordering::SeqCst);
        if let Ok((s, _)) = l.accept() {
            s.set_nonblocking(false).map_err(|e| e.to_string())?;
            return Ok(Some(s));
        }
        if last { return Ok(None); }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A video frame in the making: sum of the recorded ones in linear light, and of their weights
struct Sum {
    k: usize,
    light: Vec<f32>,
    weight: f32,
    /// longest time between two of its recorded frames, in time steps
    step: i64,
    /// darkest and brightest value so far. Empty: the gaps between the recorded frames are too short to see
    range: Vec<[u8; 2]>,
}

/// Gaps up to this long aren't filled, pixels
const GAP: f64 = 1.2;

/// Fills the gaps between the recorded frames on a turn: mean of the light along the way of the picture from one frame to
/// the next. What stood still all the time, the HUD first of all, stays as sharp as it is and isn't smeared into the rest
fn fill(light: &[f32], range: &[[u8; 2]], (w, h): (usize, usize), (dx, dy): (f64, f64)) -> Vec<f32> {
    // the picture is dithered: a small difference is none
    let moved: Vec<f32> = range.chunks_exact(3).map(|p| p.iter().map(|r| r[1] - r[0]).max().map_or(0.0, |d| ((d as f32 - 5.0) / 10.0).clamp(0.0, 1.0))).collect();
    let n = dx.hypot(dy).ceil().clamp(2.0, 16.0) as i64;
    let at = |i: i64, d: f64| (d * ((i as f64 + 0.5) / n as f64 - 0.5) + 0.5).floor() as i64;
    let taps: Vec<(i64, i64)> = (0..n).map(|i| (at(i, dx), at(i, dy))).collect();
    let mut out = light.to_vec();
    for y in 0..h {
        for x in (0..w).filter(|x| moved[y * w + x] > 0.0) {
            let i = y * w + x;
            let (mut sum, mut all) = ([0f32; 3], 0f32);
            for (sx, sy) in &taps {
                let p = (y as i64 + sy).clamp(0, h as i64 - 1) as usize * w + (x as i64 + sx).clamp(0, w as i64 - 1) as usize;
                let m = moved[p];
                all += m;
                for c in 0..3 { sum[c] += light[p * 3 + c] * m; }
            }
            if all <= 0.0 { continue; }
            for c in 0..3 { out[i * 3 + c] += (sum[c] / all - light[i * 3 + c]) * moved[i]; }
        }
    }
    out
}

fn add(sums: &mut VecDeque<Sum>, frame: &[u8], (at, step): (i64, i64), unit: i64, blur: f32) {
    const BLOCK: usize = 1 << 16;
    for s in sums {
        let w = weight((at - s.k as i64 * unit) as f32 / unit as f32, blur) * step as f32;
        if w == 0.0 { continue; }
        s.weight += w;
        s.step = s.step.max(step);
        let lut = DEC.map(|v| v * w);
        s.light.par_chunks_mut(BLOCK).zip(frame.par_chunks(BLOCK)).for_each(|(a, f)| {
            for (a, v) in a.iter_mut().zip(f) { *a += lut[*v as usize]; }
        });
        if s.range.is_empty() { continue; }
        s.range.par_chunks_mut(BLOCK).zip(frame.par_chunks(BLOCK)).for_each(|(r, f)| {
            for (r, v) in r.iter_mut().zip(f) { *r = [r[0].min(*v), r[1].max(*v)]; }
        });
    }
}

/// Takes raw rgb24 frames from the recording ffmpegs until the last one closes its connection and writes the
/// blurred video frames. `done` counts the frames that came in. Returns how many blurred frames were written.
pub fn receive(l: TcpListener, b: &Blur, stop: &AtomicBool, done: &AtomicUsize) -> Result<usize, String> {
    type Task = Box<dyn FnOnce() -> Result<(), String> + Send>;
    fs::create_dir_all(&b.sharp.1).map_err(|e| e.to_string())?;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS).build().map_err(|e| e.to_string())?;
    let bad = Mutex::new(None);
    let written = AtomicUsize::new(0);
    // pictures on their way to the disk; a full channel holds the recording up
    let (tx, rx) = mpsc::sync_channel::<Task>(THREADS);
    let rx = Mutex::new(rx);
    let unit = b.unit;
    let half = (b.blur * unit as f32 / 2.0).ceil() as i64;
    let len = b.size.0 * b.size.1 * 3;
    std::thread::scope(|sc| {
        for _ in 0..THREADS / 2 {
            sc.spawn(|| {
                loop {
                    let Ok(task) = ({ rx.lock().unwrap().recv() }) else { return };
                    if let Err(e) = task() { bad.lock().unwrap().get_or_insert(e); }
                }
            });
        }
        let tx = tx;
        let mut sums: VecDeque<Sum> = VecDeque::new();
        let mut next = b.frames.iter().copied().peekable();
        // what a whole exposure adds up to
        let whole: f32 = (-half..=half).map(|d| weight(d as f32 / unit as f32, b.blur)).sum();
        let mut f = vec![0u8; len];
        for &(first, step) in &b.takes {
            let mut s = match connection(&l, stop) {
                Ok(Some(s)) => s,
                Ok(None) => break,
                Err(e) => { bad.lock().unwrap().get_or_insert(e); break }
            };
            for at in (0..).map(|i| first + i * step) {
                // everything that comes is read, also past the last frame: ffmpeg must not see a closed connection
                if s.read_exact(&mut f).is_err() { break; }
                done.fetch_add(1, Ordering::Relaxed);
                while let Some(k) = next.next_if(|k| *k as i64 * unit - half <= at) {
                    let turn = b.turns.get(k).map_or(0.0, |t| t.0.hypot(t.1));
                    let range = if turn * step as f64 / unit as f64 > GAP { vec![[255, 0]; len] } else { Vec::new() };
                    sums.push_back(Sum { k, light: vec![0.0; len], weight: 0.0, step, range });
                }
                while sums.front().is_some_and(|s| s.k as i64 * unit + half <= at) {
                    let Some(s) = sums.pop_front() else { break };
                    if s.weight < whole * 0.9 { log::warn!("cs2: frame {} has only {:.0}% of its exposure", s.k, s.weight / whole * 100.0); }
                    if s.weight <= 0.0 { continue; }
                    let (path, size) = (b.dir.join(format!("{:05}.png", s.k)), b.size);
                    let way = b.turns.get(s.k).map_or((0.0, 0.0), |t| (t.0 * s.step as f64 / unit as f64, t.1 * s.step as f64 / unit as f64));
                    written.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(Box::new(move || {
                        let light = if s.range.is_empty() { s.light } else { fill(&s.light, &s.range, size, way) };
                        let px: Vec<u8> = light.iter().map(|v| (enc(v / s.weight) * 255.0).round() as u8).collect();
                        save(&path, &px, size, ExtendedColorType::Rgb8)
                    }));
                }
                pool.install(|| add(&mut sums, &f, (at, step), unit, b.blur));
                if at % unit == 0 && at >= 0 && b.sharp.0.get((at / unit) as usize) == Some(&true) {
                    let (path, px, size) = (b.sharp.1.join(format!("{:05}.png", at / unit)), f.clone(), b.size);
                    let _ = tx.send(Box::new(move || save(&path, &px, size, ExtendedColorType::Rgb8)));
                }
            }
        }
    });
    match bad.into_inner().unwrap() {
        Some(e) => Err(e),
        None => Ok(written.into_inner()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn exposure_is_centred_and_soft_at_the_ends() {
        // 2.5 frames long: flat up to 0.75 from the middle, over at 1.25, half way at 1
        for (d, w) in [(0.0, 1.0), (0.74, 1.0), (1.0, 0.5), (1.25, 0.0), (2.0, 0.0)] {
            assert!((weight(d, 2.5) - w).abs() < 1e-5 && weight(d, 2.5) == weight(-d, 2.5), "{d}");
        }
    }

    #[test]
    fn a_turn_is_filled_without_the_hud() {
        // a row with bright lines four pixels apart that came from single frames, and a white letter that stood still
        let light: Vec<f32> = (0..24).flat_map(|x| [if x == 12 || x % 4 == 1 { 1.0 } else { 0.0 }; 3]).collect();
        let range: Vec<[u8; 2]> = (0..24).flat_map(|x| [if x == 12 { [255, 255] } else { [0, 255] }; 3]).collect();
        let out = fill(&light, &range, (24, 1), (4.0, 0.0));
        assert_eq!(out[12 * 3], 1.0);
        assert!((3..9).chain(16..21).all(|x| (out[x * 3] - 0.25).abs() < 1e-6), "{out:?}");
        assert!([10, 11, 13, 14].iter().all(|x| out[x * 3] < 0.4), "the letter has no halo: {out:?}");
    }

    #[test]
    fn mask_grows_to_a_square() {
        let mut m = vec![false; 9 * 7];
        m[3 * 9 + 1] = true;
        let g = grow(&m, (9, 7), 2);
        for y in 0..7 { for x in 0..9 { assert_eq!(g[y * 9 + x], (1..=5).contains(&y) && x <= 3, "{x} {y}"); } }
    }

    #[test]
    fn blurred_frames_come_from_the_right_places() {
        let dir = std::env::temp_dir().join("fl_csgo_blur_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        // white from 0.75 to 1.25; the first recording has 4 frames per video frame, the second 12
        let takes = vec![(-2 * UNIT, UNIT / 4), (UNIT, UNIT / 12)];
        let b = Blur { blur: 1.0, unit: UNIT, takes: takes.clone(), frames: vec![0, 1, 2], size: (8, 4), dir: dir.clone(), sharp: ([vec![false], vec![true; 8]].concat(), dir.join("sharp")), turns: Vec::new() };
        let t = std::thread::spawn(move || {
            for ((first, step), end) in takes.into_iter().zip([UNIT, 4 * UNIT]) {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                for at in (first..end).step_by(step as usize) { s.write_all(&[if (at - UNIT).abs() <= UNIT / 4 { 255 } else { 0 }; 8 * 4 * 3]).unwrap(); }
            }
        });
        let n = receive(l, &b, &AtomicBool::new(false), &AtomicUsize::new(0)).unwrap();
        t.join().unwrap();
        let px = |p: String| load(&dir.join(p), (8, 4)).unwrap()[0];
        let v: Vec<u8> = (0..3).map(|k| px(format!("{k:05}.png"))).collect();
        let sharp: Vec<u8> = (1..3).map(|k| px(format!("sharp/{k:05}.png"))).collect();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(sharp, [255, 0]);
        assert_eq!((n, v[0], v[2]), (3, 0, 0));
        // every recorded frame counts for the time it covers
        let sum = |lit: bool| {
            let part = |from: i64, to: i64, step: i64| (from..to).step_by(step as usize).filter(|d| !lit || d.abs() <= UNIT / 4).map(|d| weight(d as f32 / UNIT as f32, 1.0) * step as f32).sum::<f32>();
            part(-UNIT, 0, 12) + part(0, UNIT, 4)
        };
        assert_eq!(v[1], (enc(sum(true) / sum(false)) * 255.0).round() as u8);
    }
}
