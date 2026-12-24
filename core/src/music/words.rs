//! When every word of the lyrics is really sung. The lyrics only say when a line starts, so the voice is taken
//! out of the track (what repeats every four bars is the beat, the voice is in the middle of the stereo) and
//! learns its own letters: a chain of letters per line is laid over the sound again and again, and each time
//! the sound of the letters is worked out from the last result. No models to download, any language with letters.
//! Repeated phrases are heard together, which is what makes choruses with several voices readable.
use super::analysis::{Analysis, Fft};
use super::lyrics::Line;
use super::{RATE, catalog, dir};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Raised when the results change, so that cached ones are thrown away
const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub line: usize,
    /// as written, with its punctuation
    pub text: String,
    pub from: f64,
    pub to: f64,
    /// the vowels: where every syllable is heard
    pub syl: Vec<f64>,
}

/// Frames of the voice per second
const FPS: f64 = 100.0;
const HOP: usize = 160;
const WIN: usize = 1024;
const BINS: usize = WIN / 2 + 1;
const MEL: usize = 30;
const CEP: usize = 13;
const DIM: usize = 2 * CEP;
const PASSES: usize = 14;
/// How many of the last passes hear repeated phrases together
const TIED: usize = 5;
const VOWELS: &[u8] = b"aoueiy";
/// How far the lines usually are from their times in the lyrics, seconds
const SURE: f64 = 0.07;
const SHIFTS: [f64; 5] = [0.0, -0.15, 0.15, -0.3, 0.3];
const NEVER: f32 = -1e9;

/// Letters as sounds, '-' for silent ones. 0x430.. are the Russian ones in alphabet order
fn sound(c: char) -> Option<u8> {
    const RU: &[u8; 32] = b"abvgdeJzijklmnoprstufhcCSS-y-eua";
    const EN: &[u8; 26] = b"abkdefghiJklmnopkrstuvvkiz";
    let c = c.to_lowercase().next().unwrap_or(c);
    Some(match c as u32 {
        u @ 0x430..=0x44f => RU[(u - 0x430) as usize],
        0x451 => b'o',
        0x454 => b'e',
        0x456 | 0x457 => b'i',
        0x45e => b'u',
        0x491 => b'g',
        u @ 0x61..=0x7a => EN[(u - 0x61) as usize],
        _ => {
            let l = catalog::latin(&c.to_string());
            let l = l.chars().next().filter(char::is_ascii_lowercase)?;
            EN[l as usize - 0x61]
        }
    })
}

/// A word as sounds: (sound, how many letters of the word are behind it)
fn spell(w: &str) -> Vec<u8> {
    let latin = w.chars().any(|c| c.is_ascii_alphabetic());
    let mut s: Vec<u8> = w.chars().filter_map(sound).filter(|c| *c != b'-').collect();
    if latin {
        // "love", "you": a silent e and two letters for one vowel
        if s.len() > 3 && w.to_lowercase().trim_end_matches(|c: char| !c.is_alphanumeric()).ends_with('e') && s[..s.len() - 1].iter().any(|c| VOWELS.contains(c)) {
            s.pop();
        }
        s.dedup_by(|b, a| VOWELS.contains(a) && VOWELS.contains(b));
    }
    s
}

/// When every character of a word shows up: with its syllable, a bit before the vowel is heard
pub fn letters(w: &Word) -> Vec<f64> {
    let all: Vec<char> = w.text.chars().collect();
    let mut vowels: Vec<usize> = (0..all.len()).filter(|&i| sound(all[i]).is_some_and(|s| VOWELS.contains(&s))).collect();
    if vowels.len() != w.syl.len() {
        // two letters for one vowel and silent ones
        let n = w.syl.len();
        vowels = (0..n).map(|k| vowels.get(k * vowels.len() / n.max(1)).copied().unwrap_or(k * all.len() / n.max(1))).collect();
    }
    (0..all.len())
        .map(|i| {
            let k = vowels.iter().position(|&v| v >= i).unwrap_or(vowels.len().saturating_sub(1));
            w.syl.get(k).copied().unwrap_or(w.from) - 0.06 + 0.006 * i as f64
        })
        .collect()
}

