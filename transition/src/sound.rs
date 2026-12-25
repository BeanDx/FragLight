// The sound of the clip: the two games are crossfaded over every transition, and each of them has sounds of its own. With
// the arrows every piece clicks when they appear, hums while it is pulled away and thuds when the new one falls into its
// place. Where the time stands still, the game runs down like a tape.
use crate::clock::Clock;
use crate::style::Style;
use crate::{effects, encode};
use rayon::prelude::*;
use std::f64::consts::{PI, TAU};
use std::path::Path;

pub const RATE: f64 = 48000.0;
/// peak of the finished sound, dB; leaves the encoder some room
const PEAK: f64 = -1.5;
/// The pieces are never louder than this over the whole transition (rms, dB). They duck under the shots, so in a
/// loud moment they stay below it anyway.
const LOUDEST: f64 = -26.0;
/// sound of one piece, seconds from the beginning of the transition
pub struct Hit {
    pub start: f64,
    pub pull: f64,
    pub land: f64,
    /// share of the picture
    pub area: f64,
    /// where on the picture, 0 left to 1 right
    pub x: f64,
    pub weapon: bool,
}

/// a transition, in frames of the video
pub struct Change {
    pub start: usize,
    pub len: usize,
    pub style: Style,
    /// pieces of the one with the arrows
    pub hits: Vec<Hit>,
}

pub struct Mix<'a> {
    pub ffmpeg: &'a Path,
    pub sides: [&'a Path; 2],
    pub clock: &'a Clock,
    pub changes: Vec<Change>,
    /// movements of the line of a split screen, first frame and length
    pub air: Vec<(usize, usize)>,
    /// frames of the video
    pub frames: usize,
    pub music: Option<&'a Path>,
    /// loudness of the games
    pub game: f64,
    /// share of the first game for every frame, when it is not the changes that say which one is heard
    pub shares: Option<Vec<f64>>,
}

pub type Stereo = Vec<[f64; 2]>;

