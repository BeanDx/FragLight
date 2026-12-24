// Rhythm and shape of a track: where the beats and bars are, how loud it is, which parts are quiet and
// where it opens up. Beats come from spectral flux, a tempo that may drift (tempogram + Viterbi) and dynamic
// programming; then every beat is moved onto the attack heard in the samples, as the frames of the
// spectrum are too coarse for kills that have to land on it.
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Raised when the results change, so that cached ones are thrown away
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub from: f64,
    pub to: f64,
    /// loudness next to the loudest part of the track, 0..1
    pub energy: f32,
    pub loud: bool,
}

/// Rhythm and shape of a whole track, all times in seconds from its start
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Analysis {
    pub version: u32,
    pub secs: f64,
    pub beats: Vec<f64>,
    /// how hard every beat hits, 0..1, same length as beats
    pub strength: Vec<f32>,
    /// indices into beats where bars start
    pub bars: Vec<usize>,
    pub bpm: f64,
    /// how sure the beats are, 0..1
    pub confidence: f32,
    /// loudness of the whole track in dB, for evening tracks out (gated RMS, about LUFS)
    pub loudness: f32,
    /// loudness every 0.1 s in dB
    pub curve: Vec<f32>,
    pub sections: Vec<Section>,
    /// where the track opens up, the strongest one first; always on a beat
    pub drops: Vec<f64>,
}

/// Everything about rhythm works at this rate, other rates are resampled
const SR: f64 = 22050.0;
const WIN: usize = 1024;
const HOP: usize = 128;
const FPS: f64 = SR / HOP as f64;
/// quietest value of the curve, also what silence reads as
const FLOOR_DB: f32 = -90.0;
const MIN_BPM: f64 = 60.0;
const MAX_BPM: f64 = 200.0;
/// decides between a tempo and its half or double; a bit over the usual 120, as phonk, trap and drum and bass are
const LIKELY_BPM: f64 = 140.0;
/// neighbouring tempo states differ by this much
const TEMPO_STEP: f64 = 0.005;
/// chroma is only needed per beat, every CHROMA_EVERY-th frame is plenty
const CHROMA_EVERY: usize = 4;

/// pcm is mono
pub fn analyze(pcm: &[f32], rate: u32) -> Analysis {
    let mut a = Analysis { version: VERSION, loudness: FLOOR_DB, ..Default::default() };
    if pcm.is_empty() || rate == 0 {
        return a;
    }
    // one broken sample must not spread through the filters
    let pcm: Vec<f32> = pcm.iter().map(|v| if v.is_finite() { v.clamp(-8.0, 8.0) } else { 0.0 }).collect();
    a.secs = pcm.len() as f64 / rate as f64;
    (a.loudness, a.curve) = loudness(&pcm, rate as f64);
    let quiet = [Section { from: 0.0, to: a.secs, energy: 0.0, loud: false }];
    let ends = audible(&a.curve, a.secs);
    // under a few kHz there is hardly any sound left to hear drums in
    let Some((from, to)) = ends.filter(|_| rate >= 4000) else {
        a.sections = quiet.to_vec();
        return a;
    };
    let x = resample(pcm, rate as f64);
    let f = spectrum(&x);
    let novelty = Novelty::new(&f);
    let (tempo, pulse) = tempo_path(&novelty);
    let coarse = track_beats(&novelty.all, &tempo);
    let (beats, clear) = refine(&x, &coarse);
    let beats = straighten(&novelty, beats, &clear, from, to);
    let beats = extend(on_beat(&f, &novelty, beats), from, to);
    if beats.len() < 2 {
        a.sections = quiet.to_vec();
        return a;
    }
    let mut steps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    a.bpm = 60.0 / median(&mut steps).max(1e-3);
    a.confidence = confidence(&novelty.all, &beats, pulse);
    a.strength = strengths(&f, &beats);
    let feats = beat_features(&f, &a.curve, &beats);
    let cuts = segments(&feats, a.bpm);
    a.bars = bars(&f, &beats, &feats, &cuts);
    a.sections = sections(&feats, &cuts, &beats, a.secs);
    a.drops = drops(&feats, &cuts, &beats, &a.bars);
    a.beats = beats;
    a
}

// ---- helpers ----

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn quantile(v: &[f32], q: f64) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get(((v.len().saturating_sub(1)) as f64 * q).round() as usize).copied().unwrap_or(0.0)
}

fn mean(v: &[f32]) -> f32 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
}

fn db(power: f64) -> f32 {
    (10.0 * power.max(1e-12).log10()) as f32
}

/// Several sums side by side: a plain float sum is not vectorised
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0f32; 16];
    let (ca, cb) = (a.chunks_exact(16), b.chunks_exact(16));
    let tail: f32 = ca.remainder().iter().zip(cb.remainder()).map(|(x, y)| x * y).sum();
    for (x, y) in ca.zip(cb) {
        for k in 0..16 {
            s[k] += x[k] * y[k];
        }
    }
    s.iter().sum::<f32>() + tail
}

/// Moving average over n frames to each side
fn smooth(v: &[f32], n: usize) -> Vec<f32> {
    let mut sum = vec![0f64; v.len() + 1];
    for (i, x) in v.iter().enumerate() {
        sum[i + 1] = sum[i] + *x as f64;
    }
    (0..v.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(n), (i + n + 1).min(v.len()));
            ((sum[b] - sum[a]) / (b - a) as f64) as f32
        })
        .collect()
}

/// Windowed sinc, with the cutoff under the lower of the two rates. No delay is added
fn resample(x: Vec<f32>, rate: f64) -> Vec<f32> {
    if (rate - SR).abs() < 0.5 {
        return x;
    }
    const PHASES: usize = 128;
    let step = rate / SR;
    let cut = 0.94 * (1.0 / step).min(1.0);
    // a very high rate would need an endless filter; past this length the result is only a bit less clean
    let half = ((12.0 / cut).ceil() as usize).min(256);
    let taps = 2 * half;
    let table: Vec<f32> = (0..=PHASES)
        .flat_map(|p| {
            let frac = p as f64 / PHASES as f64;
            (0..taps).map(move |k| {
                let t = k as f64 - (half as f64 - 1.0) - frac;
                let sinc = if t.abs() < 1e-9 { 1.0 } else { (PI * cut * t).sin() / (PI * cut * t) };
                let w = 0.5 + 0.5 * (PI * (t / half as f64).clamp(-1.0, 1.0)).cos();
                (cut * sinc * w) as f32
            })
        })
        .collect();
    let n = (x.len() as f64 / step).round() as usize;
    let mut padded = vec![0f32; half];
    padded.extend_from_slice(&x);
    padded.resize(padded.len() + 2 * half + 1, 0.0);
    (0..n)
        .map(|i| {
            let at = i as f64 * step;
            let whole = at as usize;
            let p = ((at - whole as f64) * PHASES as f64).round() as usize;
            let from = (whole + 1).min(padded.len() - taps);
            dot(&padded[from..from + taps], &table[p * taps..(p + 1) * taps])
        })
        .collect()
}

/// In-place radix-2 FFT with the twiddles worked out once
pub(super) struct Fft {
    n: usize,
    rev: Vec<usize>,
    tw: Vec<(f32, f32)>,
}

impl Fft {
    pub(super) fn new(n: usize) -> Fft {
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let mut tw = Vec::with_capacity(n);
        let mut half = 1;
        while half < n {
            tw.extend((0..half).map(|k| {
                let a = -PI * k as f64 / half as f64;
                (a.cos() as f32, a.sin() as f32)
            }));
            half *= 2;
        }
        Fft { n, rev, tw }
    }