/// Words of a line and whether they are sung by the backing voice: "(...)"
fn split(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut deep = 0;
    for w in text.split_whitespace() {
        let open = w.chars().filter(|c| *c == '(').count() as i32;
        let close = w.chars().filter(|c| *c == ')').count() as i32;
        let back = deep > 0 || open > 0;
        deep = (deep + open - close).max(0);
        // "a/b" and "a-b" stay one word, a dash alone isn't one
        if w.chars().any(char::is_alphanumeric) {
            out.push((w.trim_matches(['(', ')']).to_string(), back));
        }
    }
    out
}

/// The voice: log mel bands and cepstra with their changes, one row per 10 ms
struct Voice {
    n: usize,
    mel: Vec<[f32; MEL]>,
    x: Vec<[f32; DIM]>,
    /// how suddenly the voice gets louder, 0..1.4
    rise: Vec<f32>,
    /// how loud it is, about 0..1
    loud: Vec<f32>,
}

fn quantile(v: &[f32], q: f32) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get(((v.len().max(1) - 1) as f32 * q) as usize).copied().unwrap_or(0.0)
}

/// Runs f for every item on all cores, results in order
fn each<T: Send, F: Fn(usize) -> T + Sync>(n: usize, f: F) -> Vec<T> {
    let k = std::thread::available_parallelism().map_or(4, |c| c.get()).min(12).min(n.max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut all: Vec<(usize, T)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..k)
            .map(|_| {
                sc.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            return mine;
                        }
                        mine.push((i, f(i)));
                    }
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    all.sort_by_key(|a| a.0);
    all.into_iter().map(|a| a.1).collect()
}