impl Mix<'_> {
    pub fn write(&self, out: &Path) -> Result<(), String> {
        let fps = self.clock.fps as f64;
        let sample = |frame: usize| frame * RATE as usize / fps as usize;
        let n = sample(self.frames);
        let ((a, b), music) = rayon::join(
            || rayon::join(|| self.game(0, n), || self.game(1, n)),
            || self.music.map_or(Ok(vec![]), |m| self.read(m)),
        );
        let game = self.crossfade(&a?, &b?);
        let mut extra: Stereo = vec![[0.0; 2]; n];
        for c in &self.changes {
            let at = |f: usize| sample(f).min(n);
            let mut own = if c.style == Style::Build { pieces(c) } else { effects::sound(c.style, c.len as f64 / fps) };
            own.truncate(n - at(c.start));
            let under = &game[at(c.start)..][..own.len()];
            if c.style == Style::Build {
                duck(&mut own, under, 3.0);
                let gain = level(LOUDEST - rms(&own[..own.len().min(at(c.len))])).min(1.0);
                own.iter_mut().flatten().for_each(|x| *x *= gain);
            } else {
                // the quiet ones are lifted to the others
                let gain = level(LOUDEST + 1.0 - rms(&own[..own.len().min(at(c.len))])).clamp(1.0, 1.9);
                own.iter_mut().flatten().for_each(|x| *x *= gain);
                duck(&mut own, under, 1.0);
            }
            for (e, o) in extra[at(c.start)..].iter_mut().zip(own) {
                e[0] += o[0];
                e[1] += o[1];
            }
        }
        for (start, len) in &self.air {
            let from = sample(*start).min(n);
            for (e, o) in extra[from..].iter_mut().zip(effects::air(*len as f64 / fps)) {
                e[0] += o[0];
                e[1] += o[1];
            }
        }
        let mut mix: Stereo =
            game.iter().zip(&extra).map(|(g, p)| [0, 1].map(|i| (g[i] + p[i]) * self.game)).collect();
        for (m, t) in mix.iter_mut().zip(&music?) {
            m[0] += t[0];
            m[1] += t[1];
        }
        limit(&mut mix);
        std::fs::write(out, wav(&mix)).map_err(|e| format!("cannot write {}: {e}", out.display()))
    }

    fn read(&self, file: &Path) -> Result<Stereo, String> {
        let raw = encode::samples(self.ffmpeg, file, RATE as u32)?;
        Ok(raw.chunks_exact(2).map(|q| [q[0] as f64, q[1] as f64]).collect())
    }

    /// a game in the time of the video
    fn game(&self, side: usize, n: usize) -> Result<Stereo, String> {
        let raw = self.read(self.sides[side])?;
        let per = RATE / self.clock.fps as f64;
        let at = |p: f64| {
            let (i, k) = (p.max(0.0) as usize, p.max(0.0).fract());
            let v = |i: usize| raw.get(i).copied().unwrap_or_default();
            if k < 1e-6 { v(i) } else { [0, 1].map(|c| v(i)[c] * (1.0 - k) + v(i + 1)[c] * k) }
        };
        // when the time runs down, the sound gets lower and quieter with it, like a tape that is stopped
        let one = |i: usize| {
            let (rec, speed) = self.clock.exact(i as f64 / per);
            let loud = if speed < 0.5 { (speed * 2.0).powf(0.7) } else { 1.0 };
            at(rec * per).map(|v| v * loud)
        };
        Ok((0..n).into_par_iter().map(one).collect())
    }

    fn crossfade(&self, a: &Stereo, b: &Stereo) -> Stereo {
        let dot = |a: &Stereo, b: &Stereo| a.iter().zip(b).map(|(a, b)| a[0] * b[0] + a[1] * b[1]).sum::<f64>();
        // different recordings add up like noise and need equal power; the same recording is faded evenly
        let alike = dot(a, b) / (dot(a, a) * dot(b, b)).sqrt().max(1e-9) > 0.6;
        let fps = self.clock.fps as f64;
        let share = |i: usize| -> f64 {
            let t = i as f64 / RATE;
            if let Some(s) = &self.shares {
                let k = t * fps;
                let v = |i: usize| s.get(i).or(s.last()).copied().unwrap_or(1.0);
                return 1.0 - (v(k as usize) * (1.0 - k.fract()) + v(k as usize + 1) * k.fract());
            }
            let (mut k, mut to) = (0.0, 1.0);
            for c in &self.changes {
                let (start, len) = (c.start as f64 / fps, c.len as f64 / fps);
                if t < start {
                    break;
                }
                let u = ((t - start) / len - 0.2) / 0.6;
                k = (1.0 - to) + (2.0 * to - 1.0) * u.clamp(0.0, 1.0);
                to = 1.0 - to;
            }
            k
        };
        let fade = |(i, (a, b)): (usize, (&[f64; 2], &[f64; 2]))| {
            let k = share(i);
            let (p, q) = if alike { (1.0 - k, k) } else { ((k * PI / 2.0).cos(), (k * PI / 2.0).sin()) };
            [a[0] * p + b[0] * q, a[1] * p + b[1] * q]
        };
        a.iter().zip(b).enumerate().map(fade).collect()
    }
}

/// a sound at a second of a track, `pan` 0 left to 1 right
pub fn put(s: &mut Stereo, x: &[f64], at: f64, pan: f64, gain: f64) {
    if at < 0.0 {
        return;
    }
    let p = (0.5 + (pan - 0.5) * 0.75).clamp(0.0, 1.0) * PI / 2.0;
    let i = (at * RATE) as usize;
    if s.len() < i + x.len() {
        s.resize(i + x.len(), [0.0; 2])
    }
    for (s, x) in s[i..].iter_mut().zip(x) {
        s[0] += x * gain * p.cos() * 1.2;
        s[1] += x * gain * p.sin() * 1.2;
    }
}

