//! One sound file for the whole video: the track from its start second, evened out to one loudness, stepping
//! back under the shots. All sound here is interleaved 48 kHz stereo.
use super::RATE;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;

/// A sound of the game the music makes room for
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    /// second of the output
    pub at: f64,
    /// 1 a kill, less for a plain shot
    pub weight: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec<'a> {
    /// the whole track
    pub track: &'a [i16],
    /// loudness of the track in LUFS, from its analysis
    pub loudness: f32,
    /// second of the track at the start, below zero to start later
    pub offset: f64,
    pub secs: f64,
    pub shots: &'a [Shot],
    /// 0..1, the user's balance
    pub volume: f32,
    /// seconds, at the ends of what is heard of the track
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Default for Spec<'_> {
    fn default() -> Self {
        Spec { track: &[], loudness: TARGET, offset: 0.0, secs: 0.0, shots: &[], volume: 0.7, fade_in: 0.03, fade_out: 1.2 }
    }
}

/// Loudness at full volume, LUFS
const TARGET: f32 = -14.0;
/// The most a quiet track is raised, dB: past that it's mostly noise and limiting
const RAISE: f32 = 18.0;
/// Highest peak, between the samples too: -1 dB
const CEILING: f32 = 0.891;
/// The limiter looks this many frames ahead (5 ms) and lets go with this time constant, seconds
const AHEAD: usize = 240;
const LET_GO: f32 = 0.12;
/// Room for a kill, dB
const DUCK: f64 = 7.0;
/// Shape of the room around a shot, seconds
const ATTACK: f64 = 0.008;
const HOLD: f64 = 0.075;
const RELEASE: f64 = 0.25;
/// The room is worked out every this many frames (1 ms)
const STEP: usize = 48;
/// Shorter fades click
const FADE_MIN: f64 = 0.005;

fn frames(secs: f64) -> i64 {
    // 6 hours, so that an odd number can't ask for all the memory
    if secs.is_finite() { (secs.clamp(-21600.0, 21600.0) * RATE as f64).round() as i64 } else { 0 }
}

fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

/// Half a cosine from 0 to 1
fn smooth(x: f64) -> f64 {
    0.5 - 0.5 * (x.clamp(0.0, 1.0) * std::f64::consts::PI).cos()
}

/// Gain of the music every STEP frames. In a spray every next shot asks for less, so the music comes back
/// under it instead of staying down, and the holds overlap, so it doesn't pump.
fn room(shots: &[Shot], steps: usize) -> Vec<f32> {
    let mut shots: Vec<Shot> = shots.iter().copied().filter(|s| s.at.is_finite() && s.weight > 0.0).collect();
    shots.sort_by(|a, b| a.at.total_cmp(&b.at));
    let dt = STEP as f64 / RATE as f64;
    let mut down = vec![0.0f64; steps];
    let (mut tired, mut last) = (0.0f64, 0.0);
    for s in &shots {
        let w = s.weight.min(1.0) as f64;
        tired *= (-(s.at - last) / 0.8).exp();
        last = s.at;
        // a kill is always heard, whatever was before it
        let least = if w > 0.9 { 0.87 } else { 0.25 };
        let depth = DUCK * w * (1.0 / (1.0 + 0.5 * tired)).max(least);
        tired += w;
        let from = ((s.at - ATTACK) / dt).floor().max(0.0) as usize;
        let to = ((s.at + HOLD + RELEASE) / dt).ceil().max(0.0) as usize;
        let end = steps.min(to.saturating_add(1));
        for (i, d) in down[from.min(end)..end].iter_mut().enumerate() {
            let x = (from + i) as f64 * dt - s.at;
            let k = if x < 0.0 { smooth(1.0 + x / ATTACK) } else { 1.0 - smooth((x - HOLD) / RELEASE) };
            *d = d.max(depth * k);
        }
    }
    down.iter().map(|d| db(-d) as f32).collect()
}