fn listen(pcm: &[i16], rhythm: &Analysis) -> Voice {
    // 16 kHz: every third sample after a low pass
    let taps: Vec<f32> = (-24i32..=24)
        .map(|k| {
            let t = k as f32;
            let s = if k == 0 { 1.0 } else { (std::f32::consts::PI * t * 0.31).sin() / (std::f32::consts::PI * t * 0.31) };
            0.31 * s * (0.54 + 0.46 * (std::f32::consts::PI * t / 25.0).cos())
        })
        .collect();
    let frames = pcm.len() / 2;
    let step = (RATE / 16_000) as usize;
    let n16 = frames / step;
    let parts = each(n16.div_ceil(65_536), |p| {
        (p * 65_536..((p + 1) * 65_536).min(n16))
            .map(|i| {
                let (mut m, mut s) = (0.0, 0.0);
                for (k, t) in taps.iter().enumerate() {
                    let j = (i * step + k) as i64 - 24;
                    if j >= 0 && (j as usize) < frames {
                        let (l, r) = (pcm[j as usize * 2] as f32 / 32768.0, pcm[j as usize * 2 + 1] as f32 / 32768.0);
                        m += t * (l + r) * 0.5;
                        s += t * (l - r) * 0.5;
                    }
                }
                (m, s)
            })
            .collect::<Vec<_>>()
    });
    let x: Vec<(f32, f32)> = parts.concat();
    let n = x.len() / HOP;
    let fft = Fft::new(WIN);
    let win: Vec<f32> = (0..WIN).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WIN as f32).cos()).collect();
    // both channels in one transform: the middle is the real part, the sides the imaginary one
    let spec: Vec<(Vec<f32>, Vec<f32>)> = each(n, |t| {
        let (mut re, mut im) = (vec![0f32; WIN], vec![0f32; WIN]);
        for i in 0..WIN {
            let j = (t * HOP + i) as i64 - (WIN / 2) as i64;
            if j >= 0 && (j as usize) < x.len() {
                re[i] = x[j as usize].0 * win[i];
                im[i] = x[j as usize].1 * win[i];
            }
        }
        fft.run(&mut re, &mut im);
        (0..BINS)
            .map(|k| {
                let q = (WIN - k) % WIN;
                let (a, b) = ((re[k] + re[q]) / 2.0, (im[k] - im[q]) / 2.0);
                let (c, d) = ((im[k] + im[q]) / 2.0, (re[q] - re[k]) / 2.0);
                (a.hypot(b), c.hypot(d))
            })
            .unzip()
    });
    // four bars; without a steady beat nothing is known to repeat
    let b = &rhythm.beats;
    let bar4 = if b.len() > 32 && rhythm.confidence > 0.2 { 16.0 * (b[b.len() - 1] - b[0]) / (b.len() - 1) as f64 * FPS } else { 0.0 };
    let voice: Vec<Vec<f32>> = each(n, |t| {
        let mut reps: Vec<(usize, f32)> = Vec::new();
        for k in (-6i32..=6).filter(|k| *k != 0 && bar4 > 0.0) {
            let q = t as f64 + k as f64 * bar4;
            if q >= 0.0 && q < n as f64 - 1.0 {
                reps.push((q as usize, q.fract() as f32));
            }
        }
        let mut v = vec![0f32; reps.len()];
        (0..BINS)
            .map(|k| {
                let (m, s) = (spec[t].0[k], spec[t].1[k]);
                let bg = if reps.is_empty() {
                    0.0
                } else {
                    for (o, (i, f)) in v.iter_mut().zip(&reps) {
                        *o = spec[*i].0[k] * (1.0 - f) + spec[i + 1].0[k] * f;
                    }
                    v.sort_by(f32::total_cmp);
                    v[(0.35 * (v.len() - 1) as f32) as usize]
                };
                (m - bg).max(0.0) * (1.0 - s / (m + 1e-6)).clamp(0.05, 1.0)
            })
            .collect()
    });
    drop(spec);
    let mel = |f: f32| 2595.0 * (1.0 + f / 700.0).log10();
    let edge: Vec<f32> = (0..MEL + 2).map(|i| 700.0 * (10f32.powf((mel(120.0) + (mel(7600.0) - mel(120.0)) * i as f32 / (MEL + 1) as f32) / 2595.0) - 1.0)).collect();
    let bank: Vec<[f32; MEL]> = each(n, |t| {
        std::array::from_fn(|i| {
            let (a, b, c) = (edge[i], edge[i + 1], edge[i + 2]);
            (0..BINS).map(|k| k as f32 * 16_000.0 / WIN as f32).zip(&voice[t]).filter(|(f, _)| *f > a && *f < c).map(|(f, v)| v * ((f - a) / (b - a)).min((c - f) / (c - b))).sum()
        })
    });
    let floor = 0.02 * quantile(&bank.iter().step_by(7).flatten().copied().collect::<Vec<_>>(), 0.5) + 1e-4;
    let mel: Vec<[f32; MEL]> = bank.iter().map(|b| b.map(|v| (v + floor).ln())).collect();
    let cep: Vec<[f32; CEP]> = mel.iter().map(|m| std::array::from_fn(|j| (0..MEL).map(|i| m[i] * (std::f32::consts::PI * (i as f32 + 0.5) * j as f32 / MEL as f32).cos()).sum())).collect();
    let at = |t: i64| &cep[t.clamp(0, n as i64 - 1) as usize];
    let mut x: Vec<[f32; DIM]> = (0..n as i64)
        .map(|t| std::array::from_fn(|j| if j < CEP { at(t)[j] } else { (at(t + 2)[j - CEP] - at(t - 2)[j - CEP] + 0.5 * (at(t + 1)[j - CEP] - at(t - 1)[j - CEP])) / 2.5 }))
        .collect();
    for j in 0..DIM {
        let m = x.iter().map(|r| r[j]).sum::<f32>() / n.max(1) as f32;
        let s = (x.iter().map(|r| (r[j] - m).powi(2)).sum::<f32>() / n.max(1) as f32).sqrt().max(1e-6);
        x.iter_mut().for_each(|r| r[j] = (r[j] - m) / s);
    }
    let mut rise: Vec<f32> = (0..n).map(|t| if t == 0 || t + 1 >= n { 0.0 } else { (3..26).map(|i| (mel[t + 1][i] - mel[t - 1][i]).max(0.0)).sum::<f32>() / 23.0 }).collect();
    let top = quantile(&rise, 0.95).max(1e-6);
    rise.iter_mut().for_each(|v| *v = (*v / top).min(1.4));
    let mut loud: Vec<f32> = mel.iter().map(|m| m[4..22].iter().sum::<f32>() / 18.0).collect();
    let (a, b) = (quantile(&loud, 0.1), quantile(&loud, 0.9));
    loud.iter_mut().for_each(|v| *v = (*v - a) / (b - a).max(1e-6));
    Voice { n, mel, x, rise, loud }
}