fn pieces(c: &Change) -> Stereo {
    let mut s = vec![];
    let mut rng = Rng(0x2545F4914F6CDD1D);
    for q in &c.hits {
        let r = rng.even();
        let size = (q.area / 0.06).sqrt().min(1.0);
        let big = 0.35 + 0.65 * size;
        let pitch = 0.92 + 0.16 * r;
        let heavy = |k: f64| if q.weapon { k } else { 1.0 };
        put(&mut s, &click(0.85 + 0.35 * r), q.start, q.x, 0.045 * (0.6 + 0.4 * size));
        let hum = motor((1.25 - 0.4 * size) * pitch, 0.12 + 0.05 * size, &mut rng);
        put(&mut s, &hum, q.pull - 0.02, q.x, 0.050 * big * heavy(1.5));
        put(&mut s, &thud(pitch, size, &mut rng), q.land - 0.012, q.x, 0.15 * big * heavy(1.4));
        if q.weapon {
            put(&mut s, &clack(1.0, &mut rng), q.land - 0.012, q.x, 0.12);
            put(&mut s, &clack(1.35, &mut rng), q.land + 0.055, q.x, 0.07);
        }
    }
    s
}

/// the same noise for the same clip
pub struct Rng(pub u64);

impl Rng {
    /// 0..1
    pub fn even(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    /// normal distribution
    pub fn noise(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| (-2.0 * (1.0 - self.even()).ln()).sqrt() * (TAU * self.even()).cos()).collect()
    }
}

pub fn times(sec: f64) -> impl Iterator<Item = f64> {
    (0..(sec * RATE) as usize).map(|i| i as f64 / RATE)
}

/// one pole low pass
pub fn low(x: &[f64], freq: f64) -> Vec<f64> {
    let k = 1.0 - (-TAU * freq / RATE).exp();
    let mut s = 0.0;
    x.iter()
        .map(|v| {
            s += k * (v - s);
            s
        })
        .collect()
}

/// phase of a tone with a changing frequency
pub fn phase(freq: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut p = 0.0;
    freq.map(|f| {
        p += TAU * f / RATE;
        p
    })
    .collect()
}

pub fn click(p: f64) -> Vec<f64> {
    let tone = |f: f64, t: f64, fall: f64| (TAU * f * p * t).sin() * (-t * fall).exp();
    times(0.022).map(|t| tone(2600.0, t, 330.0) + 0.5 * tone(4100.0, t, 520.0)).collect()
}

pub fn motor(p: f64, len: f64, rng: &mut Rng) -> Vec<f64> {
    let ph = phase(times(len).map(|t| (170.0 + 260.0 * (PI * (t / len).min(1.0)).sin().max(0.0).powf(0.8)) * p));
    let tone = |p: &f64| p.sin().signum() * 0.35 + (p * 2.01).sin() * 0.4 + (p * 5.03).sin() * 0.18;
    let tone = low(&ph.iter().map(tone).collect::<Vec<_>>(), 2300.0);
    let hiss = low(&rng.noise(ph.len()), 3800.0);
    let ends = |t: f64| (t / 0.008).min(1.0) * ((len - t) / 0.03).min(1.0);
    times(len).zip(tone.iter().zip(hiss)).map(|(t, (a, b))| (a + b * 0.22) * ends(t)).collect()
}

/// `size` 0..1
pub fn thud(p: f64, size: f64, rng: &mut Rng) -> Vec<f64> {
    let len = 0.17;
    let ph = phase(times(len).map(|t| (62.0 + 70.0 * (1.0 - size)) * p * (1.0 + 1.6 * (-t * 70.0).exp())));
    let hiss = rng.noise(ph.len());
    let (dull, bright) = (low(&hiss, 1500.0), low(&hiss, 3000.0));
    let one = |(i, t): (usize, f64)| {
        ph[i].sin() * (-t * (30.0 - 12.0 * size)).exp()
            + dull[i] * (-t * 110.0).exp() * 1.5
            + (hiss[i] - bright[i]) * (-t * 420.0).exp() * 0.22
    };
    times(len).enumerate().map(one).collect()
}