    pub(super) fn run(&self, re: &mut [f32], im: &mut [f32]) {
        for i in 0..self.n {
            let j = self.rev[i];
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut half = 1;
        while half < self.n {
            let tw = &self.tw[half - 1..2 * half - 1];
            for (r, i) in re.chunks_exact_mut(2 * half).zip(im.chunks_exact_mut(2 * half)) {
                let (ra, rb) = r.split_at_mut(half);
                let (ia, ib) = i.split_at_mut(half);
                for k in 0..half {
                    let (c, s) = tw[k];
                    let (x, y) = (rb[k] * c - ib[k] * s, rb[k] * s + ib[k] * c);
                    (rb[k], ib[k]) = (ra[k] - x, ia[k] - y);
                    (ra[k], ia[k]) = (ra[k] + x, ia[k] + y);
                }
            }
            half *= 2;
        }
    }
}

// ---- loudness ----

/// Integrated loudness and its curve: K-weighting and gating of BS.1770 for one channel. ffmpeg's float downmix
/// keeps the power of a stereo track, so this comes out within a dB of what is measured on the file itself
fn loudness(x: &[f32], rate: f64) -> (f32, Vec<f32>) {
    // high shelf, then high pass; the analogue prototypes make them right at any rate
    let k = (PI * (1681.97 / rate).min(0.45)).tan();
    let (vh, vb, q) = (1.584_864_7, 1.258_720_9, 0.707_175_2);
    let a0 = 1.0 + k / q + k * k;
    let shelf = [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
    let (k, q) = ((PI * (38.135 / rate).min(0.45)).tan(), 0.500_327);
    let a0 = 1.0 + k / q + k * k;
    let pass = [1.0, -2.0, 1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
    let mut state = [[0f64; 2]; 2];
    let blocks = ((x.len() as f64 / rate * 10.0).ceil() as usize).max(1);
    let mut power = Vec::with_capacity(blocks);
    for b in 0..blocks {
        let at = |i: usize| ((i as f64 * rate / 10.0).round() as usize).min(x.len());
        let part = &x[at(b)..at(b + 1)];
        let mut sum = 0.0;
        for v in part {
            let mut v = *v as f64;
            for (c, z) in [shelf, pass].iter().zip(&mut state) {
                let y = c[0] * v + z[0];
                *z = [c[1] * v - c[3] * y + z[1], c[2] * v - c[4] * y];
                v = y;
            }
            sum += v * v;
        }
        power.push(sum / part.len().max(1) as f64);
    }
    let lufs = |p: f64| (db(p) - 0.691).max(FLOOR_DB);
    let curve = power.iter().map(|p| lufs(*p)).collect();
    let blocks: Vec<f64> = if power.len() < 4 { vec![power.iter().sum::<f64>() / power.len() as f64] } else { power.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect() };
    let gated = |over: f32| {
        let (n, sum) = blocks.iter().filter(|p| lufs(**p) > over).fold((0, 0.0), |(n, s), p| (n + 1, s + p));
        if n == 0 { 0.0 } else { sum / n as f64 }
    };
    let whole = gated(-70.0);
    let whole = if whole > 0.0 { gated((lufs(whole) - 10.0).max(-70.0)) } else { 0.0 };
    (lufs(whole), curve)
}

/// Part of the track without the silence at its ends
fn audible(curve: &[f32], secs: f64) -> Option<(f64, f64)> {
    let top = curve.iter().copied().fold(FLOOR_DB, f32::max);
    if top < -65.0 {
        return None;
    }
    let on = |v: &f32| *v > (top - 50.0).max(-65.0);
    let from = curve.iter().position(on)?;
    let to = curve.iter().rposition(on)? + 1;
    Some((from as f64 * 0.1, (to as f64 * 0.1).min(secs)))
}

// ---- spectrum ----

/// What is kept of the spectrum, frame by frame; frame i is centred on sample i * HOP
struct Frames {
    /// onsets of the kick and bass, of the snare and of everything together
    low: Vec<f32>,
    mid: Vec<f32>,
    all: Vec<f32>,
    /// power under 150 Hz
    bass: Vec<f32>,
    chroma: Vec<[f32; 12]>,
}

fn spectrum(x: &[f32]) -> Frames {
    let n = x.len() / HOP + 1;
    let hz = SR / WIN as f64;
    // the first bands are the kick, two bins each; the rest get wider with the frequency
    let mut edges = vec![1usize, 3, 5, 7];
    while edges.len() < 28 {
        let last = edges[edges.len() - 1];
        edges.push((last as f64 * 1.21).ceil() as usize);
    }
    edges.retain(|e| *e < WIN / 2);
    edges.push(WIN / 2);
    let bands = edges.len() - 1;
    let mids: Vec<bool> = edges.windows(2).map(|e| e[0] as f64 * hz > 400.0 && (e[1] as f64 * hz) < 5000.0).collect();
    let note: Vec<Option<usize>> = (0..WIN / 2)
        .map(|b| {
            let f = b as f64 * hz;
            (200.0..2000.0).contains(&f).then(|| ((12.0 * (f / 440.0).log2()).round() as i64).rem_euclid(12) as usize)
        })
        .collect();
    let window: Vec<f32> = (0..WIN).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / WIN as f64).cos()) as f32).collect();
    let fft = Fft::new(WIN);
    let mut logs = vec![0f32; n * bands];
    let mut bass = vec![0f32; n];
    let mut chroma = vec![[0f32; 12]; n.div_ceil(CHROMA_EVERY)];
    // the compression follows the level of the track, or a quiet file would have other onsets than a loud one
    let rms = (dot(x, x) as f64 / x.len().max(1) as f64).sqrt().max(1e-5);
    let gain = (1.0 / (rms * WIN as f64 * 0.01)) as f32;
    let mut take = |i: usize, pow: &[f32]| {
        for (b, e) in edges.windows(2).enumerate() {
            let p = pow[e[0]..e[1]].iter().sum::<f32>() / (e[1] - e[0]) as f32;
            logs[i * bands + b] = (1.0 + gain * p.sqrt()).ln();
        }
        bass[i] = pow[1..7].iter().sum::<f32>() / (WIN * WIN) as f32;
        if i.is_multiple_of(CHROMA_EVERY) {
            for (p, c) in pow.iter().zip(&note) {
                if let Some(c) = c {
                    chroma[i / CHROMA_EVERY][*c] += p.sqrt();
                }
            }
        }
    };
    let (mut re, mut im) = (vec![0f32; WIN], vec![0f32; WIN]);
    let (mut pa, mut pb) = (vec![0f32; WIN / 2], vec![0f32; WIN / 2]);
    let load = |i: usize, to: &mut [f32]| {
        let start = (i * HOP) as i64 - (WIN / 2) as i64;
        for (k, (t, w)) in to.iter_mut().zip(&window).enumerate() {
            *t = usize::try_from(start + k as i64).ok().and_then(|j| x.get(j)).map_or(0.0, |v| v * w);
        }
    };
    // two real frames go through one complex transform
    for i in (0..n).step_by(2) {
        load(i, &mut re);
        load(i + 1, &mut im);
        fft.run(&mut re, &mut im);
        for k in 0..WIN / 2 {
            let m = (WIN - k) % WIN;
            let (ar, ai) = (0.5 * (re[k] + re[m]), 0.5 * (im[k] - im[m]));
            let (br, bi) = (0.5 * (im[k] + im[m]), 0.5 * (re[m] - re[k]));
            (pa[k], pb[k]) = (ar * ar + ai * ai, br * br + bi * bi);
        }
        take(i, &pa);
        if i + 1 < n {
            take(i + 1, &pb);
        }
    }
    let (mut low, mut mid, mut all) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
    let mid_n = mids.iter().filter(|m| **m).count().max(1) as f32;
    // over three frames: a kick needs that long to rise through the window
    for i in 3..n {
        let (now, old) = (&logs[i * bands..(i + 1) * bands], &logs[(i - 3) * bands..(i - 2) * bands]);
        let (mut l, mut m, mut rest) = (0.0, 0.0, 0.0);
        for b in 0..bands {
            let d = (now[b] - old[b]).max(0.0);
            if b < 3 {
                l += d;
            } else {
                rest += d;
            }
            if mids[b] {
                m += d;
            }
        }
        (low[i], mid[i]) = (l / 3.0, m / mid_n);
        all[i] = rest / (bands - 3) as f32;
    }
    // the low end is three bands of many, but it is what people nod to: a kick counts like a snare
    let size = |v: &[f32]| (dot(v, v) / v.len().max(1) as f32).sqrt().max(0.05);
    let (sl, sr) = (size(&low), size(&all));
    all.iter_mut().zip(&low).for_each(|(a, l)| *a = 0.5 * (*a / sr + l / sl));
    Frames { low, mid, all, bass, chroma }
}

/// Onsets with the local level taken out, so that quiet parts have a say too
struct Novelty {
    all: Vec<f32>,
    low: Vec<f32>,
    mid: Vec<f32>,
}

impl Novelty {
    fn new(f: &Frames) -> Novelty {
        let norm = |v: &[f32]| -> Vec<f32> {
            let slow = smooth(v, (0.4 * FPS) as usize);
            let d: Vec<f32> = smooth(v, 1).iter().zip(&slow).map(|(a, b)| a - b).collect();
            let sq: Vec<f32> = d.iter().map(|a| a * a).collect();
            let whole = mean(&sq);
            // a part of the global level stays in, or the hiss of a pause would weigh as much as a drum
            smooth(&sq, (4.0 * FPS) as usize).iter().zip(&d).map(|(s, d)| d / (0.8 * s + 0.2 * whole + 1e-9).sqrt()).collect()
        };
        Novelty { all: norm(&f.all), low: norm(&f.low), mid: norm(&f.mid) }
    }
}

// ---- tempo ----