/// One step of the chain of letters
#[derive(Clone)]
struct Node {
    /// index of the sound, 0 is a pause or anything else
    id: usize,
    stay: bool,
    /// frames after which staying gets expensive
    most: u16,
    /// first step of a vowel
    vowel: bool,
    /// first step of a word: the pause in front may be left out
    word: bool,
    /// the first word of a line: when the lyrics say it is sung
    at: Option<f64>,
    /// frames it may be in
    lo: usize,
    hi: usize,
    chain: usize,
}

/// A line of the lyrics
struct Chain {
    line: usize,
    at: f64,
    lo: usize,
    hi: usize,
    /// ends with a pause
    nodes: Vec<Node>,
    /// (text, nodes, vowel nodes)
    words: Vec<(String, std::ops::Range<usize>, Vec<usize>)>,
    /// this many of the first words are sung by the backing voice
    back: usize,
    /// how many times one phrase is repeated in the line
    copies: usize,
    /// the same line elsewhere in the song: frames to add
    same: Vec<i64>,
}

fn chains(lines: &[Line], n: usize, names: &mut Vec<(u8, u8)>) -> Vec<Chain> {
    let mut id = |c: u8, half: u8| {
        names.iter().position(|x| *x == (c, half)).unwrap_or_else(|| {
            names.push((c, half));
            names.len() - 1
        })
    };
    let mut out: Vec<Chain> = Vec::new();
    for (line, l) in lines.iter().enumerate() {
        let next = lines.get(line + 1).map_or(l.at + 12.0, |x| x.at).min(l.at + 12.0);
        let frame = |t: f64| ((t * FPS).max(0.0) as usize).min(n);
        let (lo, hi) = (frame(l.at - 0.4), frame(next + 0.3));
        let words = split(&l.text);
        // backing words in front of the main ones are sung before them, the later ones over them
        let back = words.iter().position(|w| !w.1).unwrap_or(words.len());
        let main: Vec<(&String, Vec<u8>)> = words.iter().enumerate().filter(|(i, w)| !w.1 || *i < back).map(|w| (&w.1.0, spell(&w.1.0))).filter(|w| !w.1.is_empty()).collect();
        if main.is_empty() || hi < lo + 20 {
            continue;
        }
        let m = main.len();
        let copies = (2..=4).find(|k| m % k == 0 && main.chunks(m / k).all(|c| c.iter().zip(&main).all(|(a, b)| a.1 == b.1))).unwrap_or(1);
        let mut c = Chain { line, at: l.at, lo, hi, nodes: vec![], words: vec![], back, copies, same: vec![0] };
        let blank = Node { id: 0, stay: true, most: u16::MAX, vowel: false, word: false, at: None, lo, hi, chain: out.len() };
        for (w, s) in &main {
            let from = c.nodes.len();
            let mut syl = Vec::new();
            for &p in s {
                let v = VOWELS.contains(&p);
                // at least 60 ms of a vowel and 30 ms of anything else
                let steps: &[(u8, bool)] = if v { &[(1, false), (1, false), (1, true), (2, false), (2, false), (2, true)] } else { &[(1, true), (2, false), (2, true)] };
                if v {
                    syl.push(c.nodes.len());
                }
                for (q, &(half, stay)) in steps.iter().enumerate() {
                    let first = c.nodes.len() == from;
                    c.nodes.push(Node { id: id(p, half), stay, most: if v { 14 } else { 8 }, vowel: v && q == 0, word: first, at: (first && from == 0).then_some(l.at), ..blank });
                }
            }
            c.words.push((w.to_string(), from..c.nodes.len(), syl));
            c.nodes.push(blank.clone());
        }
        out.push(c);
    }
    out
}