/// metal, for the weapon
pub fn clack(p: f64, rng: &mut Rng) -> Vec<f64> {
    let tones = [(1240.0, 0.5, 45.0), (2210.0, 0.4, 60.0), (3370.0, 0.3, 75.0), (520.0, 0.6, 38.0)];
    let len = 0.2;
    let hiss = rng.noise((len * RATE) as usize);
    let ring = |t: f64| tones.iter().map(|(f, g, q)| g * (TAU * f * p * t).sin() * (-t * q).exp()).sum::<f64>();
    times(len).zip(hiss).map(|(t, h)| ring(t) + h * (-t * 260.0).exp() * 0.6).collect()
}

fn peak(v: &[[f64; 2]]) -> f64 {
    v.iter().flatten().fold(0.0, |a, x| a.max(x.abs()))
}

fn rms(v: &[[f64; 2]]) -> f64 {
    let sum: f64 = v.iter().flatten().map(|x| x * x).sum();
    20.0 * (sum / (v.len().max(1) * 2) as f64).sqrt().max(1e-9).log10()
}

fn level(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// the shots stay on top: the pieces duck under a loud game
fn duck(pieces: &mut Stereo, game: &[[f64; 2]], much: f64) {
    let block = (0.004 * RATE) as usize;
    let mut hold = 0.0f64;
    for (p, g) in pieces.chunks_mut(block).zip(game.chunks(block)) {
        hold = peak(g).max(hold * 0.93);
        p.iter_mut().flatten().for_each(|x| *x /= 1.0 + much * hold);
    }
}

/// nothing over PEAK: looks ahead, holds, comes back slowly
fn limit(mix: &mut Stereo) {
    let (top, block, width) = (level(PEAK), (0.001 * RATE) as usize, 6);
    let mut gain: Vec<f64> = mix.chunks(block).map(|c| (top / peak(c).max(1e-9)).min(1.0)).collect();
    gain.push(1.0);
    let n = gain.len();
    let around = |i: usize| i.saturating_sub(width)..(i + width + 1).min(n);
    let mut g: Vec<f64> = (0..n).map(|i| gain[around(i)].iter().copied().fold(1.0, f64::min)).collect();
    for i in 1..n {
        g[i] = g[i].min(g[i - 1] + (1.0 - g[i - 1]) * 0.012 + 1e-5)
    }
    let near = |i: usize| (0..=2 * width).map(|j| g[(i + j).saturating_sub(width).min(n - 1)]).sum::<f64>();
    let soft: Vec<f64> = (0..n).map(|i| near(i) / (2 * width + 1) as f64).collect();
    for (i, s) in mix.iter_mut().enumerate() {
        let x = (i as f64 / block as f64 - 0.5).clamp(0.0, (n - 1) as f64);
        let (j, k) = (x as usize, x.fract());
        let gain = soft[j] + (soft[(j + 1).min(n - 1)] - soft[j]) * k;
        s.iter_mut().for_each(|v| *v = (*v * gain).clamp(-top, top));
    }
}

/// 16 bit stereo
fn wav(mix: &Stereo) -> Vec<u8> {
    let size = mix.len() as u32 * 4;
    let mut v = Vec::with_capacity(44 + size as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + size).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    for x in [1u16, 2] {
        v.extend_from_slice(&x.to_le_bytes())
    }
    v.extend_from_slice(&(RATE as u32).to_le_bytes());
    v.extend_from_slice(&(RATE as u32 * 4).to_le_bytes());
    for x in [4u16, 16] {
        v.extend_from_slice(&x.to_le_bytes())
    }
    v.extend_from_slice(b"data");
    v.extend_from_slice(&size.to_le_bytes());
    for x in mix.iter().flatten() {
        v.extend_from_slice(&((x * 32767.0).round() as i16).to_le_bytes())
    }
    v
}