/// Beat period in frames for every frame, and how periodic the track is around it
fn tempo_path(o: &Novelty) -> (Vec<f32>, f32) {
    // half of the frame rate is enough here
    let halve = |v: &[f32]| -> Vec<f32> { v.chunks(2).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect() };
    let fps = FPS / 2.0;
    let src = [halve(&o.all), halve(&o.low), halve(&o.mid)];
    let n = src[0].len();
    let states = ((MAX_BPM / MIN_BPM).ln() / TEMPO_STEP).ceil() as usize + 1;
    let period = |s: usize| fps * 60.0 / MIN_BPM * (-(s as f64) * TEMPO_STEP).exp();
    let max_lag = (8.0 * period(0)).ceil() as usize + 3;
    let half = (6.0 * fps) as usize;
    let step = fps;
    let windows = ((n as f64 / step).ceil() as usize).max(1);
    let mut score = vec![0f32; windows * states];
    let mut pulse = vec![0f32; windows * states];
    let mut acf = vec![[0f32; 3]; max_lag + 1];
    for w in 0..windows {
        let mid = ((w as f64 + 0.5) * step) as usize;
        let (a, b) = (mid.saturating_sub(half), (mid + half).min(n));
        for (k, v) in src.iter().enumerate() {
            let v = &v[a.min(b)..b];
            // a part without this instrument has nothing to say, thus the floor
            let zero = (dot(v, v) / v.len().max(1) as f32).max(0.3);
            for (lag, r) in acf.iter_mut().enumerate() {
                let m = v.len().saturating_sub(lag);
                r[k] = if m * 4 < v.len() || m == 0 { 0.0 } else { dot(&v[..m], &v[lag..]) / m as f32 / zero };
            }
        }
        let one = |k: usize, lag: f64| {
            let i = lag as usize;
            let f = (lag - i as f64) as f32;
            acf.get(i + 1).map_or(0.0, |b| acf[i][k] * (1.0 - f) + b[k] * f)
        };
        let at = |lag: f64| 0.4 * one(0, lag) + 0.25 * one(1, lag) + 0.35 * one(2, lag);
        for s in 0..states {
            let p = period(s);
            let r = [0.5, 1.0, 2.0, 4.0, 8.0].map(|k| at(k * p));
            let base = r.iter().zip([0.1, 0.2, 0.2, 0.25, 0.25]).map(|(r, w)| r * w).sum::<f32>();
            // A 3+3+2 rhythm repeats every three eighths as strongly as every two. Only the real beat has something
            // on every level, from its half to the bar: the weakest level tells them apart
            let weakest = r[..4].iter().copied().fold(0.2, f32::min);
            // A snare on every other beat is the usual thing, on every beat it means that the tempo is really
            // twice as fast (drum and bass), unless there is a kick on every one of them too
            let turns = (one(2, 2.0 * p) - one(2, p).max(0.0)).clamp(0.0, 1.0) * (1.0 - one(1, 2.0 * p).clamp(0.0, 1.0));
            let away = (MIN_BPM * (s as f64 * TEMPO_STEP).exp() / LIKELY_BPM).log2() as f32;
            score[w * states + s] = base + 0.6 * weakest + 0.2 * turns - 0.25 * away * away;
            pulse[w * states + s] = base;
        }
    }
    // the best way through the windows: drifting is cheap, a jump has to pay off for several seconds
    let cost: Vec<f32> = (0..states).map(|d| (0.004 * (d * d) as f32).min(1.2)).collect();
    let mut best: Vec<f32> = score[..states].to_vec();
    let mut back = vec![0u16; windows * states];
    for w in 1..windows {
        let mut next = vec![0f32; states];
        for s in 0..states {
            let (mut top, mut from) = (f32::MIN, s);
            for (q, b) in best.iter().enumerate() {
                let v = b - cost[q.abs_diff(s)];
                if v > top {
                    (top, from) = (v, q);
                }
            }
            next[s] = top + score[w * states + s];
            back[w * states + s] = from as u16;
        }
        best = next;
    }
    let mut s = (0..states).max_by(|a, b| best[*a].total_cmp(&best[*b])).unwrap_or(0);
    let mut path = vec![0usize; windows];
    for w in (0..windows).rev() {
        path[w] = s;
        s = back[w * states + s] as usize;
    }
    let mut sure: Vec<f64> = path.iter().enumerate().map(|(w, s)| pulse[w * states + s] as f64).collect();
    let frames = o.all.len();
    let fine = (0..frames)
        .map(|i| {
            let w = (i as f64 / FPS - 0.5).clamp(0.0, (windows - 1) as f64);
            let (a, f) = (w as usize, w.fract());
            let (pa, pb) = (period(path[a]), period(path[(a + 1).min(windows - 1)]));
            // between two tempos that have nothing in common there is no middle one
            let p = if (pa / pb).ln().abs() > 0.1 { if f < 0.5 { pa } else { pb } } else { pa + (pb - pa) * f };
            (2.0 * p) as f32
        })
        .collect();
    (fine, median(&mut sure) as f32)
}

/// Beats as frames: the chain with the strongest onsets whose steps stay close to the local tempo
fn track_beats(o: &[f32], period: &[f32]) -> Vec<f64> {
    const TIGHT: f32 = 120.0;
    let n = o.len();
    let mut score = vec![0f32; n];
    let mut back = vec![usize::MAX; n];
    for i in 0..n {
        let p = period[i];
        let (near, far) = ((p * 0.6) as usize, (p * 1.6) as usize);
        let mut top = 0.0;
        for d in near.max(1)..=far.min(i) {
            let off = (d as f32 / p).ln();
            let v = score[i - d] - TIGHT * off * off;
            if v > top {
                (top, back[i]) = (v, i - d);
            }
        }
        score[i] = top + o[i];
    }
    let tail = period.last().map_or(0, |p| *p as usize);
    let Some(mut i) = (n.saturating_sub(tail.max(1))..n).max_by(|a, b| score[*a].total_cmp(&score[*b])) else { return Vec::new() };
    let mut beats = vec![i as f64];
    while back[i] != usize::MAX {
        i = back[i];
        beats.push(i as f64);
    }
    beats.reverse();
    beats
}

// ---- exact beat times ----

/// Strongest attack near a time and how clear it is, 0..1. Energy right after a point against the energy
/// right before it is the largest exactly where the sound starts, whatever its shape
fn attack(x: &[f32], at: f64, reach: f64, pull: f64) -> (f64, f64) {
    const STEP: usize = 11;
    const SIDE: usize = 220;
    let around = ((at - reach) * SR).max(0.0) as usize;
    let steps = (2.0 * reach * SR) as usize / STEP;
    // running sums of the power of the sound and of its treble, where the clicks of the drums are
    let from = around as i64 - SIDE as i64;
    let len = 2 * SIDE + steps * STEP + 1;
    let get = |i: i64| usize::try_from(i).ok().and_then(|i| x.get(i)).copied().unwrap_or(0.0) as f64;
    let mut sums = [vec![0f64; len + 1], vec![0f64; len + 1]];
    for i in 0..len {
        let (v, before) = (get(from + i as i64), get(from + i as i64 - 1));
        sums[0][i + 1] = sums[0][i] + v * v;
        sums[1][i + 1] = sums[1][i] + (v - before) * (v - before);
    }
    let (mut top, mut time) = (0.0, at);
    for s in 0..steps {
        let c = SIDE + s * STEP;
        let t = (around + s * STEP) as f64 / SR;
        let mut rise = 0.0;
        for sum in &sums {
            let floor = 0.02 * sum[len] / len as f64 * SIDE as f64 + 1e-7;
            rise += 0.5 * ((sum[c + SIDE] - sum[c] + floor) / (sum[c] - sum[c - SIDE] + floor)).ln();
        }
        let off = (t - at) / pull;
        let v = rise * (-0.5 * off * off).exp();
        if v > top {
            (top, time) = (v, t);
        }
    }
    (time, ((top - 0.5) / 2.0).clamp(0.0, 1.0))
}

/// Puts the beats on the attacks. Beats without one, or with a stray one, follow their neighbours: the times
/// minimise the distance to the attacks plus the bends of the tempo. Also returns how clear every attack was
fn refine(x: &[f32], frames: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let mut beats: Vec<f64> = frames.iter().map(|f| f / FPS).collect();
    let mut clear = vec![0.0; beats.len()];
    if beats.len() < 4 {
        return (beats, clear);
    }
    for (reach, pull, stray) in [(0.045, 0.025, 0.012), (0.022, 0.010, 0.005), (0.015, 0.008, 0.004)] {
        let found: Vec<(f64, f64)> = beats.iter().map(|t| attack(x, *t, reach, pull)).collect();
        let mut line = beats.clone();
        for _ in 0..6 {
            let want: Vec<(f64, f64)> = found
                .iter()
                .zip(&line)
                .zip(&beats)
                .map(|(((t, w), l), b)| {
                    let off = (t - l) / stray;
                    let w = w / (1.0 + off * off);
                    // a little of the old place, or a long part without attacks would have nothing to hold it
                    ((w * t + 0.01 * b) / (w + 0.01), w + 0.01)
                })
                .collect();
            line = bend(&want, 6.0);
        }
        clear = found.iter().zip(&line).map(|((t, w), l)| if (t - l).abs() < stray { *w } else { 0.0 }).collect();
        beats = line;
    }
    (beats, clear)
}