/// How differently two moments of the voice sound, over some frames
fn unlike(v: &Voice, a: i64, b: i64, len: i64) -> f32 {
    let (mut s, mut k) = (0.0, 0);
    for i in (0..len).step_by(2) {
        let (p, q) = (a + i, b + i);
        if p >= 0 && q >= 0 && (p as usize) < v.n && (q as usize) < v.n {
            s += v.mel[p as usize].iter().zip(&v.mel[q as usize]).map(|(x, y)| (x - y).powi(2)).sum::<f32>();
            k += 1;
        }
    }
    if k < 10 { f32::MAX } else { s / k as f32 }
}

/// Lines with the same words sound the same in the whole song: finds exactly how far apart they are
fn pair(v: &Voice, all: &mut [Chain]) {
    let key = |c: &Chain| c.words.iter().map(|w| w.0.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>()).collect::<Vec<_>>().join(" ");
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in all.iter().enumerate().filter(|(_, c)| c.words.len() > 1) {
        groups.entry(key(c)).or_default().push(i);
    }
    for g in groups.into_values().filter(|g| g.len() > 1) {
        let f = |i: usize| (all[i].at * FPS).round() as i64;
        let a = g[0];
        let len = (all[a].hi - all[a].lo) as i64;
        let mut shift = vec![0i64];
        for &b in &g[1..] {
            let d = f(b) - f(a);
            let best = (d - 60..=d + 60).min_by(|x, y| unlike(v, f(a), f(a) + x, len).total_cmp(&unlike(v, f(a), f(a) + y, len))).unwrap_or(d);
            shift.push(best);
        }
        for (k, &i) in g.iter().enumerate() {
            all[i].same = shift.iter().map(|s| s - shift[k]).collect();
        }
    }
}

/// How likely every frame is every sound
struct Model {
    e: Vec<Vec<f32>>,
}

impl Model {
    fn learn(v: &Voice, label: &[usize], names: usize) -> Model {
        let mut n = vec![0f32; names];
        let mut mu = vec![[0f32; DIM]; names];
        let mut var = vec![[0f32; DIM]; names];
        for (x, &l) in v.x.iter().zip(label) {
            n[l] += 1.0;
            (0..DIM).for_each(|j| mu[l][j] += x[j]);
        }
        for l in 0..names {
            mu[l].iter_mut().for_each(|m| *m /= n[l] + 4.0);
        }
        for (x, &l) in v.x.iter().zip(label) {
            (0..DIM).for_each(|j| var[l][j] += (x[j] - mu[l][j]).powi(2));
        }
        for l in 0..names {
            var[l].iter_mut().for_each(|s| *s = if n[l] > 0.0 { (*s + 6.0) / (n[l] + 6.0) + 0.08 } else { 1.0 });
        }
        let norm: Vec<f32> = var.iter().map(|s| s.iter().map(|v| v.ln()).sum()).collect();
        let e = each(v.n, |t| {
            let x = &v.x[t];
            let mut r: Vec<f32> = (0..names).map(|l| -0.5 * ((0..DIM).map(|j| (x[j] - mu[l][j]).powi(2) / var[l][j]).sum::<f32>() + norm[l])).collect();
            // a pause is also anything the lyrics don't have
            let any = -0.5 * (x.iter().map(|v| v * v / 1.15).sum::<f32>() + DIM as f32 * 1.15f32.ln()) - 3.0;
            r[0] = r[0].max(any) + (-(r[0] - any).abs()).exp().ln_1p();
            r
        });
        Model { e }
    }
}

/// What the model hears and how much the lyrics are trusted, for one pass
struct Pass<'a> {
    v: &'a Voice,
    m: &'a Model,
    names: &'a [(u8, u8)],
    /// of the early passes: words are where the voice is loud
    help: f32,
    /// the lyrics are this much ahead of the sound
    late: f64,
    tied: bool,
}