/// Gain for every frame that keeps `gain` times the track under the ceiling, None when nothing sticks out
fn limit(track: &[i16], gain: f32) -> Option<Vec<f32>> {
    let n = track.len() / 2;
    let at = |i: i64, c: usize| if i >= 0 && (i as usize) < n { track[i as usize * 2 + c] as f32 } else { 0.0 };
    let k = gain / 32768.0;
    // the wave between two samples can be higher than both: 8 points of a windowed sinc in the middle
    const SINC: [f32; 4] = [0.6200, -0.1650, 0.0560, -0.0110];
    let need: Vec<f32> = (0..n as i64)
        .map(|i| {
            let mut top = 0.0f32;
            for c in 0..2 {
                let mid: f32 = SINC.iter().enumerate().map(|(j, s)| s * (at(i - j as i64, c) + at(i + 1 + j as i64, c))).sum();
                top = top.max(at(i, c).abs()).max(mid.abs());
            }
            (CEILING / (top * k).max(1e-9)).min(1.0)
        })
        .collect();
    if need.iter().all(|g| *g >= 1.0) {
        return None;
    }
    // the lowest gain needed within the next AHEAD frames, held and let go slowly, then averaged over the
    // same time back: it comes down before the peak and is never above what the peak needs
    let back = 1.0 - (-1.0 / (LET_GO * RATE as f32)).exp();
    let mut low: VecDeque<usize> = VecDeque::new();
    let mut line: VecDeque<f32> = VecDeque::from(vec![1.0; AHEAD]);
    let (mut sum, mut held) = (AHEAD as f64, 1.0f32);
    let mut out = Vec::with_capacity(n);
    // starts early, so that a peak in the first frames is met by a gain that is already down
    for i in 0..n + AHEAD {
        if i < n {
            while low.back().is_some_and(|j| need[*j] >= need[i]) {
                low.pop_back();
            }
            low.push_back(i);
        }
        while low.front().is_some_and(|j| *j + AHEAD < i + 1) {
            low.pop_front();
        }
        let min = low.front().map_or(1.0, |j| need[*j]);
        held = min.min(held + (1.0 - held) * back);
        sum += held as f64 - line.pop_front().unwrap_or(1.0) as f64;
        line.push_back(held);
        if i >= AHEAD {
            out.push((sum / AHEAD as f64) as f32);
        }
    }
    Some(out)
}

/// The music for the video: exactly round(secs * 48000) frames
pub fn mix(s: &Spec) -> Vec<i16> {
    let n = frames(s.secs).max(0) as usize;
    let mut out = vec![0i16; n * 2];
    let volume = if s.volume.is_finite() { s.volume.clamp(0.0, 1.0) } else { 0.0 };
    let len = (s.track.len() / 2) as i64;
    let start = frames(s.offset);
    // frames of the output with the track in them
    let (a, b) = ((-start).clamp(0, n as i64), (len - start).clamp(0, n as i64));
    if a >= b || volume <= 0.0 {
        return out;
    }
    let part = &s.track[(a + start) as usize * 2..(b + start) as usize * 2];
    let (a, count) = (a as usize, (b - a) as usize);
    // a silent track reads as minus infinity or a very low number: nothing to raise there
    let gain = if s.loudness.is_finite() && s.loudness > -60.0 { db((TARGET - s.loudness).min(RAISE) as f64) as f32 } else { 1.0 };
    let limiter = limit(part, gain);
    let room = room(s.shots, n / STEP + 2);
    let fade = |x: f64| if x.is_finite() { x.max(FADE_MIN) } else { FADE_MIN } * RATE as f64;
    // both fades have to fit
    let fit = (count as f64 / (fade(s.fade_in) + fade(s.fade_out))).min(1.0);
    let (fade_in, fade_out) = (fade(s.fade_in) * fit, fade(s.fade_out) * fit);
    for i in 0..count {
        let t = a + i;
        let (j, x) = (t / STEP, (t % STEP) as f32 / STEP as f32);
        let mut g = (room[j] + (room[j + 1] - room[j]) * x) * gain * volume;
        if let Some(l) = &limiter {
            g *= l[i];
        }
        let left = (count - 1 - i) as f64;
        if (i as f64) < fade_in {
            g *= smooth(i as f64 / fade_in) as f32;
        }
        if left < fade_out {
            g *= smooth(left / fade_out) as f32;
        }
        for c in 0..2 {
            // `as` stops at the ends of i16 by itself
            out[t * 2 + c] = (part[i * 2 + c] as f32 * g).round() as i16;
        }
    }
    out
}