/// Smooth curve through weighted points (Whittaker): minimises weight * (y - point)^2 + stiff * (second difference)^2
fn bend(points: &[(f64, f64)], stiff: f64) -> Vec<f64> {
    let n = points.len();
    // symmetric matrix with two bands next to the diagonal, solved as L * D * L'
    let mut m = vec![[0f64; 3]; n];
    let mut y: Vec<f64> = points.iter().map(|(t, w)| t * w).collect();
    for (row, (_, w)) in m.iter_mut().zip(points) {
        row[0] = *w;
    }
    for i in 0..n.saturating_sub(2) {
        let d = [1.0, -2.0, 1.0];
        for a in 0..3 {
            for b in a..3 {
                m[i + a][b - a] += stiff * d[a] * d[b];
            }
        }
    }
    for i in 0..n {
        let [d, a, b] = m[i];
        let d = if d.abs() < 1e-12 { 1e-12 } else { d };
        if i + 1 < n {
            m[i + 1][0] -= a * a / d;
            m[i + 1][1] -= a * b / d;
            y[i + 1] -= a / d * y[i];
        }
        if i + 2 < n {
            m[i + 2][0] -= b * b / d;
            y[i + 2] -= b / d * y[i];
        }
        m[i][0] = d;
    }
    for i in (0..n).rev() {
        let next = |k: usize| if i + k < n { y[i + k] } else { 0.0 };
        y[i] = (y[i] - m[i][1] * next(1) - m[i][2] * next(2)) / m[i][0];
    }
    y
}

/// Evenly spaced beats: beat k is at start + step * k
#[derive(Clone, Copy)]
struct Grid {
    start: f64,
    step: f64,
}

/// Best grid through beats given as (number, time, weight), if they really are even: up to bend seconds between
/// the middle and the ends
fn grid(points: &[(f64, f64, f64)], bend: f64) -> Option<Grid> {
    const EVEN: f64 = 0.004;
    let mut g = Grid { start: 0.0, step: 0.0 };
    let mut off = vec![0.0; points.len()];
    for _ in 0..6 {
        let w: Vec<f64> = points.iter().zip(&off).map(|(p, o): (_, &f64)| (p.2 + 0.02) / (1.0 + (o / EVEN).powi(2))).collect();
        let sum: f64 = w.iter().sum();
        let mean = |get: fn(&(f64, f64, f64)) -> f64| points.iter().zip(&w).map(|(p, w)| get(p) * w).sum::<f64>() / sum;
        let (mk, mt) = (mean(|p| p.0), mean(|p| p.1));
        let (a, b) = points.iter().zip(&w).fold((0.0, 0.0), |(a, b), (p, w)| (a + w * (p.0 - mk) * (p.1 - mt), b + w * (p.0 - mk).powi(2)));
        g.step = a / b.max(1e-9);
        g.start = mt - g.step * mk;
        off = points.iter().map(|p| p.1 - g.start - g.step * p.0).collect();
    }
    // a bow in the middle means that the tempo moves
    let (n, half) = (points.len(), points.len() / 4);
    let side = |inner: bool| {
        let (sum, w) = points.iter().zip(&off).enumerate().filter(|(i, _)| (half..n - half).contains(i) == inner).fold((0.0, 0.0), |(s, w), (_, (p, o))| (s + p.2 * o, w + p.2));
        sum / f64::max(w, 1e-9)
    };
    let bow = (side(true) - side(false)).abs();
    let mut far: Vec<f64> = points.iter().zip(&off).filter(|(p, _)| p.2 > 0.2).map(|(_, o)| o.abs()).collect();
    let enough = far.len() * 4 >= points.len();
    let mid = median(&mut far);
    (enough && bow < bend && g.step > 0.1 && mid < EVEN && far[far.len() * 4 / 5] < 2.5 * EVEN).then_some(g)
}