impl Pass<'_> {
    fn hear(&self, t: i64, id: usize) -> f32 {
        let t = t.clamp(0, self.v.n as i64 - 1) as usize;
        let mut e = 0.6 * self.m.e[t][id];
        if self.help > 0.0 {
            e += self.help * (self.v.loud[t] - 0.55) * if id == 0 { -2.0 } else if VOWELS.contains(&self.names[id].0) { 1.0 } else { 0.0 };
        }
        e
    }

    /// The best way through the nodes: one for every frame of lo..hi, and how much better it is than no words
    fn walk(&self, nodes: &[Node], lo: usize, hi: usize, hear: &dyn Fn(usize, &Node) -> f32) -> Option<(f32, Vec<usize>)> {
        let k = nodes.len();
        if hi < lo + 10 || k < 3 {
            return None;
        }
        let (stay0, go0, stay, go) = (0.93f32.ln(), 0.07f32.ln(), 0.72f32.ln(), 0.28f32.ln());
        let mut score = vec![NEVER; k];
        let mut dur = vec![0u16; k];
        let mut rows: Vec<(usize, Vec<u8>)> = Vec::with_capacity(hi - lo);
        score[0] = 0.0;
        let (mut a, mut none) = (0, 0.0);
        for t in lo..hi {
            while a + 1 < k && nodes[a].hi < t {
                score[a] = NEVER;
                a += 1;
            }
            let z = a + nodes[a..].iter().take_while(|n| n.lo <= t).count();
            let mut row = vec![0u8; z - a];
            // from the end, so that the values in front are still those of the last frame
            for i in (a..z).rev() {
                let n = &nodes[i];
                let mut best = if n.stay { score[i] + if n.id == 0 { stay0 } else { stay } - if dur[i] > n.most { 2.5 } else { 0.0 } } else { NEVER };
                let mut from = 0;
                for j in 1..=if n.word { 2 } else { 1 } {
                    if i >= a + j {
                        let v = score[i - j] + if nodes[i - j].id == 0 { go0 } else { go };
                        if v > best {
                            (best, from) = (v, j);
                        }
                    }
                }
                if best <= NEVER / 2.0 {
                    score[i] = NEVER;
                    continue;
                }
                dur[i] = if from > 0 { 0 } else { dur[i].saturating_add(1) };
                if from > 0 && n.vowel {
                    best += 2.5 * self.v.rise[t];
                }
                if let (true, Some(at)) = (from > 0, n.at) {
                    // the time in the lyrics is usually a bit after the first sound
                    best -= (((t as f64 / FPS - at - self.late + 0.05) / SURE).powi(2) / 2.0).min(60.0) as f32;
                }
                row[i - a] = from as u8;
                score[i] = best + hear(t, n);
            }
            none += hear(t, &nodes[k - 1]) + stay0;
            rows.push((a, row));
        }
        // the pause at the end, or the last word when the next one follows at once
        let mut i = if score[k - 1] > score[k - 2] { k - 1 } else { k - 2 };
        if score[i] < NEVER / 2.0 {
            return None;
        }
        let worth = score[i] - none;
        let mut path = vec![0; hi - lo];
        for (p, (a, row)) in path.iter_mut().zip(&rows).rev() {
            *p = i;
            i -= row[i - a] as usize;
        }
        Some((worth, path))
    }

    /// A line that is one phrase several times: they follow each other in whole or half beats and are sung the
    /// same way, so one of them is laid out over the sound of all. Returns the frames its nodes start on
    fn phrase(&self, c: &Chain, lo: usize, hi: usize, beat: f64) -> Option<Vec<Option<usize>>> {
        let k = c.nodes.len() / c.copies;
        let near = (hi - lo) as f64 / FPS / c.copies as f64;
        let mut nodes = vec![Node { id: 0, stay: true, most: u16::MAX, vowel: false, word: false, at: None, lo: 0, hi: usize::MAX, chain: 0 }];
        nodes.extend(c.nodes[..k].iter().map(|n| Node { lo: 0, hi: usize::MAX, ..*n }));
        let mut best: Option<(f32, usize, Vec<usize>)> = None;
        for h in 1..=32 {
            let secs = h as f64 * beat / 2.0;
            let lag = (secs * FPS).round() as usize;
            if secs < near * 0.45 || secs > near * 1.35 || lo + lag * (c.copies - 1) >= hi {
                continue;
            }
            let hear = |t: usize, n: &Node| {
                let mut s = 0.0;
                for d in &c.same {
                    for q in 0..c.copies {
                        s += self.hear(t as i64 + d + (q * lag) as i64, n.id);
                    }
                }
                s / (c.same.len() * c.copies) as f32
            };
            let end = ((c.at * FPS) as usize + lag).min(hi - lag * (c.copies - 1));
            if let Some((w, p)) = self.walk(&nodes, lo, end, &hear) {
                let w = w * c.copies as f32 + if h % 2 == 0 { 20.0 } else { 0.0 };
                if best.as_ref().is_none_or(|b| w > b.0) {
                    best = Some((w, lag, p));
                }
            }
        }
        let (_, lag, p) = best?;
        let first: Vec<Option<usize>> = (1..=k).map(|i| p.iter().position(|x| *x == i).map(|f| lo + f)).collect();
        Some((0..c.copies).flat_map(|q| first.iter().map(move |f| f.map(|f| f + q * lag)).collect::<Vec<_>>()).collect())
    }
}