/// Adds a sound on top of `out` from a frame on, which may be before its start
pub fn add(out: &mut [i16], sound: &[i16], at_frame: i64, gain: f32) {
    let gain = if gain.is_finite() { gain } else { 0.0 };
    let skip = usize::try_from(at_frame.saturating_neg()).unwrap_or(0);
    let from = usize::try_from(at_frame).unwrap_or(0);
    let (Some(to), Some(sound)) = (out.get_mut(from.saturating_mul(2)..), sound.get(skip.saturating_mul(2)..)) else { return };
    for (o, s) in to.iter_mut().zip(sound) {
        *o = (*o as f32 + *s as f32 * gain).round() as i16;
    }
}

fn header(samples: usize) -> [u8; 44] {
    let data = u32::try_from(samples * 2).unwrap_or(u32::MAX - 36);
    let mut h = [0; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    // PCM, two channels
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&2u16.to_le_bytes());
    h[24..28].copy_from_slice(&RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(RATE * 4).to_le_bytes());
    h[32..34].copy_from_slice(&4u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..].copy_from_slice(&data.to_le_bytes());
    h
}

pub fn wav(pcm: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
    out.extend_from_slice(&header(pcm.len()));
    out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    out
}

/// Through a temporary file next to it: a half-written one is never taken for the sound
pub fn write_wav(path: &Path, pcm: &[i16]) -> io::Result<()> {
    let mut name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    let tmp = path.with_file_name(name);
    let write = || {
        let mut f = io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
        f.write_all(&header(pcm.len()))?;
        for s in pcm {
            f.write_all(&s.to_le_bytes())?;
        }
        // the file has to be closed before the rename
        f.into_inner().map_err(|e| e.into_error()).map(drop)
    };
    let done = write().and_then(|_| std::fs::rename(&tmp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// A gunshot made from noise, for the preview when there is no sound of the game: a crack, a body, a low thump
/// and a short tail that is a little different left and right. Always the same.
pub fn shot() -> Vec<i16> {
    let n = RATE as usize * 35 / 100;
    let mut seed = 0x2545_f491u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    // one-pole low pass
    let k = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / RATE as f32).exp();
    let (bright, body, dark) = (k(2500.0), k(1400.0), k(700.0));
    let mut low = [[0.0f32; 4]; 2];
    let mut phase = 0.0f32;
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        // the thump falls from 170 to 48 Hz
        phase += std::f32::consts::TAU * (48.0 + 122.0 * (-t / 0.028).exp()) / RATE as f32;
        let thump = phase.sin() * (-t / 0.075).exp();
        let same = noise();
        let start = (t / 0.0004).min(1.0);
        let end = smooth(((n - 1 - i) as f64 / (0.06 * RATE as f64)).min(1.0)) as f32;
        for l in &mut low {
            let own = noise();
            l[0] += (same - l[0]) * bright;
            l[1] += (same - l[1]) * body;
            l[2] += (own - l[2]) * dark;
            l[3] += (l[2] - l[3]) * dark;
            let crack = (same - l[0]) * (-t / 0.007).exp();
            let v = crack * 0.9 + l[1] * 3.2 * (-t / 0.035).exp() + thump * 1.1 + l[3] * 2.2 * (-t / 0.11).exp();
            // tanh rounds the top off, which is what makes it punchy
            out.push(((v * 1.3).tanh() * start * end * 0.8 * 32767.0) as i16);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Loudness the way the analysis measures it: RMS of both channels in dB, quiet parts left out
    fn loud(pcm: &[i16]) -> f64 {
        let power: Vec<f64> = pcm.chunks_exact(RATE as usize * 2 / 10 * 4).map(|c| c.iter().map(|s| (*s as f64 / 32768.0).powi(2)).sum::<f64>() / c.len() as f64).collect();
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let gate = mean(&power) * 0.1;
        10.0 * mean(&power.into_iter().filter(|p| *p > gate).collect::<Vec<_>>()).log10()
    }

    /// Something like music: chords, a kick twice a second and hats
    fn music(secs: f64, level: f64) -> Vec<i16> {
        let mut seed = 1u32;
        (0..(secs * RATE as f64) as usize)
            .flat_map(|i| {
                let t = i as f64 / RATE as f64;
                let b = t % 0.5;
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let hat = (seed >> 16) as f64 / 32768.0 - 1.0;
                let chord: f64 = [220.0, 277.2, 329.6].iter().map(|f| (TAU * f * t).sin()).sum::<f64>() * 0.12;
                let v = chord + (TAU * 55.0 * b).sin() * (-b / 0.12).exp() * 0.8 + hat * (-(t % 0.25) / 0.02).exp() * 0.2;
                [((v * level).clamp(-1.0, 1.0) * 32767.0) as i16, ((v * 0.95 * level).clamp(-1.0, 1.0) * 32767.0) as i16]
            })
            .collect()
    }

    fn sine(secs: f64, hz: f64, level: f64) -> Vec<i16> {
        (0..(secs * RATE as f64) as usize).flat_map(|i| [((TAU * hz * i as f64 / RATE as f64).sin() * level * 32767.0) as i16; 2]).collect()
    }

    fn peak(pcm: &[i16]) -> f64 {
        20.0 * (pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f64 / 32768.0).log10()
    }

    /// Largest jump between neighbouring samples of a channel
    fn jump(pcm: &[i16]) -> i32 {
        pcm.windows(3).map(|w| (w[2] as i32 - w[0] as i32).abs()).max().unwrap_or(0)
    }

    #[test]
    fn exact_length() {
        let track = music(3.0, 0.5);
        for secs in [0.0, 0.00001, 1.0, 2.34567, 7.7777777] {
            for offset in [-10.0, -1.5, 0.0, 1.23456, 2.9999999, 50.0] {
                let out = mix(&Spec { track: &track, offset, secs, ..Default::default() });
                assert_eq!(out.len(), (secs * 48000.0f64).round() as usize * 2);
            }
        }
        assert!(mix(&Spec { track: &track, secs: 2.0, offset: 50.0, ..Default::default() }).iter().all(|s| *s == 0));
        let late = mix(&Spec { track: &track, secs: 2.0, offset: -0.5, ..Default::default() });
        assert!(late[..48000].iter().all(|s| *s == 0) && late[60000..].iter().any(|s| *s != 0));
    }

    #[test]
    fn one_loudness() {
        let mut got = Vec::new();
        for level in [0.12, 0.3, 1.0, 2.5] {
            let track = music(20.0, level);
            let l = loud(&track);
            let out = mix(&Spec { track: &track, loudness: l as f32, secs: 18.0, offset: 1.0, volume: 1.0, fade_out: 0.05, ..Default::default() });
            println!("track {l:>6.1} dB, peak {:>5.1} -> {:>6.2} dB, peak {:>5.2} dB", peak(&track), loud(&out), peak(&out));
            assert!(peak(&out) <= -0.99);
            got.push(loud(&out));
        }
        assert!(got.iter().all(|g| (g + 14.0).abs() < 1.0), "{got:?}");
        assert!((got[0] - got[2]).abs() < 1.0);
    }

    #[test]
    fn under_the_limit() {
        // high peaks over a quiet body, with one in the first and one in the last frame
        let mut track = music(5.0, 0.1);
        let n = track.len();
        for i in (0..n).step_by(30011).chain([0, 1, n - 2, n - 1]) {
            track[i] = if i % 4 == 0 { i16::MIN } else { i16::MAX };
        }
        let out = mix(&Spec { track: &track, loudness: -30.0, secs: 5.0, volume: 1.0, fade_in: 0.0, fade_out: 0.0, ..Default::default() });
        println!("peaks 0 dB raised by 16 dB: {:.2} dB", peak(&out));
        assert!(peak(&out) <= -0.99);
        // a quarter of the sample rate between the samples: they are 3 dB lower than the wave
        let track: Vec<i16> = (0..96000).flat_map(|i| [((TAU * (i as f64 / 4.0 + 0.125)).sin() * 32767.0) as i16; 2]).collect();
        let out = mix(&Spec { track: &track, loudness: -14.0, secs: 2.0, volume: 1.0, ..Default::default() });
        println!("12 kHz with hidden peaks: samples {:.2} dB, the wave about {:.2} dB", peak(&out), peak(&out) + 3.01);
        assert!(peak(&out) + 3.01 < -0.7);
    }

    /// Gain of the room next to no shots, in dB, every 10 ms
    fn ducked(shots: &[Shot], secs: f64) -> Vec<f64> {
        let track = sine(secs, 1000.0, 0.2);
        let spec = Spec { track: &track, secs, fade_in: 0.0, fade_out: 0.0, ..Default::default() };
        let (a, b) = (mix(&spec), mix(&Spec { shots, ..spec }));
        let rms = |c: &[i16]| c.iter().map(|s| (*s as f64).powi(2)).sum::<f64>().sqrt().max(1e-9);
        a.chunks_exact(960).zip(b.chunks_exact(960)).map(|(a, b)| 20.0 * (rms(b) / rms(a)).log10()).collect()
    }

    #[test]
    fn room_for_shots() {
        let d = ducked(&[Shot { at: 1.0, weight: 1.0 }, Shot { at: 2.0, weight: 0.4 }], 3.0);
        let at = |t: f64| d[(t * 100.0) as usize];
        println!("kill at 1.00: {:?}", [0.97, 0.99, 1.0, 1.05, 1.1, 1.15, 1.2, 1.25, 1.3, 1.35].map(|t| format!("{t:.2} s {:.1}", at(t))));
        println!("plain shot: {:.1} dB", at(2.03));
        assert!(at(0.97).abs() < 0.1 && at(1.35).abs() < 0.1);
        assert!((-8.0..=-6.0).contains(&at(1.0)) && (-8.0..=-6.0).contains(&at(1.06)));
        assert!((-3.5..=-1.5).contains(&at(2.03)));
    }

    #[test]
    fn spray() {
        let mut shots: Vec<Shot> = (0..30).map(|i| Shot { at: 1.0 + i as f64 * 0.1, weight: 0.5 }).collect();
        shots.push(Shot { at: 3.3, weight: 1.0 });
        let d = ducked(&shots, 6.0);
        let part = |a: usize, b: usize| d[a..b].iter().sum::<f64>() / (b - a) as f64;
        // how much it moves up and down between two shots
        let ripple = d[110..320].windows(10).map(|w| w.iter().fold(f64::MIN, |a, b| a.max(*b)) - w.iter().fold(f64::MAX, |a, b| a.min(*b))).fold(0.0, f64::max);
        println!("3 s spray: first 0.2 s {:.1} dB, after 1 s {:.1}, after 2 s {:.1}, kill inside {:.1}, ripple {ripple:.2} dB, 0.4 s after {:.2}", part(101, 120), part(200, 230), part(280, 325), part(331, 336), d[430]);
        assert!(part(280, 325) > part(101, 120) + 1.0 && ripple < 1.0 && part(331, 336) < -5.0 && d[430].abs() < 0.1);
    }

    #[test]
    fn no_clicks() {
        // a low tone has small steps of its own, so a click stands out
        let track = sine(4.0, 60.0, 0.5);
        let own = jump(&track);
        let shots = [Shot { at: 1.0, weight: 1.0 }, Shot { at: 1.2, weight: 1.0 }];
        for (name, offset, secs) in [("inside", 0.77, 2.0), ("track ends", 1.303, 5.0), ("track starts late", -1.0, 6.0)] {
            let mut out = mix(&Spec { track: &track, offset, secs, shots: &shots, volume: 1.0, fade_in: 0.0, fade_out: 0.0, ..Default::default() });
            // the very ends count too
            out.splice(0..0, [0; 4]);
            out.extend([0; 4]);
            println!("{name}: largest step {} (the tone's own {own})", jump(&out));
            assert!(jump(&out) <= own + own / 3);
        }
        let out = mix(&Spec { track: &track, offset: 1.0, secs: 5.0, volume: 1.0, ..Default::default() });
        // 3 s of the track are left: it fades from 1.8 s on
        let part = |t: f64| peak(&out[(t * 96000.0) as usize..][..4800]);
        println!("fade out: 1.7 s {:.1} dB, 2.4 s {:.1}, 2.8 s {:.1}, 2.95 s {:.1}", part(1.7), part(2.4), part(2.8), part(2.95));
        assert!(part(2.4) < part(1.7) - 4.0 && part(2.95) < part(1.7) - 30.0 && out[3 * 96000..].iter().all(|s| *s == 0));
    }

    #[test]
    fn adding() {
        let mut out = vec![30000i16, -30000, 0, 0, 5, 5];
        add(&mut out, &[10000, -10000, 1, 2], 0, 1.0);
        assert_eq!(out, [32767, -32768, 1, 2, 5, 5]);
        add(&mut out, &[9, 9, 1, -1, 2, 2], -1, 2.0);
        assert_eq!(out, [32767, -32768, 5, 6, 5, 5]);
        add(&mut out, &[1, 1, 1, 1], 2, 1.0);
        assert_eq!(out[4..], [6, 6]);
        for at in [i64::MIN, i64::MAX, 3, 100, -100] {
            add(&mut out, &[1, 1], at, f32::NAN);
        }
        assert_eq!(out[4..], [6, 6]);
    }

    #[test]
    fn files() {
        let pcm = [1i16, -2, 300, -400];
        let w = wav(&pcm);
        assert_eq!((w.len(), &w[..4], &w[36..40]), (52, &b"RIFF"[..], &b"data"[..]));
        assert_eq!((u32::from_le_bytes(w[4..8].try_into().unwrap()), u32::from_le_bytes(w[24..28].try_into().unwrap()), u32::from_le_bytes(w[40..44].try_into().unwrap())), (44, 48000, 8));
        let dir = std::env::temp_dir().join(format!("mix_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("music.wav");
        write_wav(&p, &[0; 10]).unwrap();
        write_wav(&p, &pcm).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), w);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(write_wav(&dir.join("no").join("music.wav"), &pcm).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gunshot() {
        let s = shot();
        let rms = |a: f64, b: f64| {
            let c = &s[(a * 96000.0) as usize..(b * 96000.0) as usize];
            10.0 * (c.iter().map(|s| (*s as f64 / 32768.0).powi(2)).sum::<f64>() / c.len() as f64).log10()
        };
        println!("shot: {} frames, peak {:.1} dB, 0-20 ms {:.1}, 50-100 ms {:.1}, 200-300 ms {:.1}", s.len() / 2, peak(&s), rms(0.0, 0.02), rms(0.05, 0.1), rms(0.2, 0.3));
        assert_eq!(s, shot());
        assert!(s.len() == 33600 && rms(0.0, 0.02) > rms(0.05, 0.1) + 3.0 && rms(0.05, 0.1) > rms(0.2, 0.3) + 6.0);
        assert!(s[0].abs() < 400 && s[s.len() - 2..].iter().all(|x| x.abs() < 10));
    }

    #[test]
    fn odd_input() {
        let track = music(0.1, 0.5);
        for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 1e300] {
            let shots = [Shot { at: x, weight: 1.0 }, Shot { at: 0.05, weight: f32::NAN }, Shot { at: 0.05, weight: 9.0 }];
            let y = x as f32;
            mix(&Spec { track: &track, loudness: y, offset: x, secs: 0.1, shots: &shots, volume: y, fade_in: x, fade_out: x });
            mix(&Spec { track: &track, loudness: y, secs: 0.1, shots: &shots, volume: 1.0, fade_in: x, fade_out: x, ..Default::default() });
        }
        assert!(mix(&Spec { track: &track[..5], secs: f64::NAN, ..Default::default() }).is_empty());
        assert_eq!(mix(&Spec { track: &track[..5], secs: 0.1, ..Default::default() }).len(), 9600);
        assert_eq!(mix(&Spec { secs: 0.1, ..Default::default() }), vec![0; 9600]);
    }

    #[test]
    fn long_video() {
        let secs = if cfg!(debug_assertions) { 20.0 } else { 300.0 };
        let track = music(secs, 1.5);
        let shots: Vec<Shot> = (0..600).map(|i| Shot { at: i as f64 * 0.5, weight: 0.5 }).collect();
        let s = std::time::Instant::now();
        mix(&Spec { track: &track, loudness: -16.0, secs, shots: &shots, ..Default::default() });
        println!("{secs} s mixed in {:.0?}", s.elapsed());
    }
}