/// Most tracks are made on a grid, and there the parts without drums can be counted through from the parts
/// with them, which is far better than what is heard in them. A track that is not on a grid stays as it is
fn straighten(o: &Novelty, beats: Vec<f64>, clear: &[f64], from: f64, to: f64) -> Vec<f64> {
    const RUN: usize = 32;
    const GROW: usize = 8;
    let points = |a: usize, b: usize, first: f64| (a..b).map(move |i| (first + (i - a) as f64, i));
    let fit = |a: usize, b: usize| grid(&points(a, b, 0.0).map(|(k, i)| (k, beats[i], clear[i])).collect::<Vec<_>>(), 0.0007 + 0.03 / (b - a) as f64);
    let hit = |t: f64| peak(&o.all, t, 0.012) + 0.5 * peak(&o.low, t, 0.012);
    // even runs of beats, each as long as it goes
    struct Run {
        points: Vec<(f64, f64, f64)>,
        g: Grid,
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut a = 0;
    while a + RUN <= beats.len() {
        let Some(mut g) = fit(a, a + RUN) else {
            a += GROW / 2;
            continue;
        };
        let mut b = a + RUN;
        while b < beats.len() {
            let next = (b + GROW).min(beats.len());
            let Some(longer) = fit(a, next) else { break };
            (g, b) = (longer, next);
        }
        let run = Run { points: points(a, b, 0.0).map(|(k, i)| (k, beats[i], clear[i])).collect(), g };
        a = b;
        // the same grid after a break: a whole number of beats lies in between
        if let Some(last) = runs.last_mut() {
            let gap = (run.g.start - last.g.start) / last.g.step;
            // or it is the same grid heard from a half or a quarter: no track changes its phase like that
            let shift = ((gap - gap.round()) * 4.0).round() / 4.0;
            let whole = gap - shift;
            if (whole - whole.round()).abs() < 0.08 && (run.g.step / last.g.step - 1.0).abs() < 0.004 {
                let mut all = last.points.clone();
                all.extend(run.points.iter().map(|p| (p.0 + whole.round(), p.1 - shift * last.g.step, p.2)));
                let sum = |by: f64| all.iter().map(|p| hit(p.1 + by * last.g.step)).sum::<f32>();
                if shift != 0.0 && sum(shift) > sum(0.0) {
                    all.iter_mut().for_each(|p| p.1 += shift * last.g.step);
                }
                // other drums sound a few ms earlier or later, which is not a bend
                if let Some(g) = grid(&all, 0.004) {
                    *last = Run { points: all, g };
                    continue;
                }
            }
        }
        runs.push(run);
    }
    // a short piece of a wandering tempo looks even too
    runs.retain(|r| r.points.len() >= 48.min(beats.len()));
    if runs.is_empty() || runs.iter().map(|r| r.points.len()).sum::<usize>() * 2 < beats.len() {
        return beats;
    }
    let between = |g: Grid, from: f64, to: f64| {
        let first = ((from - g.start) / g.step).ceil() as i64;
        (first..).map(move |k| g.start + g.step * k as f64).take_while(move |t| *t < to)
    };
    // two tempos meet where both together hit the most
    let mut edges = vec![from - 0.02];
    for w in runs.windows(2) {
        let (a, b) = (w[0].points[w[0].points.len() - 1].1 - 4.0 * w[0].g.step, w[1].points[0].1 + 4.0 * w[1].g.step);
        let left: Vec<(f64, f32)> = between(w[0].g, a, b).map(|t| (t, hit(t))).collect();
        let right: Vec<(f64, f32)> = between(w[1].g, a, b).map(|t| (t, hit(t))).collect();
        let sum = |at: f64| left.iter().filter(|(t, _)| *t < at).map(|(_, h)| h).sum::<f32>() + right.iter().filter(|(t, _)| *t >= at).map(|(_, h)| h).sum::<f32>();
        let best = right.iter().map(|(t, _)| t - 0.02).max_by(|x, y| sum(*x).total_cmp(&sum(*y)));
        edges.push(best.unwrap_or(0.5 * (a + b)).max(edges[edges.len() - 1]));
    }
    edges.push(to);
    let mut out: Vec<f64> = Vec::new();
    for (r, e) in runs.iter().zip(edges.windows(2)) {
        for t in between(r.g, e[0], e[1]) {
            if out.last().is_none_or(|l| t - l > 0.5 * r.g.step) {
                out.push(t.max(0.0));
            }
        }
    }
    out
}

/// Sum of the notes between two moments, of length one
fn chord(f: &Frames, from: f64, to: f64) -> [f32; 12] {
    let at = |t: f64| ((t.max(0.0) * FPS / CHROMA_EVERY as f64).round() as usize).min(f.chroma.len());
    let mut c = [0f32; 12];
    for v in &f.chroma[at(from).min(at(to))..at(to)] {
        c.iter_mut().zip(v).for_each(|(c, v)| *c += v);
    }
    let l = c.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
    c.map(|v| v / l)
}

/// How different two chords are, 0..1
fn apart(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>()
}

/// A loud clap or hat between the kicks can pull all beats half a step aside. The bass and the chords know better
fn on_beat(f: &Frames, o: &Novelty, beats: Vec<f64>) -> Vec<f64> {
    if beats.len() < 8 {
        return beats;
    }
    let between: Vec<f64> = beats.windows(2).map(|w| 0.5 * (w[0] + w[1])).collect();
    let step = median(&mut beats.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>());
    let marks = |t: &[f64]| {
        let all = |get: &dyn Fn(f64) -> f32| mean(&t.iter().map(|t| get(*t)).collect::<Vec<_>>());
        let bass = |from: f64, to: f64| {
            let at = |t: f64| ((t.max(0.0) * FPS) as usize).min(f.bass.len());
            mean(&f.bass[at(from).min(at(to))..at(to)])
        };
        [
            all(&|t| peak(&o.all, t, 0.012)) + 0.1,
            all(&|t| peak(&o.low, t, 0.012)) + 0.1,
            all(&|t| peak(&o.mid, t, 0.012)) + 0.1,
            all(&|t| (bass(t, t + 0.1) - bass(t - 0.1, t)).max(0.0).sqrt()) + 0.002,
            all(&|t| apart(&chord(f, t - step, t - 0.02), &chord(f, t + 0.03, t + step))) + 0.005,
        ]
    };
    let (on, off) = (marks(&beats[..between.len()]), marks(&between));
    let sum: f32 = on.iter().zip(&off).zip([1.0, 1.0, 0.6, 0.3, 1.0]).map(|((a, b), w)| w * (a / b).ln().clamp(-2.0, 2.0)).sum();
    if sum < -0.2 { between } else { beats }
}

/// Goes on with the tempo of the first and last beats up to the ends of the sound, and drops what lies outside
fn extend(mut beats: Vec<f64>, from: f64, to: f64) -> Vec<f64> {
    beats.dedup_by(|b, a| *b - *a < 0.1);
    beats.retain(|b| b.is_finite());
    if beats.len() < 2 {
        return beats;
    }
    let step = |v: &[f64]| {
        let mut d: Vec<f64> = v.windows(2).map(|w| w[1] - w[0]).collect();
        median(&mut d).clamp(60.0 / MAX_BPM * 0.8, 60.0 / MIN_BPM * 1.25)
    };
    let (head, tail) = (step(&beats[..beats.len().min(9)]), step(&beats[beats.len().saturating_sub(9)..]));
    let mut early = Vec::new();
    let mut t = beats[0] - head;
    while t >= from - 0.02 {
        early.push(t.max(0.0));
        t -= head;
    }
    early.reverse();
    let mut t = beats[beats.len() - 1] + tail;
    while t < to {
        beats.push(t);
        t += tail;
    }
    early.extend(beats);
    early.retain(|b| *b >= (from - 0.02).max(0.0) && *b < to);
    early
}

/// Largest value of frames v near a time
fn peak(v: &[f32], at: f64, reach: f64) -> f32 {
    let a = (((at - reach) * FPS).round().max(0.0) as usize).min(v.len());
    let b = (((at + reach) * FPS).round().max(0.0) as usize + 1).min(v.len());
    v[a..b.max(a)].iter().copied().fold(0.0, f32::max)
}

/// Periodic onsets that also sit on the beats found: speech and noise have neither
fn confidence(o: &[f32], beats: &[f64], pulse: f32) -> f32 {
    let on = mean(&beats.iter().map(|b| peak(o, *b, 0.02)).collect::<Vec<_>>());
    let off = mean(&beats.windows(2).flat_map(|w| [0.37, 0.63].map(|k| peak(o, w[0] + (w[1] - w[0]) * k, 0.02))).collect::<Vec<_>>());
    let sits = ((on - off) / 2.5).clamp(0.0, 1.0);
    let steady = ((pulse - 0.08) / 0.35).clamp(0.0, 1.0);
    // a few beats prove nothing
    let long = (beats.len() as f32 / 16.0).min(1.0);
    (steady * sits).sqrt() * long
}

fn strengths(f: &Frames, beats: &[f64]) -> Vec<f32> {
    let rel = |v: &[f32]| -> Vec<f32> {
        let p: Vec<f32> = beats.iter().map(|b| peak(v, *b, 0.03)).collect();
        let top = quantile(&p, 0.95).max(1e-6);
        p.iter().map(|x| (x / top).min(1.0)).collect()
    };
    rel(&f.all).iter().zip(rel(&f.low)).map(|(a, l)| 0.6 * a + 0.4 * l).collect()
}

// ---- parts of the track ----

/// One beat of the track
#[derive(Clone, Copy, Default)]
struct Feat {
    /// loudness and bass in dB
    loud: f32,
    bass: f32,
    /// how many onsets there are
    busy: f32,
}

fn beat_features(f: &Frames, curve: &[f32], beats: &[f64]) -> Vec<Feat> {
    (0..beats.len())
        .map(|i| {
            let from = beats[i];
            let to = beats.get(i + 1).copied().unwrap_or(from + from - beats[i.max(1) - 1]);
            let part = |rate: f64, n: usize| {
                let a = ((from * rate).round() as usize).min(n.saturating_sub(1));
                a..((to * rate).round() as usize).clamp(a + 1, n.max(a + 1))
            };
            let c = curve.get(part(10.0, curve.len())).unwrap_or(&[]);
            let loud = db(c.iter().map(|v| 10f64.powf(*v as f64 / 10.0)).sum::<f64>() / c.len().max(1) as f64);
            let r = part(FPS, f.bass.len());
            let (bass, all) = (f.bass.get(r.clone()).unwrap_or(&[]), f.all.get(r).unwrap_or(&[]));
            Feat { loud: loud.max(FLOOR_DB), bass: db(mean(bass) as f64).max(FLOOR_DB), busy: mean(all) }
        })
        .collect()
}

/// Mean of dB values as power
fn level(v: impl Iterator<Item = f32>) -> f32 {
    let (n, sum) = v.fold((0, 0.0), |(n, s), x| (n + 1, s + 10f64.powf(x as f64 / 10.0)));
    db(sum / n.max(1) as f64).max(FLOOR_DB)
}

/// Splits the beats into parts that are even inside: least squares with a price for every part.
/// Returns the first beat of each part and the number of beats at the end
fn segments(feats: &[Feat], bpm: f64) -> Vec<usize> {
    const PRICE: f64 = 6.0;
    let n = feats.len();
    let shortest = ((4.0 * bpm / 60.0).ceil() as usize).clamp(4, 16);
    if n < 2 * shortest {
        return vec![0, n];
    }
    let top = |get: fn(&Feat) -> f32| quantile(&feats.iter().map(get).collect::<Vec<_>>(), 0.95);
    let (loud, bass, busy) = (top(|f| f.loud), top(|f| f.bass), top(|f| f.busy).max(1e-6));
    // prefix sums of the values and of their squares make the error of any part cheap
    let mut sums = vec![[0f64; 4]; n + 1];
    for (i, f) in feats.iter().enumerate() {
        let v = [(f.loud - loud).max(-24.0) / 4.0, (f.bass - bass).max(-30.0) / 7.0, (f.busy / busy).min(1.5)].map(|v| v as f64);
        let s = sums[i];
        sums[i + 1] = [s[0] + v[0], s[1] + v[1], s[2] + v[2], s[3] + v.iter().map(|v| v * v).sum::<f64>()];
    }
    let error = |a: usize, b: usize| {
        let d = |k: usize| sums[b][k] - sums[a][k];
        d(3) - (0..3).map(|k| d(k) * d(k)).sum::<f64>() / (b - a) as f64
    };
    let mut best = vec![(f64::INFINITY, 0usize); n + 1];
    best[0].0 = 0.0;
    for b in shortest..=n {
        for a in 0..=b - shortest {
            let v = best[a].0 + error(a, b) + PRICE;
            if v < best[b].0 {
                best[b] = (v, a);
            }
        }
    }
    let mut cuts = vec![n];
    let mut at = n;
    while at > 0 {
        at = best[at].1;
        cuts.push(at);
    }
    cuts.reverse();
    cuts
}

fn sections(feats: &[Feat], cuts: &[usize], beats: &[f64], secs: f64) -> Vec<Section> {
    let parts: Vec<(usize, usize)> = cuts.windows(2).map(|w| (w[0], w[1])).collect();
    let level_of = |get: fn(&Feat) -> f32| -> Vec<f32> { parts.iter().map(|(a, b)| level(feats[*a..*b].iter().map(get))).collect() };
    let (loud, bass) = (level_of(|f| f.loud), level_of(|f| f.bass));
    let top = |v: &[f32]| v.iter().copied().fold(FLOOR_DB, f32::max);
    let (tl, tb) = (top(&loud), top(&bass));
    let mut out: Vec<Section> = Vec::new();
    for (i, (a, b)) in parts.iter().enumerate() {
        let from = if i == 0 { 0.0 } else { beats[*a] };
        let to = beats.get(*b).copied().unwrap_or(secs);
        // modern masters keep the quiet parts loud, the missing bass still gives them away
        let gap = (tl - loud[i]) + 0.3 * (tb - bass[i]).min(20.0);
        let s = Section { from, to, energy: 10f32.powf((loud[i] - tl) / 20.0).clamp(0.0, 1.0), loud: gap < 5.0 };
        match out.last_mut() {
            Some(l) if l.loud == s.loud && (l.energy - s.energy).abs() < 0.2 => {
                let (x, y) = ((l.to - l.from) as f32, (s.to - s.from) as f32);
                l.energy = (l.energy * x + s.energy * y) / (x + y).max(1e-6);
                l.to = s.to;
            }
            _ => out.push(s),
        }
    }
    out
}

/// Beats where bars start, for four beats in a bar. Every beat gets marks for looking like a first one, the best
/// way through the beats counts 1 2 3 4 and may stumble when the marks clearly move
fn bars(f: &Frames, beats: &[f64], feats: &[Feat], cuts: &[usize]) -> Vec<usize> {
    const STUMBLE: f32 = 16.0;
    let n = beats.len();
    let marks = |v: &[f32]| -> Vec<f32> {
        let p: Vec<f32> = beats.iter().map(|b| peak(v, *b, 0.03)).collect();
        // against the neighbours: a loud part must not outvote the rest of the track
        let near = smooth(&p, 8);
        let floor = 0.3 * mean(&p) + 1e-6;
        p.iter().zip(&near).map(|(a, b)| ((a - b) / (b + floor)).clamp(-1.0, 1.0)).collect()
    };
    let (kick, snare) = (marks(&f.low), marks(&f.mid));
    // the attack itself is all noise, the notes are heard after it
    let chords: Vec<[f32; 12]> = (0..n).map(|i| chord(f, beats[i] + 0.03, beats.get(i + 1).copied().unwrap_or(beats[i] + 0.4))).collect();
    let change: Vec<f32> = (0..n).map(|i| if i == 0 { 0.0 } else { apart(&chords[i], &chords[i - 1]) }).collect();
    let near = smooth(&change, 16);
    let bass: Vec<f32> = feats.iter().map(|f| f.bass).collect();
    let bass_near = smooth(&bass, 4);
    // parts begin with a bar much more surely than kicks or chords do
    let mut parts = vec![0f32; n];
    for w in cuts.windows(3) {
        let i = entry(feats, w[0], w[1]);
        let step = rise(feats, i, 3, 3);
        // an end fades out, a start is sharp
        parts[i] = if step.abs() > 2.0 { step.min(14.0).max(0.4 * step.abs().min(8.0)) } else { 0.0 };
    }
    let first: Vec<f32> = (0..n)
        .map(|i| {
            let harmony = ((change[i] - near[i]) / (near[i] + 0.02)).clamp(-1.0, 2.0);
            kick[i] + 0.7 * harmony + 0.05 * (bass[i] - bass_near[i]).clamp(-6.0, 6.0)
        })
        .collect();
    // position in the bar as a state: marks of a first beat, and a snare that likes the second and fourth
    // The same pattern over and over is one opinion, not hundreds: it must not outvote the starts of the parts
    let same = (100.0 / n as f32).min(1.0);
    let mark = |i: usize, s: usize| match s {
        0 => parts[i] + same * (first[i] - 0.5 * snare[i]),
        2 => 0.25 * parts[i] + same * 0.25 * first[i],
        _ => same * (0.5 * snare[i] - 0.25 * kick[i]),
    };
    let mut score: [f32; 4] = std::array::from_fn(|s| mark(0, s));
    let mut back = vec![[0usize; 4]; n];
    for i in 1..n {
        let jump = (0..4).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
        let old = score;
        for s in 0..4 {
            let usual = (s + 3) % 4;
            let from = if old[jump] - STUMBLE > old[usual] { jump } else { usual };
            score[s] = old[from] - if from == usual { 0.0 } else { STUMBLE } + mark(i, s);
            back[i][s] = from;
        }
    }
    let mut s = (0..4).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
    let mut out = Vec::new();
    for i in (0..n).rev() {
        if s == 0 {
            out.push(i);
        }
        s = back[i][s];
    }
    out.reverse();
    out
}

/// How much fuller the track gets at a beat, in dB: loudness and, with less weight, the bass
fn rise(feats: &[Feat], at: usize, before: usize, after: usize) -> f32 {
    let (a, b) = (&feats[at.saturating_sub(before)..at], &feats[at..(at + after).min(feats.len())]);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let by = |get: fn(&Feat) -> f32| level(b.iter().map(get)) - level(a.iter().map(get));
    by(|f| f.loud).clamp(-20.0, 20.0) + 0.4 * by(|f| f.bass).clamp(-20.0, 20.0)
}

/// The split between two parts is where their averages change; the entry itself is the sharpest step near it
fn entry(feats: &[Feat], from: usize, cut: usize) -> usize {
    let step = |i: usize| rise(feats, i, 3, 3).abs();
    (cut.saturating_sub(3).max(from + 1)..=(cut + 3).min(feats.len().max(1) - 1)).max_by(|a, b| step(*a).total_cmp(&step(*b))).unwrap_or(cut)
}

fn drops(feats: &[Feat], cuts: &[usize], beats: &[f64], bars: &[usize]) -> Vec<f64> {
    const MOST: usize = 6;
    let n = beats.len();
    let top = quantile(&feats.iter().map(|f| f.loud).collect::<Vec<_>>(), 0.95);
    // a drop into a part that is not loud itself is worth less
    let worth = |i: usize, end: usize| {
        let long = end.saturating_sub(i).clamp(4, 16);
        let after = level(feats[i..(i + long).min(n)].iter().map(|f| f.loud));
        rise(feats, i, 8, long) - (top - after).max(0.0)
    };
    // unless it plainly comes in off the bar
    let clear = |i: usize, bar: usize| rise(feats, i, 1, 1) > 6.0 && rise(feats, bar, 1, 1) < 0.5 * rise(feats, i, 1, 1);
    let on_bar = |i: usize| bars.iter().copied().filter(|b| b.abs_diff(i) <= 1).min_by_key(|b| b.abs_diff(i)).filter(|b| !clear(i, *b)).unwrap_or(i);
    let mut found: Vec<(f32, usize)> = Vec::new();
    for w in cuts.windows(3) {
        let at = entry(feats, w[0], w[1]);
        let v = worth(at, w[2]);
        if v >= 2.0 {
            found.push((v, on_bar(at)));
        }
    }
    if found.is_empty() {
        // even all the way: the bar where the most comes in, with some beats before it to build up to it
        let lead = 8.min(n / 4);
        let best = bars.iter().copied().filter(|b| *b >= lead && *b + 4 <= n).max_by(|a, b| worth(*a, n).total_cmp(&worth(*b, n)));
        found.extend(best.or(bars.first().copied()).map(|b| (0.0, b)));
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<usize> = Vec::new();
    for (_, i) in found {
        if out.len() < MOST && out.iter().all(|o| o.abs_diff(i) > 4) {
            out.push(i);
        }
    }
    out.into_iter().map(|i| beats[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 22050;

    /// Synthetic track: every sound starts exactly at the time given
    struct Song {
        pcm: Vec<f32>,
        seed: u32,
    }

    impl Song {
        fn new(secs: f64) -> Song {
            Song { pcm: vec![0.0; (secs * RATE as f64) as usize], seed: 0x1234_5678 }
        }

        fn noise(&mut self) -> f32 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            self.seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        }

        fn add(&mut self, at: f64, secs: f64, mut wave: impl FnMut(f64, f32) -> f64) {
            let first = (at * RATE as f64).ceil().max(0.0) as usize;
            for i in first..(first + (secs * RATE as f64) as usize).min(self.pcm.len()) {
                let n = self.noise();
                self.pcm[i] += wave(i as f64 / RATE as f64 - at, n) as f32;
            }
        }

        fn kick(&mut self, at: f64, gain: f64) {
            self.add(at, 0.25, |t, _| {
                let phase = 2.0 * PI * (48.0 * t + 100.0 * 0.03 * (1.0 - (-t / 0.03).exp()));
                gain * (phase.sin() * (-t / 0.08).exp() + 0.25 * (2.0 * PI * 3000.0 * t).sin() * (-t / 0.002).exp())
            });
        }

        fn snare(&mut self, at: f64, gain: f64) {
            self.add(at, 0.2, |t, n| gain * (0.6 * n as f64 * (-t / 0.05).exp() + 0.5 * (2.0 * PI * 190.0 * t).sin() * (-t / 0.04).exp()));
        }

        fn hat(&mut self, at: f64, gain: f64) {
            let mut old = 0.0;
            self.add(at, 0.06, |t, n| {
                let v = n as f64 - old;
                old = n as f64;
                gain * v * (-t / 0.015).exp()
            });
        }

        fn tone(&mut self, at: f64, secs: f64, hz: f64, gain: f64, rise: f64) {
            self.add(at, secs, |t, _| {
                let shape = (t / rise).min(1.0) * ((secs - t) / 0.02).clamp(0.0, 1.0);
                gain * shape * (1..4).map(|k| (2.0 * PI * hz * k as f64 * t).sin() / (k * k) as f64).sum::<f64>()
            });
        }

        /// Hiss, and chords that change every four beats
        fn pad(&mut self, beats: &[f64], gain: f64) {
            const ROOTS: [f64; 4] = [220.0, 174.61, 261.63, 196.0];
            for (i, bar) in beats.chunks(4).enumerate() {
                let end = beats.get(i * 4 + 4).copied().unwrap_or(bar[bar.len() - 1] + 0.5);
                for k in [1.0, 1.26, 1.5] {
                    self.tone(bar[0], end - bar[0], ROOTS[i % 4] * k, gain, 0.08);
                }
            }
            for i in 0..self.pcm.len() {
                self.pcm[i] += self.noise() * 0.004;
            }
        }

        /// Kick on every beat, snare on the second and fourth, hats on the eighths, bass between the kicks
        fn house(&mut self, beats: &[f64]) {
            for (i, w) in beats.windows(2).enumerate() {
                let half = 0.5 * (w[0] + w[1]);
                self.kick(w[0], 0.5);
                if i % 2 == 1 {
                    self.snare(w[0], 0.3);
                }
                self.hat(w[0], 0.08);
                self.hat(half, 0.12);
                self.tone(half, 0.45 * (w[1] - w[0]), 55.0, 0.2, 0.005);
            }
        }

        /// Hits given in quarters of a beat inside of a pattern of so many beats; swing makes the odd quarters late
        fn pattern(&mut self, beats: &[f64], len: usize, kicks: &[usize], snares: &[usize], hats: usize, swing: f64) {
            for (i, w) in beats.windows(2).enumerate() {
                for q in 0..4 {
                    let at = w[0] + (w[1] - w[0]) * (q as f64 + if q % 2 == 1 { swing } else { 0.0 }) / 4.0;
                    let place = (i % len) * 4 + q;
                    if kicks.contains(&place) {
                        self.kick(at, 0.5);
                        self.tone(at, 0.9 * (w[1] - w[0]), 49.0, 0.15, 0.005);
                    }
                    if snares.contains(&place) {
                        self.snare(at, 0.35);
                    }
                    if place.is_multiple_of(hats) {
                        self.hat(at, 0.1);
                    }
                }
            }
        }
    }

    /// Beats from a tempo that depends on time
    fn beats_of(from: f64, to: f64, bpm: impl Fn(f64) -> f64) -> Vec<f64> {
        let mut out = vec![from];
        let mut t = from;
        loop {
            // small steps: the tempo changes inside of a beat too
            for _ in 0..200 {
                t += 60.0 / bpm(t) / 200.0;
            }
            if t >= to {
                return out;
            }
            out.push(t);
        }
    }

    struct Score {
        median: f64,
        p95: f64,
        recall: f64,
        precision: f64,
        bars: f64,
    }

    fn score(name: &str, a: &Analysis, truth: &[f64]) -> Score {
        let near = |v: &[f64], t: f64| v.iter().map(|x| (x - t).abs()).fold(f64::MAX, f64::min);
        let (from, to) = (truth[0] - 0.05, truth[truth.len() - 1] + 0.05);
        let mine: Vec<f64> = a.beats.iter().copied().filter(|b| (from..to).contains(b)).collect();
        let mut off: Vec<f64> = truth.iter().map(|t| near(&a.beats, *t)).collect();
        let share = |v: &[f64], of: &[f64]| v.iter().filter(|t| near(of, **t) < 0.05).count() as f64 / v.len().max(1) as f64;
        let (recall, precision) = (share(truth, &a.beats), share(&mine, truth));
        off.sort_by(f64::total_cmp);
        let firsts: Vec<f64> = truth.iter().copied().step_by(4).collect();
        let bars: Vec<f64> = a.bars.iter().map(|b| a.beats[*b]).filter(|b| (from..to).contains(b)).collect();
        let s = Score { median: off[off.len() / 2] * 1000.0, p95: off[off.len() * 95 / 100] * 1000.0, recall, precision, bars: share(&bars, &firsts) };
        println!("{name}: bpm {:.2}, error median {:.1} ms, p95 {:.1} ms, recall {recall:.3}, precision {precision:.3}, bars right {:.2}, confidence {:.2}", a.bpm, s.median, s.p95, s.bars, a.confidence);
        s
    }

    fn check(s: &Score) {
        assert!(s.median < 5.0 && s.p95 < 15.0, "beats are late or early");
        assert!(s.recall > 0.97 && s.precision > 0.97, "beats are missing or extra");
    }

    /// What must hold for any input
    fn sane(a: &Analysis) {
        assert_eq!(a.beats.len(), a.strength.len());
        assert!(a.beats.windows(2).all(|w| w[1] > w[0]) && a.beats.iter().all(|b| (0.0..=a.secs).contains(b)));
        assert!(a.strength.iter().all(|s| (0.0..=1.0).contains(s)) && (0.0..=1.0).contains(&a.confidence));
        assert!(a.bars.windows(2).all(|w| w[1] > w[0]) && a.bars.iter().all(|b| *b < a.beats.len()));
        assert!(a.bpm.is_finite() && a.loudness.is_finite() && a.curve.iter().all(|c| c.is_finite()));
        assert!(a.drops.len() <= 6 && a.drops.iter().all(|d| a.beats.contains(d)));
        if a.secs > 0.0 {
            assert_eq!(a.sections[0].from, 0.0);
            assert_eq!(a.sections[a.sections.len() - 1].to, a.secs);
            assert!(a.sections.windows(2).all(|w| w[0].to == w[1].from) && a.sections.iter().all(|s| s.to > s.from && (0.0..=1.0).contains(&s.energy)));
        }
    }

    #[test]
    fn steady() {
        for bpm in [70.0, 90.0, 128.0, 140.0, 174.0] {
            let beats = beats_of(0.35, 60.0, |_| bpm);
            let mut s = Song::new(61.0);
            s.pad(&beats, 0.03);
            s.house(&beats);
            let a = analyze(&s.pcm, RATE);
            sane(&a);
            let r = score(&format!("steady {bpm}"), &a, &beats);
            check(&r);
            assert!((a.bpm / bpm - 1.0).abs() < 0.005 && a.confidence > 0.7 && r.bars > 0.9);
        }
    }

    #[test]
    fn drifting() {
        let show = |name: &str, bpm: &dyn Fn(f64) -> f64| {
            let beats = beats_of(0.2, 60.0, bpm);
            let mut s = Song::new(61.0);
            s.pad(&beats, 0.03);
            s.house(&beats);
            let a = analyze(&s.pcm, RATE);
            sane(&a);
            check(&score(name, &a, &beats));
        };
        show("drift 120 to 132", &|t| 120.0 + 12.0 * t / 60.0);
        show("drift 95 to 88", &|t| 95.0 - 7.0 * t / 60.0);
        show("wobble 3% in 20 s", &|t| 126.0 * (1.0 + 0.03 * (2.0 * PI * t / 20.0).sin()));
        show("wobble 3% in 40 s", &|t| 100.0 * (1.0 + 0.03 * (2.0 * PI * t / 40.0).sin()));
        show("jump 140 to 155", &|t| if t < 30.0 { 140.0 } else { 155.0 });
    }

    #[test]
    fn loose_playing() {
        // a drummer: 8 ms off either way, over a tempo that wanders
        let beats = beats_of(0.2, 90.0, |t| 112.0 * (1.0 + 0.015 * (2.0 * PI * t / 33.0).sin()));
        let mut s = Song::new(91.0);
        s.pad(&beats, 0.03);
        let played: Vec<f64> = beats.iter().map(|b| (b + 0.008 * s.noise() as f64).max(0.0)).collect();
        s.house(&played);
        let a = analyze(&s.pcm, RATE);
        sane(&a);
        check(&score("drummer", &a, &played));
    }

    #[test]
    fn intro_and_drop() {
        for bpm in [128.0, 150.0, 174.0] {
            let beats = beats_of(0.1, 75.0, |_| bpm);
            let mut s = Song::new(76.0);
            s.pad(&beats, 0.04);
            s.house(&beats[32..]);
            let a = analyze(&s.pcm, RATE);
            sane(&a);
            let off = (a.drops[0] - beats[32]).abs() * 1000.0;
            check(&score(&format!("intro {bpm}"), &a, &beats));
            println!("  drop error {off:.1} ms, sections {:?}", a.sections);
            assert!(off < 15.0);
            assert!(!a.sections[0].loud && (a.sections[0].to - beats[32]).abs() < 1.0 && a.sections[1].loud);
        }
    }

    #[test]
    fn breakdown() {
        let bpm = 140.0;
        let beats = beats_of(0.1, 110.0, |_| bpm);
        let mut s = Song::new(111.0);
        s.pad(&beats, 0.04);
        s.house(&beats[32..129]);
        s.house(&beats[160..]);
        let a = analyze(&s.pcm, RATE);
        sane(&a);
        check(&score("breakdown", &a, &beats));
        println!("  drops {:?} for {:.3} and {:.3}, sections {:?}", a.drops, beats[32], beats[160], a.sections);
        for d in [beats[32], beats[160]] {
            let off = a.drops[..2].iter().map(|x| (x - d).abs()).fold(f64::MAX, f64::min) * 1000.0;
            println!("  drop error {off:.1} ms");
            assert!(off < 15.0);
        }
        assert_eq!(a.sections.iter().map(|s| s.loud).collect::<Vec<_>>(), [false, true, false, true]);
    }

    #[test]
    fn drums_that_skip_beats() {
        // (name, bpm, beats in the pattern, kicks, snares, distance of the hats), places in quarters of a beat
        type Case = (&'static str, f64, usize, &'static [usize], &'static [usize], usize);
        let cases: [Case; 13] = [
            ("hip-hop 90", 90.0, 4, &[0, 7, 10], &[4, 12], 2),
            ("hip-hop 84", 84.0, 4, &[0, 3, 9, 10], &[4, 12], 2),
            ("drum and bass 174", 174.0, 4, &[0, 10], &[4, 12], 2),
            ("trap 145", 145.0, 8, &[0, 6, 20], &[8, 24], 2),
            ("trap 3+3+2 150", 150.0, 8, &[0, 6, 12, 16, 22, 28], &[8, 24], 1),
            ("phonk 130", 130.0, 4, &[0, 3, 6, 10], &[4, 12], 2),
            ("reggaeton 96", 96.0, 2, &[0, 4], &[3, 6], 2),
            ("swing hip-hop 92", 92.0, 4, &[0, 7, 9, 10], &[4, 12], 1),
            ("jersey club 138", 138.0, 4, &[0, 4, 8, 11, 14], &[6, 12], 4),
            ("drum and bass 172, ghosts", 172.0, 8, &[0, 10, 16, 23, 26], &[4, 7, 12, 20, 28, 31], 2),
            ("breakbeat 165", 165.0, 8, &[0, 2, 10, 11, 16, 18, 26], &[4, 7, 9, 12, 15, 20, 23, 25, 30], 2),
            ("dubstep 140", 140.0, 8, &[0, 13, 19], &[8, 24], 2),
            ("rock 110", 110.0, 4, &[0, 8, 10], &[4, 12], 2),
        ];
        for (name, bpm, len, kicks, snares, hats) in cases {
            let beats = beats_of(0.25, 70.0, |_| bpm);
            let mut s = Song::new(71.0);
            s.pad(&beats, 0.03);
            s.pattern(&beats, len, kicks, snares, hats, if name.contains("swing") { 0.24 } else { 0.0 });
            let a = analyze(&s.pcm, RATE);
            sane(&a);
            check(&score(name, &a, &beats));
        }
    }

    #[test]
    fn no_music() {
        let mut s = Song::new(30.0);
        for i in 0..s.pcm.len() {
            s.pcm[i] = s.noise() * 0.3;
        }
        let a = analyze(&s.pcm, RATE);
        sane(&a);
        println!("noise: confidence {:.2}, loudness {:.1}, sections {:?}, drops {:?}", a.confidence, a.loudness, a.sections, a.drops);
        assert!(a.confidence < 0.15);
        // bursts at random times, like words
        let mut s = Song::new(40.0);
        let mut t = 0.3;
        while t < 39.0 {
            let (long, hz) = (0.08 + 0.12 * s.noise().abs() as f64, 120.0 + 40.0 * s.noise() as f64);
            s.tone(t, long, hz, 0.3, 0.02);
            t += long + 0.02 + 0.25 * s.noise().abs() as f64;
        }
        let a = analyze(&s.pcm, RATE);
        sane(&a);
        println!("random bursts: confidence {:.2}", a.confidence);
        assert!(a.confidence < 0.2);
        for (name, pcm) in [("silence", vec![0.0; RATE as usize * 20]), ("dc", vec![0.5; RATE as usize * 20])] {
            let a = analyze(&pcm, RATE);
            sane(&a);
            println!("{name}: confidence {:.2}, loudness {:.1}, beats {}, drops {:?}", a.confidence, a.loudness, a.beats.len(), a.drops);
            assert!(a.confidence < 0.05);
        }
        assert!(analyze(&vec![0.0; RATE as usize * 20], RATE).drops.is_empty());
    }

    #[test]
    fn odd_input() {
        let beats = beats_of(0.0, 3.0, |_| 128.0);
        let mut s = Song::new(3.0);
        s.house(&beats);
        for n in [0, 1, 2, 100, 1024, 5000, 22050, 44100, 66150] {
            sane(&analyze(&s.pcm[..n], RATE));
        }
        for rate in [0, 1, 100, 8000, 11025, 44100, 192_000, u32::MAX] {
            sane(&analyze(&s.pcm, rate));
        }
        for n in 0..60 {
            // scraps of noise and beeps of any length
            let mut s = Song::new(0.05 + 0.17 * n as f64);
            for k in 0..n {
                let (at, gain) = (s.noise().abs() as f64 * 10.0, s.noise().abs() as f64);
                if k % 2 == 0 { s.snare(at, gain) } else { s.tone(at, gain, 300.0, gain, 0.01) }
            }
            sane(&analyze(&s.pcm, RATE));
        }
        let mut bad = s.pcm.clone();
        for (i, v) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30].into_iter().enumerate() {
            bad[i * 9000 + 5] = v;
        }
        sane(&analyze(&bad, RATE));
    }

    #[test]
    fn other_rates() {
        // the same song told to be at another rate is the same song at another speed
        let beats = beats_of(0.35, 60.0, |_| 128.0);
        for rate in [16_000u32, 44_100, 48_000] {
            let mut s = Song::new(60.5);
            s.house(&beats);
            let n = (60.5 * rate as f64) as usize;
            let pcm: Vec<f32> = (0..n)
                .map(|i| {
                    let at = i as f64 * RATE as f64 / rate as f64;
                    let (k, f) = (at as usize, at.fract() as f32);
                    s.pcm.get(k).copied().unwrap_or(0.0) * (1.0 - f) + s.pcm.get(k + 1).copied().unwrap_or(0.0) * f
                })
                .collect();
            let a = analyze(&pcm, rate);
            sane(&a);
            check(&score(&format!("rate {rate}"), &a, &beats));
        }
    }

    #[test]
    fn loudness_of_a_sine() {
        // BS.1770: a full scale sine of 997 Hz in one channel reads -3.01
        for rate in [22_050u32, 48_000] {
            let pcm: Vec<f32> = (0..rate * 10).map(|i| (2.0 * PI * 997.0 * i as f64 / rate as f64).sin() as f32).collect();
            let a = analyze(&pcm, rate);
            println!("sine at {rate}: {:.2}", a.loudness);
            assert!((a.loudness + 3.01).abs() < 0.2);
        }
    }

    #[test]
    fn four_minutes() {
        let beats = beats_of(0.35, 240.0, |t| 140.0 + 0.02 * t);
        let mut s = Song::new(241.0);
        s.pad(&beats, 0.03);
        s.house(&beats);
        for rate in [RATE, 2 * RATE] {
            let pcm: Vec<f32> = if rate == RATE { s.pcm.clone() } else { s.pcm.iter().flat_map(|v| [*v, *v]).collect() };
            let from = std::time::Instant::now();
            let a = analyze(&pcm, rate);
            println!("four minutes at {rate} Hz took {:.2} s", from.elapsed().as_secs_f64());
            check(&score("slow drift", &a, &beats));
        }
    }

    #[test]
    #[ignore = "a survey, not a check: made-up drum patterns at random tempos"]
    fn survey() {
        let mut dice = Song::new(1.0);
        let mut roll = |n: usize| ((dice.noise().abs() * n as f32) as usize).min(n - 1);
        let mut count = [0; 5];
        const NAMES: [&str; 5] = ["right", "double", "half", "off the beat", "other"];
        for _ in 0..60 {
            let bpm = 80.0 + roll(96) as f64 + roll(10) as f64 / 10.0;
            let (len, snares) = if bpm > 125.0 && roll(2) == 0 { (8, vec![8, 24]) } else { (8, vec![4, 12, 20, 28]) };
            let kicks: Vec<usize> = (0..32).filter(|q| *q == 0 || (!snares.contains(q) && roll(100) < if q % 8 == 0 { 60 } else if q % 2 == 0 { 25 } else { 8 })).collect();
            let hats = 1 + roll(2);
            let beats = beats_of(0.25, 60.0, |_| bpm);
            let mut s = Song::new(61.0);
            s.pad(&beats, 0.01 + 0.01 * roll(4) as f64);
            s.pattern(&beats, len, &kicks, &snares, hats, 0.0);
            let a = analyze(&s.pcm, RATE);
            let hit = |t: f64| a.beats.iter().any(|b| (b - t).abs() < 0.03);
            let share = |ts: &[f64]| ts.iter().filter(|t| hit(**t)).count() as f64 / ts.len() as f64;
            let halves: Vec<f64> = beats.windows(2).map(|w| 0.5 * (w[0] + w[1])).collect();
            let (on, off, ratio) = (share(&beats), share(&halves), a.bpm / bpm);
            let kind = match () {
                _ if on > 0.95 && off < 0.05 => 0,
                _ if on > 0.95 && off > 0.95 => 1,
                _ if (ratio - 0.5).abs() < 0.01 && on > 0.45 => 2,
                _ if (ratio - 1.0).abs() < 0.01 && off > 0.9 => 3,
                _ => 4,
            };
            count[kind] += 1;
            if kind > 0 {
                println!("{} at {bpm}: found {:.1}, confidence {:.2}, kicks {kicks:?}, snares {snares:?}, hats {hats}", NAMES[kind], a.bpm, a.confidence);
            }
        }
        println!("{:?}", NAMES.iter().zip(count).collect::<Vec<_>>());
    }
}