/// Words of the whole song with their times
pub fn align(pcm: &[i16], rhythm: &Analysis, lines: &[Line]) -> Vec<Word> {
    let v = listen(pcm, rhythm);
    let mut names = vec![(b'_', 0)];
    let mut all = chains(lines, v.n, &mut names);
    if v.n < 200 || all.is_empty() {
        return vec![];
    }
    pair(&v, &mut all);
    let b = &rhythm.beats;
    let beat = if b.len() > 8 { (b[b.len() - 1] - b[0]) / (b.len() - 1) as f64 } else { 0.0 };
    // lyrics can be early or late as a whole: the shift the voice agrees with best
    let tries = each(SHIFTS.len(), |i| lay(&v, &all, &names, beat, SHIFTS[i]));
    let Some((_, from, when)) = tries.into_iter().flatten().max_by(|a, b| a.0.total_cmp(&b.0)) else { return vec![] };
    let mut out = Vec::new();
    for (c, &f) in all.iter().zip(&from) {
        for (text, nodes, syl) in c.words.iter().skip(c.back) {
            let secs = |i: usize| when.get(f + i).copied().flatten().map(|t| t as f64 / FPS);
            let Some(start) = secs(nodes.start) else { continue };
            // the pause after a word, or the next word when there was none
            let end = (nodes.end..(nodes.end + 2)).find_map(secs).unwrap_or(start + 0.3);
            out.push(Word { line: c.line, text: text.clone(), from: start, to: end, syl: syl.iter().filter_map(|&s| secs(s)).collect() });
        }
    }
    out
}

/// Learns the letters with the lyrics shifted by so much. Returns how well they fit, the first node of every
/// line and the frame every node starts on
fn lay(v: &Voice, all: &[Chain], names: &[(u8, u8)], beat: f64, late: f64) -> Option<(f32, Vec<usize>, Vec<Option<usize>>)> {
    // at first the words are spread over the line evenly
    let mut label = vec![0usize; v.n];
    for c in all {
        let k = c.nodes.len();
        let from = ((c.at + late).max(0.0) * FPS) as usize;
        let to = ((c.at + late + (0.024 * k as f64).max(0.8)) * FPS).min(c.hi as f64 - 0.3 * FPS) as usize;
        for t in from..to.min(v.n) {
            label[t] = c.nodes[(t - from) * k / (to - from).max(1)].id;
        }
    }
    let mut song = vec![Node { id: 0, stay: true, most: u16::MAX, vowel: false, word: false, at: None, lo: 0, hi: all[0].hi, chain: 0 }];
    let from: Vec<usize> = all.iter().map(|c| { song.extend(c.nodes.iter().cloned()); song.len() - c.nodes.len() }).collect();
    // the pause between two lines lasts till the next one
    for i in 1..all.len() {
        song[from[i] - 1].hi = all[i].hi;
    }
    if let Some(l) = song.last_mut() {
        l.hi = v.n;
    }
    // where every node starts
    let mut when: Vec<Option<usize>> = vec![None; song.len()];
    let mut worth = 0.0;
    for it in 0..PASSES {
        let m = Model::learn(v, &label, names.len());
        let p = Pass {
            v,
            m: &m,
            names,
            help: (6 - it.min(6)) as f32 * 0.6,
            late,
            tied: it + TIED >= PASSES,
        };
        let hear = |t: usize, n: &Node| {
            let same = &all[n.chain].same;
            if !p.tied || n.id == 0 || same.len() < 2 {
                return p.hear(t as i64, n.id);
            }
            same.iter().map(|d| p.hear(t as i64 + d, n.id)).sum::<f32>() / same.len() as f32
        };
        let (w, path) = p.walk(&song, 0, v.n, &hear)?;
        worth = w;
        when = vec![None; song.len()];
        for (t, &i) in path.iter().enumerate().rev() {
            when[i] = Some(t);
        }
        if p.tied && beat > 0.0 {
            for (i, c) in all.iter().enumerate().filter(|(_, c)| c.copies > 1) {
                let lo = if from[i] > 1 { when[from[i] - 1].or(when[from[i] - 2]).unwrap_or(c.lo) } else { c.lo }.clamp(c.lo, c.hi - 10);
                let hi = all.get(i + 1).and_then(|_| when[from[i + 1]]).unwrap_or(c.hi).clamp(lo + 10, c.hi.max(lo + 10));
                if let Some(w) = p.phrase(c, lo, hi, beat) {
                    when[from[i]..from[i] + w.len()].copy_from_slice(&w);
                }
            }
        }
        // nodes that were left out are pauses
        label.iter_mut().for_each(|l| *l = 0);
        let on: Vec<(usize, usize)> = when.iter().enumerate().filter_map(|(i, t)| Some((i, (*t)?))).collect();
        for (k, &(i, t)) in on.iter().enumerate() {
            let end = on.get(k + 1).map_or(v.n, |n| n.1);
            label[t.min(end)..end].fill(song[i].id);
        }
    }
    Some((worth, from, when))
}

/// The same, worked out once for a sound and its lyrics and kept
pub fn find(path: &Path, pcm: &[i16], rhythm: &Analysis, lines: &[Line]) -> Vec<Word> {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |b: &[u8]| b.iter().for_each(|b| h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3));
    add(format!("{VERSION}|{}|{}", path.to_string_lossy().to_lowercase(), pcm.len()).as_bytes());
    lines.iter().for_each(|l| add(format!("|{:.2}|{}", l.at, l.text).as_bytes()));
    let file = dir().join("words").join(format!("{h:016x}.json"));
    if let Some(w) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return w;
    }
    let w = align(pcm, rhythm, lines);
    if let Ok(b) = serde_json::to_vec(&w) {
        catalog::save(&file, &b);
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_backing_voices() {
        assert_eq!(spell("Love"), b"lov");
        assert_eq!(spell("you"), b"i");
        assert_eq!(spell("\u{41c}\u{435}\u{43d}\u{44f},"), b"mena");
        assert!(spell("...").is_empty());
        let w = split("one (two three) four \u{2014} (yeah)");
        assert_eq!(w.iter().map(|w| (w.0.as_str(), w.1)).collect::<Vec<_>>(), vec![("one", false), ("two", true), ("three", true), ("four", false), ("yeah", true)]);
    }

    #[test]
    fn letters_come_with_their_syllable() {
        let w = |text: &str, syl: &[f64]| letters(&Word { line: 0, text: text.into(), from: syl[0], to: 9.0, syl: syl.to_vec() });
        let t = w("tonight", &[1.0, 2.0]);
        assert_eq!(t.len(), 7);
        assert!(t[1] < 1.0 && t[2] > 1.9 && t[6] < 2.1, "{t:?}");
        // three vowels are written, one is heard
        assert!(w("you", &[1.0]).iter().all(|t| (t - 1.0).abs() < 0.1));
    }
}
